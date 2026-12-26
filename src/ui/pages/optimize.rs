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
use crate::tweaks::{self, Elsewhere, Status};

/// Result of the last profile switch (written by the worker).
#[derive(Clone, Debug, Default)]
pub(in crate::ui) struct RunReport {
    pub profile: String,
    pub checks: Vec<PreCheck>,
    pub exec: Option<ExecReport>,
    pub skipped: Vec<(String, String)>,
    pub restore_point: Option<String>,
    pub stopped: Option<String>,
    /// The switch ran, but this couldn't be written down.
    pub not_saved: Option<String>,
    /// Ids of the changes made that Windows only uses after a restart.
    pub restart: Vec<String>,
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
    /// The profile a switch was interrupted for, until the user dismisses the
    /// note or a later switch changes something.
    interrupted: Option<String>,
}

impl WardenApp {
    pub(in crate::ui) fn optimize_enter(&mut self) {
        self.optp.store = Some(ProfileStore::load());
        self.optp.armed = false;
        self.note_interrupted();
    }

    /// Keep the name of an interrupted switch: the file says it only until the
    /// next save. While a switch runs, the file names that one.
    fn note_interrupted(&mut self) {
        let store = self.optp.store.as_ref().filter(|_| self.busy.is_none());
        if let Some(id) = store.and_then(|s| s.interrupted.clone()) {
            self.optp.interrupted = Some(id);
        }
    }

    /// Save the profiles after a change on this page.
    fn save_profiles(&mut self) -> Result<(), String> {
        self.opt_store().save_or_reload()
    }

    #[cfg(test)]
    pub(in crate::ui) fn optp_test_name(&mut self, name: &str) {
        self.optp.new_name = name.into();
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
            // Previous now holds what was set before this switch, and the
            // report below says how it ended.
            if r.exec.as_ref().is_some_and(|e| e.succeeded() || e.results.iter().any(|x| x.result.is_ok())) {
                self.optp.interrupted = None;
            }
            self.optp.last = Some(r);
        }
        self.interrupted_note(ui);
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
            Some("What suits this PC. Click a setting's name to open it on Tweaks, where you can turn it on. Nothing changes here."),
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

    /// Warden closed or the PC lost power during a switch.
    fn interrupted_note(&mut self, ui: &mut Ui) {
        let Some(id) = self.optp.interrupted.clone().filter(|_| self.busy.is_none()) else { return };
        let t = self.theme;
        let text = if id == "previous" {
            "Going back to Previous was interrupted, so only some of its settings may be in place. Apply Previous \
             again to finish."
                .to_string()
        } else {
            let name = self.opt_store().get(&id).map_or(id, |m| m.name);
            format!(
                "Switching to {name} was interrupted, so only some of its settings may be in place. Apply it again \
                 to finish, or apply Previous to go back to your settings from before it."
            )
        };
        let mut dismiss = false;
        widgets::callout_with(ui, &t, Tone::Warning, None, |ui| {
            header_row(
                ui,
                |ui| {
                    ui.label(RichText::new("The last profile switch didn't finish").color(t.warning));
                },
                |ui| dismiss = ui.add(widgets::quiet_button(&t, "Dismiss")).clicked(),
            );
            widgets::muted(ui, &t, text);
        });
        ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
        if dismiss {
            // Saved, so the next start doesn't say it again.
            if let Err(e) = self.save_profiles() {
                self.toast(false, e);
            }
            self.optp.interrupted = None;
        }
    }

