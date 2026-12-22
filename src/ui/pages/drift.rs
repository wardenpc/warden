//! Re-apply for changes Warden applied that no longer hold (`crate::drift`,
//! the "Settings changed since Warden applied them" finding). Never automatic:
//! one button opens a preview of exactly what would be written, and only a
//! confirmation runs the normal apply path (backup first, the true original
//! kept, verify, History).
//!
//! Forget (per change, asks once more): keeps a change as it is now and
//! stops reporting it. Only drift-state.json changes; the PC, the backups
//! and History are left alone.

use super::super::{After, GenericConfirm, WardenApp};
use crate::drift::Report;
use crate::preflight::{self, CheckLevel, PlannedChange};
use crate::tweaks::{self, Status};

impl WardenApp {
    /// The changes the drift finding may Forget: (id, name).
    pub(in crate::ui) fn drift_forgettable(&self) -> Vec<(String, String)> {
        let Some(r) = self.drift_now() else { return Vec::new() };
        r.items
            .into_iter()
            .map(|d| {
                let name = tweaks::display_name(&d.id).unwrap_or(&d.id).to_string();
                (d.id, name)
            })
            .collect()
    }

    /// Forget: stop reporting that `id` no longer holds (the user keeps it as
    /// it is). Writes only drift-state.json, then says so in one sentence.
    pub(in crate::ui) fn forget_drift(&mut self, id: &str) {
        let name = tweaks::display_name(id).unwrap_or(id).to_string();
        match crate::drift::forget(&crate::drift::state_path(), id, crate::util::now()) {
            Ok(()) => {
                if let Some(r) = &mut self.drift {
                    r.items.retain(|d| d.id != id);
                    if !r.accepted.iter().any(|a| a == id) {
                        r.accepted.push(id.to_string());
                    }
                }
                self.toast(
                    true,
                    format!("Warden will stop reporting {name} until you apply it again. Nothing on your PC changed."),
                );
            }
            Err(e) => self.toast(false, format!("Couldn't forget {name}: {e}. Nothing was changed.")),
        }
    }

    /// After a status read: a forgotten change that holds again (Warden
    /// applied it again) is reported again the next time it changes back.
    pub(in crate::ui) fn drift_end_forgets(&mut self) {
        let Some(r) = &mut self.drift else { return };
        let holding: Vec<String> =
            r.accepted.iter().filter(|id| self.statuses.get(id.as_str()) == Some(&Status::Applied)).cloned().collect();
        for id in holding {
            // Kept for the next try if the file can't be written now.
            if crate::drift::unforget(&crate::drift::state_path(), &id).is_ok() {
                r.accepted.retain(|a| *a != id);
            }
        }
        // The same for a reported one that was re-applied: if something resets
        // it again, that is a new event.
        let again: Vec<String> = r
            .items
            .iter()
            .map(|i| i.id.clone())
            .filter(|id| self.statuses.get(id.as_str()) == Some(&Status::Applied))
            .collect();
        for id in again {
            if crate::drift::holds_again(&crate::drift::state_path(), &id).is_ok() {
                r.items.retain(|i| i.id != id);
                r.holding += 1;
            }
        }
    }

    /// The start-up check, without what was re-applied since (the live
    /// statuses say so). None until the check finishes.
    pub(in crate::ui) fn drift_now(&self) -> Option<Report> {
        let mut r = self.drift.clone()?;
        // Test builds only: the demo's items are shown as they are.
        #[cfg(feature = "test-instance")]
        if super::super::devtools::demo("drift") {
            return Some(r);
        }
        let before = r.items.len();
        r.items.retain(|d| self.statuses.get(d.id.as_str()) != Some(&Status::Applied));
        r.holding += before - r.items.len();
        // Undone since: Warden holds nothing for it any more (statuses and
        // backups are read together).
        r.items.retain(|d| {
            let id = d.id.as_str();
            !self.statuses.contains_key(id) || self.tweak_backups.contains(id)
        });
        // Applied to what is in use since, or undone.
        r.elsewhere.retain(|(id, _)| {
            let status = self.statuses.get(id.as_str());
            status.is_none() || (status != Some(&Status::Applied) && self.tweak_backups.contains(id.as_str()))
        });
        Some(r)
    }

