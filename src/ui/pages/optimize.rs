//! Optimize > Recommendations and Profiles: what this PC is, what fits it, and profiles.
//!
//! Recommendations never apply anything. Profiles are previewed in full
//! (every setting, what will happen and why) and applied only after the user
//! confirms; the switch runs the safety check first and then the same
//! apply/revert path as the individual switches.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText, Ui};

use super::super::onboarding::Target;
use super::super::switch::{pill_switch, PillSwitch};
use super::super::table::{self, Col};
use super::super::widgets::{
    self, card, card_title, chip, header_row, primary_button, secondary_button, section_header, section_header_help,
    status_badge, Tone,
};
use super::super::{After, WardenApp};
use crate::hw::HwFacts;
use crate::preflight::{self, CheckLevel, PlannedChange, PreCheck};
use crate::profiles::{self, ExecReport, PlanInput, ProfileStore, Step, StepAction};
use crate::recommend::{self, RecStatus, Recommendation};
use crate::tweaks::{self, Status};

/// Result of the last profile switch (written by the worker).
#[derive(Clone, Debug, Default)]
pub(in crate::ui) struct RunReport {
    pub profile: String,
    pub checks: Vec<PreCheck>,
    pub exec: Option<ExecReport>,
    pub skipped: Vec<(String, String)>,
    pub restore_point: Option<Result<String, String>>,
    pub stopped: Option<String>,
}

#[derive(Default)]
pub(in crate::ui) struct OptimizeState {
    store: Option<ProfileStore>,
    selected: Option<String>,
    include_changed: bool,
    restore_point: bool,
    armed: bool,
    new_name: String,
    report: Arc<Mutex<Option<RunReport>>>,
    last: Option<RunReport>,
}

impl WardenApp {
    pub(in crate::ui) fn optimize_enter(&mut self) {
        self.optp.store = Some(ProfileStore::load());
        self.optp.armed = false;
    }

    fn opt_store(&mut self) -> &mut ProfileStore {
        self.optp.store.get_or_insert_with(ProfileStore::load)
    }

    /// Optimize > Recommendations.
    pub(in crate::ui) fn page_recommendations(&mut self, ui: &mut Ui) {
        let recs = self.recommendations();
        self.pc_card(ui);
        self.recs_card(ui, &recs);
    }

    /// Optimize > Profiles.
    pub(in crate::ui) fn page_profiles(&mut self, ui: &mut Ui) {
        if let Some(r) = self.optp.report.lock().unwrap_or_else(|p| p.into_inner()).take() {
            self.optp.last = Some(r);
        }
        let recs = self.recommendations();
        let top = ui.cursor().top();
        self.profiles_card(ui, &recs);
        self.tour_mark(ui, Target::Profiles, top);
    }

    // -----------------------------------------------------------------------
    // Your PC
    // -----------------------------------------------------------------------

