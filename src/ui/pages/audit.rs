//! Gaming configuration auditor, rendered on Gaming & Display > Gaming configuration
//! after the tweak list. Read-only: it never changes a setting. Items that
//! Warden manages show a compact row pointing at the switch above.

use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{self, Align, Layout, RichText, Ui};

use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, header_row, status_badge, Tone};
use super::super::WardenApp;
use crate::audit::{self, AuditCtx, AuditItem, AuditLevel, AuditRaw, ConfigState, DisplaySummary, Management};

/// Result of one background read.
type ReadResult = Result<AuditRaw, String>;

/// Everything the auditor owns (lives on `WardenApp::audit`).
#[derive(Default)]
pub(in crate::ui) struct AuditState {
    /// Filled by the worker thread; taken by the UI.
    slot: Arc<Mutex<Option<ReadResult>>>,
    raw: Option<AuditRaw>,
    error: Option<String>,
    loading: bool,
    /// Set once a read was started (lazy first load).
    requested: bool,
    expanded: HashSet<&'static str>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

enum UiAct {
    Toggle(&'static str),
}

impl WardenApp {
    /// Rendered inside `page_performance` after the tweak list.
    pub(in crate::ui) fn audit_section(&mut self, ui: &mut Ui) {
        let polled = lock(&self.audit.slot).take();
        if let Some(res) = polled {
            self.audit.loading = false;
            match res {
                Ok(raw) => {
                    self.audit.raw = Some(raw);
                    self.audit.error = None;
                }
                Err(e) => self.audit.error = Some(e),
            }
        }
        if !self.audit.requested {
            self.audit_enter();
        }

        let t = self.theme;
        let ctx = AuditCtx {
            display: self.display_report().map(DisplaySummary::from_report),
            tweaks_loaded: !self.statuses.is_empty() || !self.loading_tweaks,
            statuses: self.statuses.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
            hags: crate::tweaks::hags_caps_seen(),
        };
        let items = audit::evaluate(self.audit.raw.as_ref(), &ctx);
        let loading = self.audit.loading;
        let error = self.audit.error.clone();
        let has_raw = self.audit.raw.is_some();
        let expanded = &self.audit.expanded;

        let mut act = None;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Windows gaming settings"),
                |ui| {
                    // The page header's Refresh reads them again.
                    if loading {
                        widgets::spinner(ui, &t);
                    }
                },
            );

            if loading && !has_raw {
                widgets::loading_line(ui, &t, "Reading Windows settings…");
            }
            if let Some(e) = &error {
                widgets::error_line(
                    ui,
                    &t,
                    &format!("The audit could not be read: {e}"),
                    "Press Refresh above to try again.",
                );
            }
            if items.is_empty() {
                // While the first read runs, the loading line above says enough.
                if !loading {
                    widgets::empty_state(
                        ui,
                        &t,
                        "Nothing to audit yet",
                        "Press Refresh above to read the settings from Windows.",
                    );
                }
                return;
            }

            widgets::note(
                ui,
                &t,
                "Read-only. The best value depends on your hardware, driver and game, so nothing here is marked \
                 optimal. States: Enabled, Disabled, Not supported, Not applicable, or Unable to verify when Windows \
                 does not report it reliably. Unable to verify never means off.",
            );
            // Inspect-only rows first, then the ones with a switch on this page.
            let (inspect, managed): (Vec<&AuditItem>, Vec<&AuditItem>) =
                items.iter().partition(|i| i.management == Management::InspectOnly);
            widgets::group(ui, &t, |ui| {
                for (i, it) in inspect.iter().chain(managed.iter()).enumerate() {
                    if i > 0 {
                        widgets::group_rule(ui, &t);
                    }
                    if let Some(a) = item_row(ui, &t, it, expanded.contains(it.id)) {
                        act = Some(a);
                    }
                }
            });
        });

        if let Some(UiAct::Toggle(id)) = act {
            if !self.audit.expanded.remove(id) {
                self.audit.expanded.insert(id);
            }
        }
    }

    /// Navigated to Performance (or Refresh): re-read audit inputs in the background.
    pub(in crate::ui) fn audit_enter(&mut self) {
        self.audit.requested = true;
        if crate::ui::READS_OFF {
            return;
        }
        // VRR / GPU relevance uses the Display Diagnostics report (no-op once loaded).
        self.display_ensure_loaded();
        if self.audit.loading {
            return;
        }
        self.audit.loading = true;
        let slot = self.audit.slot.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let res = std::panic::catch_unwind(audit::read)
                .map_err(|_| "Internal error while reading Windows settings".to_string());
            *lock(&slot) = Some(res);
            ctx.request_repaint();
        });
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