    fn profiles_card(&mut self, ui: &mut Ui, recs: &[Recommendation]) {
        let t = self.theme;
        section_header_help(
            ui,
            &t,
            "Profiles",
            Some(
                "Pick a profile, check the list, then press Review and apply below it. Nothing changes until you \
                 confirm. Stock puts your original settings back.",
            ),
            "A profile only turns off settings Warden turned on. Apply changes one setting at a time and stops when \
             one can't be turned on. Previous holds your settings from before the last switch, without Performance \
             Experimental ones. If a switch stops halfway, it keeps the ones from before it until a switch \
             finishes. Stock puts back the original values of the settings on the Tweaks page.",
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
            elsewhere: &self.tweak_elsewhere,
            recs,
            facts: self.intel.facts(),
            builtin: profiles::wardens_own(&selected),
            include_changed: self.optp.include_changed,
            blocked: &[],
            overridden: &overridden,
        };
        let steps = profiles::plan(&wanted, &plan_input);
        let changes = steps.iter().filter(|s| s.changes()).count();
        let drops_link = steps.iter().any(|s| s.changes() && tweaks::drops_connection(s.id));
        let rechecks_power = profiles::rechecks_power(&steps);

        let mut pick: Option<String> = None;
        let mut toggle: Option<(String, bool)> = None;
        let mut reset_overrides = false;
        let mut apply_now = false;
        let mut delete: Option<String> = None;
        let mut save_new = false;
        // Before the first read every setting would be left out.
        let read = !self.statuses.is_empty();
        let wait = apply_waits(busy, self.intel.loading, self.intel.facts().is_some());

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
                table::header(ui, &t, &w, &["Setting", "Now", "In profile", "What happens", ""]);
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
                                // A running switch saves the profiles when it ends.
                                if busy {
                                    ui.disable();
                                }
                                let r = pill_switch(ui, &t, PillSwitch::new(s.want, s.name)).on_hover_text(
                                    "Override this setting for this profile (kept apart from the profile itself). \
                                     Nothing changes until you apply.",
                                );
                                if r.clicked() {
                                    toggle = Some((s.id.to_string(), !s.want));
                                }
                                table::caption(ui, &t, if s.want { "Yes" } else { "No" });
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
            if rechecks_power {
                widgets::note(
                    ui,
                    &t,
                    "Each power plan has its own processor and Wi-Fi settings. Warden checks them again once the \
                     power plan has changed, so what happens to them can differ from this list.",
                );
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.checkbox(&mut self.optp.include_changed, "Include settings changed outside Warden").on_hover_text(
                    "Off: settings the profile turns on are left as they are if something else changed them. On: \
                         Warden applies them too. Undoing a setting never overwrites a later change.",
                );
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
                    let why = wait.unwrap_or("Nothing to change for this profile on this PC");
                    if ui
                        .add_enabled(changes > 0 && wait.is_none(), primary_button(&t, &label))
                        .on_disabled_hover_text(why)
                        .clicked()
                    {
                        self.optp.armed = true;
                    }
                } else {
                    ui.label(
                        RichText::new(format!(
                            "Apply {} now? A safety check runs first.",
                            crate::util::count(changes, "change", "changes")
                        ))
                        .color(t.text),
                    );
                    if drops_link {
                        widgets::muted(ui, &t, tweaks::LINK_DROP_NOTE);
                    }
                    if ui
                        .add_enabled(wait.is_none(), primary_button(&t, "Apply now"))
                        .on_disabled_hover_text(wait.unwrap_or_default())
                        .clicked()
                    {
                        apply_now = true;
                    }
                    if ui.add(secondary_button(&t, "Cancel")).clicked() {
                        self.optp.armed = false;
                    }
                }
                if busy {
                    ui.disable();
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
                ui.add(
                    egui::TextEdit::singleline(&mut self.optp.new_name)
                        .char_limit(40)
                        .hint_text("Name")
                        .desired_width(180.0),
                );
                if ui
                    .add_enabled(
                        !busy && read && !self.optp.new_name.trim().is_empty(),
                        secondary_button(&t, "Save current settings as a profile"),
                    )
                    .on_hover_text("A custom profile with every setting Warden can read, as it is right now")
                    .on_disabled_hover_text(if busy {
                        "Another action is running"
                    } else if !read {
                        "Warden is still reading the current settings"
                    } else {
                        "Enter a name first"
                    })
                    .clicked()
                {
                    save_new = true;
                }
            });
            if store.unreadable {
                widgets::error_line(
                    ui,
                    &t,
                    "Warden couldn't read profiles.json, so profiles can't be switched or saved.",
                    profiles::UNREADABLE_FIX,
                );
            } else if store.restarted {
                widgets::note(
                    ui,
                    &t,
                    "profiles.json was damaged, so your own profiles and choices aren't listed. A copy of it is in \
                     Warden's data folder (Settings > Open folder).",
                );
            } else if store.read_only {
                widgets::error_line(
                    ui,
                    &t,
                    "profiles.json was written by a newer Warden, so this version doesn't save over it.",
                    "Profiles can't be switched or saved. Update Warden to use them.",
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
            self.opt_store().set_override(&selected, &tweak, Some(want));
            if let Err(e) = self.save_profiles() {
                self.toast(false, e);
            }
        }
        if reset_overrides {
            self.opt_store().overrides.remove(&selected);
            if let Err(e) = self.save_profiles() {
                self.toast(false, e);
            }
        }
        if let Some(id) = delete {
            self.opt_store().delete_custom(&id);
            match self.save_profiles() {
                Ok(()) => self.toast(true, "Profile deleted"),
                Err(e) => self.toast(false, e),
            }
            self.optp.selected = None;
        }
        if save_new {
            // One that can't be told is left out: Off would be a guess, and
            // would undo a change that still holds on another adapter.
            let on = |id: &str| match self.status_of(id) {
                now if tweaks::has_backup(id) => profiles::is_on(now, tweaks::recorded_status(id, now).0),
                Status::Unknown => None,
                now => Some(now == Status::Applied),
            };
            let settings: BTreeMap<String, bool> =
                self.tweaks.iter().filter_map(|tw| Some((tw.id.to_string(), on(tw.id)?))).collect();
            let name = self.optp.new_name.trim().to_string();
            let added = self.opt_store().add_custom(&name, settings);
            match added.and_then(|id| self.save_profiles().map(|()| id)) {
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
                widgets::muted(ui, &t, rp);
            }
            if let Some(e) = &r.exec {
                for s in &e.results {
                    let verb = if s.action == StepAction::Apply { "Applied" } else { "Reverted" };
                    match &s.result {
                        Ok(()) if s.note.is_some() => {
                            let why = s.note.as_deref().unwrap_or_default();
                            widgets::bullet(ui, &t, &format!("{}: {why}", s.name), t.warning)
                        }
                        Ok(()) => widgets::bullet(ui, &t, &format!("{verb} and verified: {}", s.name), t.success),
                        Err(err) => widgets::bullet(ui, &t, &format!("{}: {err}", s.name), t.danger),
                    }
                }
                if !e.not_attempted.is_empty() {
                    widgets::note(
                        ui,
                        &t,
                        format!(
                            "Stopped after the failure; {} not attempted. Changes already made are kept \
                             and can be reverted individually or with Stock.",
                            crate::util::count(e.not_attempted.len(), "change was", "changes were")
                        ),
                    );
                }
            }
            if let Some(n) = crate::restart_pending::note(&r.restart) {
                widgets::bullet(ui, &t, &n, t.warning);
            }
            if let Some(e) = &r.not_saved {
                let text = format!(
                    "Warden couldn't write down that this switch finished ({e}). It may say later that the switch \
                     didn't finish; the settings listed here are as shown."
                );
                widgets::bullet(ui, &t, &text, t.warning);
            }
            for (n, why) in &r.skipped {
                widgets::bullet(ui, &t, &format!("Skipped {n}: {why}"), t.text_muted);
            }
        });
    }
}