    fn pc_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        section_header(ui, &t, "This PC", Some("What the recommendations are based on. Read-only."));
        let loading = self.intel.loading;
        let err = self.intel.error.clone();
        let facts = self.intel.data.clone();
        card(ui, &t, |ui| {
            let Some(intel) = facts else {
                if loading {
                    widgets::loading_line(ui, &t, "Reading hardware details…");
                } else if let Some(e) = &err {
                    widgets::error_line(ui, &t, e, "Press Refresh above to try again.");
                }
                return;
            };
            let f = &intel.facts;
            widgets::prop_group(ui, &t, |ui| {
                for (n, (k, v)) in pc_lines(f).into_iter().enumerate() {
                    if n > 0 {
                        widgets::group_rule(ui, &t);
                    }
                    widgets::prop_row(ui, &t, k, 130.0, |ui| {
                        ui.label(RichText::new(v).color(t.text));
                    });
                }
            });
            if loading {
                widgets::note(ui, &t, "Refreshing…");
            }
        });
    }

    // -----------------------------------------------------------------------
    // Recommendations
    // -----------------------------------------------------------------------

    fn recs_card(&mut self, ui: &mut Ui, recs: &[Recommendation]) {
        let t = self.theme;
        section_header_help(
            ui,
            &t,
            "Recommendations",
            Some("Worked out locally from this PC's hardware and current settings. Nothing is applied automatically."),
            "Each status says how well a setting suits this PC. Hover a status for its meaning, or the reason \
             for the full explanation. Click a setting to open it.",
        );
        let mut open: Option<tweaks::Category> = None;
        card(ui, &t, |ui| {
            let mut sorted: Vec<&Recommendation> = recs.iter().filter(|r| self.tweak_listed(r.id)).collect();
            sorted.sort_by_key(|r| r.status);
            widgets::group(ui, &t, |ui| {
                let w = table::layout(ui, &[table::flex(1.0, 170.0), Col::Fixed(130.0), table::flex(2.0, 160.0)]);
                ui.add_space(4.0);
                table::header(ui, &t, &w, &["Setting", "On this PC", "Why"]);
                for (n, r) in sorted.into_iter().enumerate() {
                    let Some(tw) = self.tweaks.iter().find(|x| x.id == r.id) else { continue };
                    if n > 0 {
                        widgets::divider(ui, &t);
                    }
                    table::row(ui, &w, 28.0, |i, ui| match i {
                        0 => {
                            let resp = table::text_rows(
                                ui,
                                RichText::new(tw.name).color(t.text),
                                &format!("{}\n\nClick to open it in the catalogue", tw.name),
                                egui::Sense::click(),
                                2,
                            );
                            if resp.clicked() {
                                open = Some(tw.category);
                            }
                        }
                        1 => {
                            rec_pill(ui, &t, r.status).on_hover_text(r.status.meaning());
                        }
                        _ => {
                            let reason = r.reasons.first().cloned().unwrap_or_default();
                            // Two lines before the ellipsis, like the name.
                            let all = r.reasons.join("\n\n");
                            table::text_rows(
                                ui,
                                RichText::new(&reason).color(t.text_muted),
                                &all,
                                egui::Sense::hover(),
                                2,
                            );
                        }
                    });
                }
            });
        });
        if let Some(c) = open {
            self.open_tweaks(c);
        }
    }

    // -----------------------------------------------------------------------
    // Profiles
    // -----------------------------------------------------------------------

    fn profiles_card(&mut self, ui: &mut Ui, recs: &[Recommendation]) {
        let t = self.theme;
        section_header_help(
            ui,
            &t,
            "Profiles",
            Some(
                "Named configurations. Switching shows every change first, never touches settings Warden didn't \
                 change, and can be undone with Stock or Previous.",
            ),
            "Pick a profile to preview it. Apply changes one setting at a time and stops at the first failure. \
             Previous holds your settings from before the last switch. Stock puts back every original value \
             Warden saved.",
        );
        let store = self.opt_store().clone();
        let profiles = {
            let mut v = store.all();
            if let Some(p) = &store.previous {
                v.push(p.clone());
            }
            v
        };
        if self.optp.selected.as_ref().is_none_or(|s| store.get(s).is_none()) {
            self.optp.selected = Some(store.active.clone().unwrap_or_else(|| "balanced".into()));
        }
        let selected = self.optp.selected.clone().unwrap_or_default();
        let busy = self.busy.is_some();

        // Plan for the selected profile from the cached state.
        let wanted = store.effective(&selected).unwrap_or_default();
        let overridden: HashSet<String> =
            store.overrides.get(&selected).map(|o| o.keys().cloned().collect()).unwrap_or_default();
        let plan_input = PlanInput {
            statuses: &self.statuses,
            owned: &self.tweak_backups,
            recs,
            include_changed: self.optp.include_changed,
            blocked: &[],
            overridden: &overridden,
        };
        let steps = profiles::plan(&wanted, &plan_input);
        let changes = steps.iter().filter(|s| matches!(s.action, StepAction::Apply | StepAction::Revert)).count();

        let mut pick: Option<String> = None;
        let mut toggle: Option<(String, bool)> = None;
        let mut reset_overrides = false;
        let mut apply_now = false;
        let mut delete: Option<String> = None;
        let mut save_new = false;

        card(ui, &t, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for p in &profiles {
                    let mut label = p.name.clone();
                    if store.active.as_deref() == Some(p.id.as_str()) {
                        label.push_str("  •");
                    }
                    if ui.add(chip(&t, &label, p.id == selected)).on_hover_text(&p.description).clicked() {
                        pick = Some(p.id.clone());
                    }
                }
            });
            if let Some(m) = store.get(&selected) {
                if !m.description.is_empty() {
                    widgets::muted(ui, &t, &m.description);
                }
                if store.active.as_deref() == Some(m.id.as_str()) {
                    widgets::note(ui, &t, "• = the profile you switched to last.");
                }
            }
            ui.add_space(6.0);

            widgets::group(ui, &t, |ui| {
                // Preview table.
                // Narrow window: the override tag, then the current state, are hidden.
                let w = table::layout_dropping(
                    ui,
                    &[
                        table::flex(1.0, 160.0),
                        Col::Fixed(120.0),
                        Col::Fixed(96.0),
                        Col::Fixed(210.0),
                        Col::Fixed(100.0),
                    ],
                    &[4, 1],
                );
                ui.add_space(4.0);
                table::header(ui, &t, &w, &["Setting", "Now", "Profile", "What happens", ""]);
                for (n, s) in steps.iter().enumerate() {
                    if n > 0 {
                        widgets::divider(ui, &t);
                    }
                    table::row(ui, &w, 28.0, |i, ui| match i {
                        0 => {
                            table::text_rows(ui, RichText::new(s.name).color(t.text), "", egui::Sense::hover(), 2);
                        }
                        1 => widgets::status_pill(ui, &t, s.current, false),
                        2 => {
                            // Same pill switch as the catalogue. Changing it
                            // records an override for this profile; nothing is
                            // applied until "Apply now". Laid out like the
                            // catalogue too: the caption before the switch.
                            table::trailing(ui, |ui| {
                                let r = pill_switch(ui, &t, PillSwitch::new(s.want, s.name)).on_hover_text(
                                    "Override this setting for this profile (kept apart from the profile itself). \
                                     Nothing changes until you apply.",
                                );
                                if r.clicked() {
                                    toggle = Some((s.id.to_string(), !s.want));
                                }
                                table::caption(ui, &t, if s.want { "On" } else { "Off" });
                            });
                        }
                        3 => step_action(ui, &t, s),
                        _ => {
                            if s.overridden {
                                widgets::tag(ui, &t, "Your override");
                            }
                        }
                    });
                }
            });

            // Options and actions below the preview group.
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.checkbox(&mut self.optp.include_changed, "Include settings changed outside Warden")
                    .on_hover_text("Off: those are left as they are. On: Warden applies or restores them too.");
                ui.add(egui::Checkbox::new(&mut self.optp.restore_point, "Create a System Restore point first"))
                    .on_hover_text("Optional. Windows may skip it if one was made in the last 24 hours.");
            });
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if !self.optp.armed {
                    let label = if changes == 0 {
                        "Nothing to change".to_string()
                    } else {
                        format!("Review and apply ({changes})")
                    };
                    let why = if busy {
                        "Another action is running"
                    } else {
                        "Nothing to change for this profile on this PC"
                    };
                    if ui
                        .add_enabled(changes > 0 && !busy, primary_button(&t, &label))
                        .on_disabled_hover_text(why)
                        .clicked()
                    {
                        self.optp.armed = true;
                    }
                } else {
                    ui.label(
                        RichText::new(format!("Apply {changes} change(s) now? A safety check runs first."))
                            .color(t.text),
                    );
                    if ui
                        .add_enabled(!busy, primary_button(&t, "Apply now"))
                        .on_disabled_hover_text("Another action is running")
                        .clicked()
                    {
                        apply_now = true;
                    }
                    if ui.add(secondary_button(&t, "Cancel")).clicked() {
                        self.optp.armed = false;
                    }
                }
                if !overridden.is_empty() && ui.add(secondary_button(&t, "Reset overrides")).clicked() {
                    reset_overrides = true;
                }
                if !profiles::is_builtin(&selected)
                    && widgets::delete_with_confirm(
                        ui,
                        &t,
                        ("profile", &selected),
                        "Delete profile",
                        "Yes, delete profile",
                        Some("Delete this custom profile. Settings it applied stay as they are."),
                    )
                {
                    delete = Some(selected.clone());
                }
            });
            widgets::divider(ui, &t);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.add(egui::TextEdit::singleline(&mut self.optp.new_name).hint_text("Name").desired_width(180.0));
                if ui
                    .add_enabled(
                        !self.optp.new_name.trim().is_empty(),
                        secondary_button(&t, "Save current settings as a profile"),
                    )
                    .on_hover_text("A custom profile with every setting as it is right now")
                    .clicked()
                {
                    save_new = true;
                }
            });
            if store.read_only || store.unreadable {
                widgets::error_line(
                    ui,
                    &t,
                    "profiles.json can't be saved (written by a newer Warden, or unreadable).",
                    "Custom profiles and overrides won't be kept.",
                );
            }
        });

        if let Some(last) = self.optp.last.clone() {
            self.report_card(ui, &last);
        }

        // ---- actions ----
        if let Some(p) = pick {
            self.optp.selected = Some(p);
            self.optp.armed = false;
        }
        if let Some((tweak, want)) = toggle {
            let s = self.opt_store();
            s.set_override(&selected, &tweak, Some(want));
            let r = s.save();
            if let Err(e) = r {
                self.toast(false, e);
            }
        }
        if reset_overrides {
            let s = self.opt_store();
            s.overrides.remove(&selected);
            if let Err(e) = s.save() {
                self.toast(false, e);
            }
        }
        if let Some(id) = delete {
            let s = self.opt_store();
            s.delete_custom(&id);
            match s.save() {
                Ok(()) => self.toast(true, "Profile deleted"),
                Err(e) => self.toast(false, e),
            }
            self.optp.selected = None;
        }
        if save_new {
            let settings: BTreeMap<String, bool> =
                self.tweaks.iter().map(|tw| (tw.id.to_string(), self.status_of(tw.id) == Status::Applied)).collect();
            let name = self.optp.new_name.trim().to_string();
            let s = self.opt_store();
            match s.add_custom(&name, settings).and_then(|id| s.save().map(|()| id)) {
                Ok(id) => {
                    self.optp.selected = Some(id);
                    self.optp.new_name.clear();
                    self.toast(true, format!("Saved profile “{name}”"));
                }
                Err(e) => self.toast(false, e),
            }
        }
        if apply_now {
            self.optp.armed = false;
            self.switch_profile(selected);
        }
    }

    /// Run the switch on a worker: safety check, optional restore point,
    /// plan from freshly read state, execute with verification, record.
    fn switch_profile(&mut self, profile: String) {
        let facts: Option<HwFacts> = self.intel.facts().cloned();
        let include_changed = self.optp.include_changed;
        let restore_point = self.optp.restore_point;
        let slot = Arc::clone(&self.optp.report);
        let name = self.opt_store().get(&profile).map(|m| m.name).unwrap_or_else(|| profile.clone());
        let label = format!("Switching to {name}");
        self.spawn_action(
            &label,
            After { tweaks: true, then: Some(|app: &mut WardenApp| app.optimize_enter()), ..Default::default() },
            move || {
                let report = run_switch(&profile, &name, facts.as_ref(), include_changed, restore_point);
                let ok = report.stopped.is_none() && report.exec.as_ref().is_none_or(ExecReport::succeeded);
                let text = summary(&report);
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(report);
                (ok, text)
            },
        );
    }

    fn report_card(&mut self, ui: &mut Ui, r: &RunReport) {
        let t = self.theme;
        section_header(ui, &t, "Last profile switch", None);
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, &r.profile),
                |ui| {
                    let ok = r.stopped.is_none() && r.exec.as_ref().is_none_or(ExecReport::succeeded);
                    status_badge(
                        ui,
                        &t,
                        if ok { "Completed" } else { "Not completed" },
                        if ok { Tone::Success } else { Tone::Danger },
                    );
                },
            );
            if let Some(s) = &r.stopped {
                widgets::error_line(ui, &t, s, "Nothing was changed.");
            }
            for c in r.checks.iter().filter(|c| c.level != CheckLevel::Ok) {
                let tone = if c.level == CheckLevel::Block { Tone::Danger } else { Tone::Warning };
                ui.horizontal_wrapped(|ui| {
                    status_badge(ui, &t, if c.level == CheckLevel::Block { "Blocked" } else { "Note" }, tone);
                    ui.label(RichText::new(&c.title).color(t.text));
                })
                .response
                .on_hover_text(&c.detail);
            }
            if let Some(rp) = &r.restore_point {
                match rp {
                    Ok(m) => widgets::muted(ui, &t, m),
                    Err(e) => widgets::muted(ui, &t, e),
                };
            }
            if let Some(e) = &r.exec {
                for s in &e.results {
                    let verb = if s.action == StepAction::Apply { "Applied" } else { "Reverted" };
                    match &s.result {
                        Ok(()) => widgets::bullet(ui, &t, &format!("{verb} and verified: {}", s.name), t.success),
                        Err(err) => widgets::bullet(ui, &t, &format!("{}: {err}", s.name), t.danger),
                    }
                }
                if !e.not_attempted.is_empty() {
                    widgets::note(
                        ui,
                        &t,
                        format!(
                            "Stopped after the failure; {} change(s) were not attempted. Changes already made are kept \
                             and can be reverted individually or with Stock.",
                            e.not_attempted.len()
                        ),
                    );
                }
            }
            for (n, why) in &r.skipped {
                widgets::bullet(ui, &t, &format!("Skipped {n}: {why}"), t.text_muted);
            }
        });
    }
}