/// Pure: badge tone for a row. The label is always the row's state; the tone
/// carries the assessment. Unverified states are always muted, so they never
/// look like a problem or like a confirmed good result.
fn state_tone(state: ConfigState, level: AuditLevel) -> Tone {
    match (state, level) {
        (ConfigState::UnableToVerify | ConfigState::NotSupported | ConfigState::NotApplicable, _) => Tone::Muted,
        (_, AuditLevel::Fine) => Tone::Success,
        (_, AuditLevel::Review) => Tone::Warning,
        // A known "off" that is not a problem.
        (ConfigState::Disabled, AuditLevel::Informational) => Tone::Neutral,
        (_, AuditLevel::Informational) => Tone::Info,
        (_, AuditLevel::NotChecked | AuditLevel::Unavailable) => Tone::Muted,
    }
}

fn state_pill(ui: &mut Ui, t: &Theme, it: &AuditItem) {
    let r = status_badge(ui, t, it.state.label(), state_tone(it.state, it.level));
    if it.level == AuditLevel::Review {
        r.on_hover_text("Worth a look: this may not suit your setup (see Details)");
    }
}

fn item_row(ui: &mut Ui, t: &Theme, it: &AuditItem, expanded: bool) -> Option<UiAct> {
    let mut act = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        state_pill(ui, t, it);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let toggle = if expanded { "Hide" } else { "Details" };
            if ui.add(widgets::quiet_button(t, toggle)).clicked() {
                act = Some(UiAct::Toggle(it.id));
            }
            if matches!(it.management, Management::ManagedByWarden(_)) {
                widgets::note(ui, t, "Switch in Optimize > Tweaks");
            }
            // The name (and "worth a look") last, in the width the buttons
            // leave: one line, truncated, never drawn under them.
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let style = ui.style().clone();
                let mut job = egui::text::LayoutJob::default();
                let parts = [
                    Some(RichText::new(it.name).font(semibold(13.5)).color(t.text)),
                    (it.level == AuditLevel::Review)
                        .then(|| RichText::new("  · worth a look").size(widgets::NOTE_SIZE).color(t.text_muted)),
                ];
                for part in parts.into_iter().flatten() {
                    part.append_to(&mut job, &style, egui::FontSelection::Default, Align::Center);
                }
                ui.add(egui::Label::new(job).truncate());
            });
        });
    });
    widgets::note(ui, t, &it.current);
    if !it.entries.is_empty() && !expanded {
        let shown: Vec<&str> = it.entries.iter().take(3).map(String::as_str).collect();
        let more = it.entries.len().saturating_sub(shown.len());
        let mut line = shown.join(", ");
        if more > 0 {
            line.push_str(&format!(" and {more} more"));
        }
        widgets::note(ui, t, line);
    }

    if expanded {
        widgets::panel(ui, t, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            for e in &it.entries {
                widgets::bullet(ui, t, e, t.text_muted);
            }
            widgets::labelled_line(ui, t, "Relevance", &it.relevance);
            widgets::labelled_line(ui, t, "Recommendation", &it.recommendation);
            widgets::labelled_line(ui, t, "Benefits", it.benefits);
            widgets::labelled_line(ui, t, "Drawbacks", it.drawbacks);
            widgets::labelled_line(ui, t, "How to change", it.how_to_change);
            let who = match it.management {
                Management::ManagedByWarden(_) => {
                    "Warden can manage this with the switch on this page. The audit itself never changes it."
                }
                Management::InspectOnly => "Inspect only. Change it in Windows.",
            };
            widgets::note(ui, t, who);
        });
    }
    act
}

/// A read is running (the page header disables Refresh meanwhile).
impl AuditState {
    pub(super) fn reading(&self) -> bool {
        self.loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unverified_states_are_muted() {
        for level in [
            AuditLevel::Fine,
            AuditLevel::Review,
            AuditLevel::Informational,
            AuditLevel::NotChecked,
            AuditLevel::Unavailable,
        ] {
            for s in [ConfigState::UnableToVerify, ConfigState::NotSupported, ConfigState::NotApplicable] {
                assert_eq!(state_tone(s, level), Tone::Muted, "{s:?} {level:?}");
            }
        }
        assert_eq!(state_tone(ConfigState::Disabled, AuditLevel::Review), Tone::Warning);
        assert_eq!(state_tone(ConfigState::Enabled, AuditLevel::Fine), Tone::Success);
        assert_eq!(state_tone(ConfigState::Disabled, AuditLevel::Informational), Tone::Neutral);
        assert_eq!(state_tone(ConfigState::Enabled, AuditLevel::Informational), Tone::Info);
    }
}