/// Why a profile can't be applied right now, if so (pure). Without the
/// hardware details, settings that depend on them would be skipped. Only while
/// they are being read: a read that fails or takes too long
/// (`intel::READ_TIMEOUT`) doesn't keep profiles from use.
fn apply_waits(busy: bool, hw_loading: bool, hw_known: bool) -> Option<&'static str> {
    if busy {
        Some("Another action is running")
    } else if hw_loading && !hw_known {
        Some("Warden is still reading this PC's hardware")
    } else {
        None
    }
}

/// The engine behind a profile switch, and what the user asked for.
struct Engine<'a> {
    wanted: BTreeMap<String, bool>,
    facts: Option<&'a HwFacts>,
    /// `wanted` is one of Warden's own profiles.
    builtin: bool,
    include_changed: bool,
    overridden: HashSet<String>,
}

/// Some settings as they are now, those Warden changed, how these stand where
/// Warden changed them, and the ones that hold on another adapter or in
/// another power plan.
struct State {
    statuses: HashMap<&'static str, Status>,
    owned: HashSet<&'static str>,
    recorded: HashMap<&'static str, Status>,
    elsewhere: HashMap<&'static str, Elsewhere>,
}

fn read_state(ids: &[&'static str]) -> State {
    let statuses: HashMap<_, _> = ids.iter().map(|id| (*id, tweaks::status(id))).collect();
    let owned: HashSet<_> = ids.iter().copied().filter(|id| tweaks::has_backup(id)).collect();
    let (mut recorded, mut elsewhere) = (HashMap::new(), HashMap::new());
    for id in &owned {
        let (status, place) = tweaks::recorded_status(id, statuses[id]);
        recorded.insert(*id, status);
        elsewhere.extend(place.map(|p| (*id, p)));
    }
    State { statuses, owned, recorded, elsewhere }
}

/// The name of the power plan Warden's record of `id` is for.
fn recorded_plan(id: &str) -> Option<String> {
    let r = crate::corrections::record_of(&crate::backup::Backup::load(), id)?;
    crate::probe::gaming::plan_name(&crate::corrections::guid_from_str(&r.scheme)?)
}

impl Engine<'_> {
    /// Plan `wanted` with a safety check over what it would change. A setting
    /// the check blocks is skipped with the check's reason.
    fn plan(&self, wanted: &BTreeMap<String, bool>, now: &State) -> (Vec<PreCheck>, Vec<Step>) {
        let State { statuses, owned, elsewhere, .. } = now;
        let recs = recommend::recommend_all(
            &tweaks::all(),
            &recommend::RecInput { facts: self.facts, statuses, warden_owned: owned, elsewhere },
        );
        let plan = |blocked: &[&'static str]| {
            profiles::plan(
                wanted,
                &PlanInput {
                    statuses,
                    owned,
                    elsewhere,
                    recs: &recs,
                    facts: self.facts,
                    builtin: self.builtin,
                    include_changed: self.include_changed,
                    blocked,
                    overridden: &self.overridden,
                },
            )
        };
        let changes: Vec<PlannedChange> = plan(&[])
            .iter()
            .filter(|s| s.changes())
            .map(|s| PlannedChange { id: s.id, apply: s.action == StepAction::Apply })
            .collect();
        let checks = preflight::evaluate(&preflight::gather(&changes));
        let mut steps = plan(&preflight::blocked_tweaks(&checks));
        for s in &mut steps {
            if let Some(why) = preflight::block_reason(&checks, s.id) {
                s.reason = why;
            } else if s.action == StepAction::Skip && elsewhere.get(s.id) == Some(&Elsewhere::OtherPlan) {
                s.reason = recommend::elsewhere_reason(Elsewhere::OtherPlan, recorded_plan(s.id).as_deref());
            }
        }
        (checks, steps)
    }
}