/// Worker side of a profile switch.
fn run_switch(
    profile: &str,
    name: &str,
    facts: Option<&HwFacts>,
    include_changed: bool,
    restore_point: bool,
) -> RunReport {
    let mut report = RunReport { profile: name.to_string(), ..Default::default() };
    let mut store = ProfileStore::load();
    let Some(wanted) = store.effective(profile) else {
        report.stopped = Some("That profile no longer exists.".into());
        return report;
    };
    // Fresh state, not the UI's cached copy.
    let catalogue = tweaks::all();
    let statuses: HashMap<&'static str, Status> = catalogue.iter().map(|t| (t.id, tweaks::status(t.id))).collect();
    let owned: HashSet<&'static str> = catalogue.iter().map(|t| t.id).filter(|id| tweaks::has_backup(id)).collect();
    let recs =
        recommend::recommend_all(&catalogue, &recommend::RecInput { facts, statuses: &statuses, warden_owned: &owned });
    let overridden: HashSet<String> =
        store.overrides.get(profile).map(|o| o.keys().cloned().collect()).unwrap_or_default();

    // Safety check over what this profile would change.
    let first = profiles::plan(
        &wanted,
        &PlanInput {
            statuses: &statuses,
            owned: &owned,
            recs: &recs,
            include_changed,
            blocked: &[],
            overridden: &overridden,
        },
    );
    let changes: Vec<PlannedChange> = first
        .iter()
        .filter(|s| matches!(s.action, StepAction::Apply | StepAction::Revert))
        .map(|s| PlannedChange { id: s.id, apply: s.action == StepAction::Apply })
        .collect();
    report.checks = preflight::evaluate(&preflight::gather(&changes));
    if !preflight::can_proceed(&report.checks) {
        report.stopped = Some("The safety check found a problem that affects every change (see below).".into());
        return report;
    }
    let blocked = preflight::blocked_tweaks(&report.checks);
    let steps = profiles::plan(
        &wanted,
        &PlanInput {
            statuses: &statuses,
            owned: &owned,
            recs: &recs,
            include_changed,
            blocked: &blocked,
            overridden: &overridden,
        },
    );
    report.skipped =
        steps.iter().filter(|s| s.action == StepAction::Skip).map(|s| (s.name.to_string(), s.reason.clone())).collect();

    if restore_point {
        report.restore_point = Some(crate::elevated::create_restore_point(&format!("before {name} profile")));
    }

    // Remember the configuration before the switch, then switch.
    // C7: saved before the first step, so a crash mid-switch still leaves
    // the earlier configuration reachable as "Previous".
    let before = profiles::snapshot(&statuses, &owned);
    store.begin_switch(profile, before);
    let _ = store.save();
    let exec = profiles::execute(
        &steps,
        |id, apply| if apply { crate::elevated::apply_tweak(id) } else { crate::elevated::revert_tweak(id) },
        tweaks::status,
    );
    store.finish_switch(exec.results.iter().any(|r| r.result.is_ok()), exec.succeeded());
    let _ = store.save();
    report.exec = Some(exec);
    report
}