    /// Preview, then re-apply through the normal apply path.
    pub(in crate::ui) fn confirm_reapply(&mut self) {
        let Some(report) = self.drift_now() else { return };
        let mut ids: Vec<&'static str> = Vec::new();
        let mut lines: Vec<String> = Vec::new();
        let mut left_out: Vec<String> = Vec::new();
        let (mut admin, mut reboot) = (false, false);
        for d in &report.items {
            let tw = self.tweaks.iter().find(|t| t.id == d.id && crate::drift::can_reapply(&d.id, &self.tweaks));
            let Some(tw) = tw else {
                left_out.push(tweaks::display_name(&d.id).unwrap_or(&d.id).to_string());
                continue;
            };
            match tweaks::apply_preview(tw.id) {
                Some(Ok(v)) if v.is_empty() => {
                    let why = if tweaks::is_adapter_setting(tw.id) {
                        "nothing to change on the adapters in use"
                    } else {
                        "nothing to write: it's already set"
                    };
                    left_out.push(format!("{} ({why})", tw.name));
                    continue;
                }
                Some(Ok(v)) => {
                    lines.push(format!("{}:", tw.name));
                    lines.extend(v);
                }
                Some(Err(e)) => {
                    left_out.push(format!("{} (its current values can't be read: {e})", tw.name));
                    continue;
                }
                // Not a list of registry values: its description says what it sets.
                None => lines.push(format!("{}: {}", tw.name, tw.description)),
            }
            ids.push(tw.id);
            admin |= tw.needs_admin;
            reboot |= tw.needs_reboot;
        }
        if ids.is_empty() {
            self.toast(false, "Nothing to re-apply: the changed settings can only be changed from their own page.");
            return;
        }
        if !left_out.is_empty() {
            lines.push(format!("Not included: {}.", left_out.join("; ")));
        }
        if admin {
            lines.push(crate::elevated::ASKS_HOVER.to_string() + ".");
        }
        if reboot {
            lines.push("Some of these take full effect after a restart.".into());
        }
        let n = ids.len();
        let mut note = "Warden keeps the backup it made the first time, so Revert or History still put back the \
                        values you had before Warden."
            .to_string();
        if ids.iter().any(|id| tweaks::drops_connection(id)) {
            note = format!("{note} {}", tweaks::LINK_DROP_NOTE);
        }
        self.confirm_generic(GenericConfirm {
            title: if n == 1 { "Re-apply 1 setting".into() } else { format!("Re-apply {n} settings") },
            lines,
            note: Some(note),
            confirm_label: "Re-apply".into(),
            danger: false,
            busy_label: "Re-applying settings".into(),
            after: After { tweaks: true, then: Some(WardenApp::history_reload_if_loaded), ..Default::default() },
            action: Box::new(move || {
                let ((ok, text), restart) =
                    crate::restart_pending::collect(|| crate::elevated::batch(|| reapply(&ids)));
                (ok, crate::restart_pending::with_note(text, &restart))
            }),
        });
    }
}

/// The re-apply itself (worker thread): the safety check, then each change
/// through `elevated::apply_tweak`, verified afterwards.
fn reapply(ids: &[&'static str]) -> (bool, String) {
    let changes: Vec<PlannedChange> = ids.iter().map(|id| PlannedChange { id, apply: true }).collect();
    let checks = preflight::evaluate(&preflight::gather(&changes));
    if !preflight::can_proceed(&checks) {
        let why = checks
            .iter()
            .find(|c| c.level == CheckLevel::Block && c.tweak.is_none())
            .map(|c| format!("{}. {}", c.title, c.detail))
            .unwrap_or_default();
        return (false, format!("Nothing was changed. {why}"));
    }
    let blocked = preflight::blocked_tweaks(&checks);
    let mut done = Vec::new();
    let mut failed = Vec::new();
    for id in ids {
        let name = tweaks::display_name(id).unwrap_or(id);
        if blocked.contains(id) {
            let why = checks.iter().find(|c| c.tweak == Some(id) && c.level == CheckLevel::Block);
            failed.push(format!("{name}: skipped ({})", why.map(|c| c.title.as_str()).unwrap_or("safety check")));
            continue;
        }
        match crate::elevated::apply_tweak(id) {
            Ok(()) if tweaks::status(id) == Status::Applied => done.push(name),
            Ok(()) => failed.push(format!("{name}: Windows doesn't report it as applied afterwards")),
            Err(e) => failed.push(format!("{name}: {e}")),
        }
    }
    let mut text = String::new();
    if !done.is_empty() {
        text.push_str(&format!("Re-applied and verified: {}.", done.join(", ")));
    }
    if !failed.is_empty() {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(&format!("Not re-applied: {}.", failed.join("; ")));
    }
    (failed.is_empty() && !done.is_empty(), text)
}