impl profiles::Switcher for Engine<'_> {
    fn run(&mut self, id: &str, apply: bool) -> Result<(), String> {
        if apply {
            crate::elevated::apply_tweak(id)
        } else {
            crate::elevated::revert_tweak(id)
        }
    }
    fn status(&mut self, id: &str) -> Status {
        tweaks::status(id)
    }
    fn held(&mut self, id: &str) -> bool {
        // A backup that can't be read whole may still hold it.
        crate::backup::restores_blocked().is_some() || tweaks::has_backup(id)
    }
    fn unreachable(&mut self) -> bool {
        crate::elevated::unreachable()
    }
    fn recheck(&mut self, steps: Vec<Step>) -> Vec<Step> {
        let ids: Vec<&'static str> = steps.iter().map(|s| s.id).collect();
        if ids.is_empty() {
            return steps;
        }
        let wanted = steps.iter().map(|s| (s.id.to_string(), s.want)).collect();
        let (checks, mut steps) = self.plan(&wanted, &read_state(&ids));
        // The backups stopped being usable meanwhile: nothing more is applied.
        if let Some(c) = checks.iter().find(|c| c.level == CheckLevel::Block && c.tweak.is_none()) {
            for s in steps.iter_mut().filter(|s| s.changes()) {
                (s.action, s.reason) = (StepAction::Skip, c.detail.clone());
            }
        }
        steps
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
    let overridden: HashSet<String> =
        store.overrides.get(profile).map(|o| o.keys().cloned().collect()).unwrap_or_default();
    let builtin = profiles::wardens_own(profile);
    let mut engine = Engine { wanted, facts, builtin, include_changed, overridden };
    // Fresh state, not the UI's cached copy.
    let ids: Vec<&'static str> = tweaks::all().iter().map(|t| t.id).collect();
    let now = read_state(&ids);
    let (checks, steps) = engine.plan(&engine.wanted, &now);
    report.checks = checks;
    if !preflight::can_proceed(&report.checks) {
        report.stopped = Some("The safety check found a problem that affects every change (see below).".into());
        return report;
    }
    report.skipped = skipped(&steps);

    if restore_point {
        // Asked for as a safety net: without it, nothing is changed.
        match crate::elevated::create_restore_point(&format!("before {name} profile")) {
            Ok(m) => report.restore_point = Some(m),
            Err(e) => {
                report.stopped = Some(format!(
                    "{e} Nothing was changed. To switch without one, untick \"Create a System Restore point first\"."
                ));
                return report;
            }
        }
    }

    // Remember the configuration before the switch, then switch.
    // C7: saved before the first step, so a crash mid-switch still leaves
    // the earlier configuration reachable as "Previous".
    let before = profiles::snapshot(&now.statuses, &now.owned, &now.recorded);
    store.begin_switch(profile, before);
    if let Err(e) = store.save() {
        report.stopped =
            Some(format!("Your current settings couldn't be saved as Previous ({e}), so nothing was changed."));
        return report;
    }
    let (exec, restart) =
        crate::restart_pending::collect(|| crate::elevated::batch(|| profiles::execute(&steps, &mut engine)));
    report.restart = restart;
    report.skipped = skipped(&exec.steps);
    // A step can fail after its change was made (the helper stopped before it
    // answered): then Warden's record of it has come or gone.
    let changed = |r: &profiles::StepResult| r.result.is_ok() || tweaks::has_backup(r.id) != now.owned.contains(r.id);
    store.finish_switch(exec.results.iter().any(changed), exec.succeeded());
    report.not_saved = store.save().err();
    report.exec = Some(exec);
    report
}