fn summary(r: &RunReport) -> String {
    if let Some(s) = &r.stopped {
        return format!("{}: not switched. {s}", r.profile);
    }
    let Some(e) = &r.exec else { return format!("{}: nothing to do", r.profile) };
    let done = e.results.iter().filter(|x| x.result.is_ok()).count();
    if e.succeeded() {
        let skipped = if r.skipped.is_empty() { String::new() } else { format!(", {} skipped", r.skipped.len()) };
        format!("Switched to {}: {done} change(s) applied and verified{skipped}", r.profile)
    } else {
        format!(
            "{}: stopped after a failure ({done} change(s) done). See the report on Optimize > Profiles.",
            r.profile
        )
    }
}

fn step_action(ui: &mut Ui, t: &super::super::theme::Theme, s: &Step) {
    let (label, tone) = match s.action {
        StepAction::Apply => ("Apply", Tone::Info),
        StepAction::Revert => ("Restore original", Tone::Info),
        StepAction::Keep => ("No change", Tone::Muted),
        StepAction::Skip if s.conflict => ("Skip: changed outside Warden", Tone::Warning),
        StepAction::Skip => ("Skip", Tone::Warning),
    };
    status_badge(ui, t, label, tone).on_hover_text(&s.reason);
}

pub(in crate::ui) fn rec_pill(ui: &mut Ui, t: &super::super::theme::Theme, s: RecStatus) -> egui::Response {
    let tone = match s {
        RecStatus::Recommended => Tone::Success,
        RecStatus::Situational => Tone::Info,
        RecStatus::Experimental => Tone::Warning,
        RecStatus::AlreadyConfigured => Tone::Neutral,
        RecStatus::ConflictDetected => Tone::Danger,
        RecStatus::Unsupported | RecStatus::Unknown => Tone::Muted,
    };
    status_badge(ui, t, s.label(), tone)
}

/// Pure: summary lines about the PC.
fn pc_lines(f: &HwFacts) -> Vec<(&'static str, String)> {
    let mut v = Vec::new();
    if let Some(c) = &f.cpu {
        let mut s = c.model.clone();
        if let Some(l) = c.vcache_label() {
            s.push_str("  ·  ");
            s.push_str(l);
        } else if c.ccds == Some(2) {
            s.push_str("  ·  two CCDs");
        }
        if c.hybrid == Some(true) {
            s.push_str("  ·  P-cores + E-cores");
        }
        if let (Some(c), Some(th)) = (c.cores, c.threads) {
            s.push_str(&format!("  ·  {c} cores / {th} threads"));
        }
        v.push(("Processor", s));
    }
    for g in &f.gpus {
        let d =
            g.driver_vendor_version.clone().or_else(|| g.driver_raw.clone()).unwrap_or_else(|| "driver unknown".into());
        v.push(("Graphics", format!("{}  ·  driver {d}", g.name)));
    }
    if let Some(b) = &f.board {
        v.push(("Motherboard", b.clone()));
    }
    if let Some(b) = &f.bios {
        v.push(("BIOS", b.clone()));
    }
    if let Some(b) = f.windows_build {
        v.push(("Windows build", b.to_string()));
    }
    v.push((
        "Form factor",
        match f.is_laptop() {
            Some(true) => "Has a battery (laptop or handheld)".into(),
            Some(false) => "Desktop (no battery)".into(),
            None => "Unknown".into(),
        },
    ));
    for n in &f.nics {
        v.push(("Network adapter", format!("{}{}", n.description, if n.wireless { " (Wi-Fi)" } else { "" })));
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::cpu_facts;

    #[test]
    fn pc_summary_mentions_x3d_layout() {
        let f = HwFacts { cpu: Some(cpu_facts("AMD Ryzen 9 7950X3D", Some(16), Some(32))), ..Default::default() };
        assert!(pc_lines(&f)[0].1.contains("one of two CCDs"));
    }

    #[test]
    fn failed_switch_summary_never_says_switched() {
        let r = RunReport {
            profile: "Competitive".into(),
            exec: Some(ExecReport {
                results: vec![profiles::StepResult {
                    id: "hags",
                    name: "HAGS",
                    action: StepAction::Apply,
                    result: Err("x".into()),
                }],
                not_attempted: vec![],
            }),
            ..Default::default()
        };
        assert!(!summary(&r).starts_with("Switched"));
        let stopped = RunReport { profile: "Stock".into(), stopped: Some("blocked".into()), ..Default::default() };
        assert!(summary(&stopped).contains("not switched"));
    }
}