fn skipped(steps: &[Step]) -> Vec<(String, String)> {
    steps.iter().filter(|s| s.action == StepAction::Skip).map(|s| (s.name.to_string(), s.reason.clone())).collect()
}

fn summary(r: &RunReport) -> String {
    if let Some(s) = &r.stopped {
        return format!("{}: not switched. {s}", r.profile);
    }
    let Some(e) = &r.exec else { return format!("{}: nothing to do", r.profile) };
    let ok = e.results.iter().filter(|x| x.result.is_ok());
    // A note: Warden let go of the setting without putting it back.
    let (left, done): (Vec<_>, Vec<_>) = ok.partition(|x| x.note.is_some());
    let changes = crate::util::count(done.len(), "change", "changes");
    let text = if e.succeeded() {
        let left =
            if left.is_empty() { String::new() } else { format!(", {} left as is (see the report)", left.len()) };
        let skipped = if r.skipped.is_empty() { String::new() } else { format!(", {} skipped", r.skipped.len()) };
        format!("Switched to {}: {changes} applied and verified{left}{skipped}", r.profile)
    } else {
        // A failed undo doesn't stop the rest.
        let what = if e.not_attempted.is_empty() { "some settings failed" } else { "stopped after a failure" };
        format!("{}: {what} ({changes} done). See the report on Optimize > Profiles.", r.profile)
    };
    crate::restart_pending::with_note(text, &r.restart)
}

fn step_action(ui: &mut Ui, t: &super::super::theme::Theme, s: &Step) {
    let (label, tone) = match s.action {
        StepAction::Apply => ("Will be applied", Tone::Info),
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
            Some(true) => "Looks like a laptop or handheld".into(),
            Some(false) => "Desktop".into(),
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
    fn a_profile_waits_only_for_the_first_hardware_read() {
        assert!(apply_waits(false, true, false).unwrap().contains("hardware"));
        assert_eq!(apply_waits(false, true, true), None, "read again: the earlier details are used");
        assert_eq!(apply_waits(false, false, false), None, "the read failed or timed out");
        assert!(apply_waits(true, false, true).is_some());
    }

    #[test]
    fn failed_switch_summary_never_says_switched() {
        let mut r = RunReport {
            profile: "Competitive".into(),
            exec: Some(ExecReport {
                results: vec![profiles::StepResult {
                    id: "hags",
                    name: "HAGS",
                    action: StepAction::Apply,
                    result: Err("x".into()),
                    note: None,
                }],
                not_attempted: vec![],
                steps: vec![],
            }),
            ..Default::default()
        };
        assert!(!summary(&r).starts_with("Switched"));
        assert!(!summary(&r).contains("stopped"), "everything was tried");
        r.exec.as_mut().unwrap().not_attempted.push("game_mode");
        assert!(summary(&r).contains("stopped after a failure"));
        let stopped = RunReport { profile: "Stock".into(), stopped: Some("blocked".into()), ..Default::default() };
        assert!(summary(&stopped).contains("not switched"));
    }
}
