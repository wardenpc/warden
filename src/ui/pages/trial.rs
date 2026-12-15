//! Benchmarks > "Test a change": the guided before/after assistant over
//! `crate::bench::trial` (guidance) and the normal comparison + verdict.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;

use eframe::egui::{self, Margin, RichText, Ui};

use super::super::widgets::{
    self, card, card_title, primary_button, secondary_button, small_button, status_badge, Tone,
};
use super::super::WardenApp;
use super::compare::{comparison_view, list_labels, run_comparison, Request};
use crate::bench::compare::{Comparison, GroupSpec};
use crate::bench::model::SessionMeta;
use crate::bench::scenario;
use crate::bench::store;
use crate::bench::trial::{self, SavedResult, Stage, Trial, Trials};
use crate::bench::verdict::{self, Outcome};
use crate::ident::Uuid;

#[derive(Default)]
pub(in crate::ui) struct TrialState {
    trials: Option<Trials>,
    /// The trial shown in the card.
    open: Option<Uuid>,
    new_change: String,
    new_test: String,
    result: Option<Receiver<Result<Comparison, String>>>,
    comparison: Option<(Uuid, Arc<Comparison>)>,
    show_past: bool,
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn tone(o: Outcome) -> Tone {
    match o {
        Outcome::Benefit => Tone::Success,
        Outcome::Worse => Tone::Danger,
        Outcome::NoDifference => Tone::Neutral,
        Outcome::Inconclusive => Tone::Warning,
    }
}

fn tone_of_label(label: &str) -> Tone {
    [Outcome::Benefit, Outcome::Worse, Outcome::NoDifference, Outcome::Inconclusive]
        .into_iter()
        .find(|o| o.label() == label)
        .map(tone)
        .unwrap_or(Tone::Neutral)
}

impl WardenApp {
    fn trials_dir(&self) -> std::path::PathBuf {
        store::bench_dir(&crate::util::data_dir())
    }

    fn trials_save(&mut self) {
        let dir = self.trials_dir();
        if let Some(ts) = &self.trialp.trials {
            if let Err(e) = trial::save(&dir, ts) {
                self.toast(false, e);
            }
        }
    }

    fn trial_mut(&mut self, id: Uuid) -> Option<&mut Trial> {
        self.trialp.trials.as_mut().and_then(|ts| ts.list.iter_mut().find(|t| t.id == id))
    }

    fn trial_verdict_start(&mut self, t: &Trial, sessions: &[SessionMeta]) {
        let labels_all = list_labels(sessions);
        let mut chosen: Vec<(&SessionMeta, &String)> =
            sessions.iter().zip(&labels_all).filter(|(m, _)| t.contains(&m.id)).collect();
        chosen.sort_by_key(|(m, _)| (m.captured_at.unwrap_or(m.imported_at), m.imported_at));
        let ids: Vec<Uuid> = chosen.iter().map(|(m, _)| m.id).collect();
        let labels: Vec<String> = chosen.iter().map(|(_, l)| (*l).clone()).collect();
        let before: Vec<usize> = (0..ids.len()).filter(|&i| t.before.contains(&ids[i])).collect();
        let after: Vec<usize> = (0..ids.len()).filter(|&i| t.after.contains(&ids[i])).collect();
        if before.is_empty() || after.is_empty() {
            self.toast(false, "Both sides need at least one run that still exists.");
            return;
        }
        let req = Request {
            ids,
            labels,
            groups: vec![
                GroupSpec { label: "Before".into(), runs: before },
                GroupSpec { label: "After".into(), runs: after },
            ],
            baseline: 0,
        };
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let base = self.trials_dir();
        std::thread::spawn(move || {
            let cancel = AtomicBool::new(false);
            let r = std::panic::catch_unwind(|| run_comparison(&base, &req, &cancel))
                .unwrap_or_else(|_| Err("The comparison failed unexpectedly.".into()));
            let _ = tx.send(r);
            ctx.request_repaint();
        });
        self.trialp.result = Some(rx);
        self.trialp.comparison = None;
    }

    fn trial_poll(&mut self) {
        let Some(rx) = &self.trialp.result else { return };
        let Ok(r) = rx.try_recv() else { return };
        self.trialp.result = None;
        match r {
            Ok(c) => {
                let stated = self.trialp.open.and_then(|id| self.trial_mut(id).map(|t| t.change.clone()));
                let v = verdict::judge_stated(&c, 0, stated.as_deref());
                if let Some(id) = self.trialp.open {
                    if let Some(t) = self.trial_mut(id) {
                        t.result =
                            Some(SavedResult { outcome: v.outcome.label().into(), headline: v.headline.clone() });
                    }
                    self.trials_save();
                    self.trialp.comparison = Some((id, Arc::new(c)));
                }
            }
            Err(e) => self.toast(false, e),
        }
    }

    pub(super) fn trial_card(&mut self, ui: &mut Ui) {
        if self.trialp.trials.is_none() {
            self.trialp.trials = Some(trial::load(&self.trials_dir()));
            self.trialp.open = self
                .trialp
                .trials
                .as_ref()
                .and_then(|ts| ts.list.iter().find(|t| t.stage() != Stage::Finished).map(|t| t.id));
        }
        self.trial_poll();
        let t = self.theme;
        let sessions = self.bench_sessions().unwrap_or_default();
        let trials = self.trialp.trials.clone().unwrap_or_default();
        let read_only = trials.read_only.clone();
        let open = self.trialp.open.and_then(|id| trials.list.iter().find(|x| x.id == id).cloned());

        card(ui, &t, |ui| {
            widgets::header_row(
                ui,
                |ui| card_title(ui, &t, "Test a change"),
                |ui| {
                    if open.is_some() && ui.add(widgets::quiet_button(&t, "Close")).clicked() {
                        self.trialp.open = None;
                        self.trialp.comparison = None;
                    }
                },
            );
            for n in &trials.notes {
                widgets::bullet(ui, &t, n, t.warning);
            }
            if let Some(r) = &read_only {
                widgets::bullet(ui, &t, r, t.warning);
            }
            match &open {
                None => self.trial_new_form(ui, read_only.is_none()),
                Some(tr) => self.trial_view(ui, tr, &sessions),
            }
            let past: Vec<&Trial> = trials.list.iter().filter(|x| Some(x.id) != self.trialp.open).collect();
            if !past.is_empty() {
                ui.add_space(4.0);
                egui::CollapsingHeader::new(
                    RichText::new(format!("Earlier tests ({})", past.len())).size(13.0).color(t.text_muted),
                )
                .id_salt("trial_past")
                .default_open(self.trialp.show_past)
                .show(ui, |ui| {
                    for p in past {
                        widgets::header_row(
                            ui,
                            |ui| {
                                ui.label(RichText::new(&p.change).color(t.text));
                                match &p.result {
                                    Some(r) => {
                                        status_badge(ui, &t, &r.outcome, tone_of_label(&r.outcome));
                                    }
                                    None => {
                                        widgets::note(ui, &t, "in progress");
                                    }
                                }
                            },
                            |ui| {
                                if read_only.is_none()
                                    && widgets::delete_with_confirm(
                                        ui,
                                        &t,
                                        ("trial", p.id),
                                        "Delete",
                                        "Yes, delete",
                                        None,
                                    )
                                {
                                    if let Some(ts) = &mut self.trialp.trials {
                                        ts.list.retain(|x| x.id != p.id);
                                    }
                                    self.trials_save();
                                }
                                if ui.add(small_button(&t, "Open", t.accent)).clicked() {
                                    self.trialp.open = Some(p.id);
                                    self.trialp.comparison = None;
                                }
                            },
                        );
                    }
                });
            }
        });
    }

    fn trial_new_form(&mut self, ui: &mut Ui, writable: bool) {
        let t = self.theme;
        widgets::muted(
            ui,
            &t,
            "Find out whether one change made a measurable difference. Record the same test a few times before the \
             change and a few times after; Warden compares the two sides and only reports an improvement when the \
             difference is bigger than the run-to-run variation and nothing else changed.",
        );
        egui::Grid::new("trial_new").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
            ui.label(RichText::new("What you're changing").color(t.text_muted));
            ui.add(
                egui::TextEdit::singleline(&mut self.trialp.new_change)
                    .hint_text("e.g. Game Mode off")
                    .desired_width(320.0)
                    .margin(Margin::symmetric(8, 6)),
            );
            ui.end_row();
            ui.label(RichText::new("Your test").color(t.text_muted));
            ui.add(
                egui::TextEdit::singleline(&mut self.trialp.new_test)
                    .hint_text("e.g. CS2 workshop benchmark map, 1080p, 60 s")
                    .desired_width(320.0)
                    .margin(Margin::symmetric(8, 6)),
            );
            ui.end_row();
        });
        let ok = writable && !self.trialp.new_change.trim().is_empty();
        if ui.add_enabled(ok, primary_button(&t, "Start")).clicked() {
            match Trial::new(&self.trialp.new_change, &self.trialp.new_test, now()) {
                Ok(tr) => {
                    self.trialp.open = Some(tr.id);
                    if let Some(ts) = &mut self.trialp.trials {
                        ts.list.insert(0, tr);
                    }
                    self.trialp.new_change.clear();
                    self.trialp.new_test.clear();
                    self.trials_save();
                }
                Err(e) => self.toast(false, e),
            }
        }
    }

    fn trial_view(&mut self, ui: &mut Ui, tr: &Trial, sessions: &[SessionMeta]) {
        let t = self.theme;
        let g = trial::guide(tr, sessions);
        let writable = self.trialp.trials.as_ref().is_some_and(|ts| ts.read_only.is_none());
        ui.label(RichText::new(&tr.change).font(super::super::theme::semibold(15.0)).color(t.text));
        if !tr.test.is_empty() {
            widgets::note(ui, &t, format!("Test: {}", tr.test));
        }
        ui.horizontal_wrapped(|ui| {
            for (n, label) in [(1u8, "Before runs"), (2, "Make the change"), (3, "After runs"), (4, "Verdict")] {
                let tone = if n < g.step || g.stage == Stage::Finished {
                    Tone::Success
                } else if n == g.step {
                    Tone::Info
                } else {
                    Tone::Muted
                };
                status_badge(ui, &t, &format!("{n}. {label}"), tone);
            }
        });
        ui.label(RichText::new(&g.next).color(t.text));

        let want = tr
            .before
            .iter()
            .chain(&tr.after)
            .find_map(|id| sessions.iter().find(|m| m.id == *id))
            .and_then(scenario::key);
        let label_of = |id: &Uuid| -> String {
            sessions
                .iter()
                .find(|m| m.id == *id)
                .map(|m| {
                    let fps = trial::avg_fps(m).map(|f| format!("{f:.1} FPS avg")).unwrap_or_else(|| "n/a".into());
                    format!("{} · {fps}", m.title)
                })
                .unwrap_or_else(|| "(deleted run)".into())
        };
        let mut remove: Option<Uuid> = None;
        for (side, ids, s) in [("Before", &tr.before, &g.before), ("After", &tr.after, &g.after)] {
            if ids.is_empty() && side == "After" && g.stage == Stage::Before {
                continue;
            }
            let var = s.cv_pct.map(|c| format!(", varies {c:.1}%")).unwrap_or_default();
            widgets::muted(ui, &t, format!("{side}: {} of {} runs{var}", s.runs, s.needed));
            for id in ids {
                widgets::header_row(
                    ui,
                    |ui| {
                        let odd =
                            want.is_some() && sessions.iter().find(|m| m.id == *id).and_then(scenario::key) != want;
                        if odd {
                            widgets::bullet(ui, &t, &format!("{} · different game", label_of(id)), t.warning);
                        } else {
                            widgets::bullet(ui, &t, &label_of(id), t.text_muted);
                        }
                    },
                    |ui| {
                        if writable
                            && g.stage != Stage::Finished
                            && ui.add(widgets::small_danger_button(&t, "Remove")).clicked()
                        {
                            remove = Some(*id);
                        }
                    },
                );
            }
        }

        let mut add: Option<Uuid> = None;
        if writable && !g.candidates.is_empty() {
            let side = if g.stage == Stage::Before { "before" } else { "after" };
            widgets::muted(ui, &t, format!("Imported since this step started, not yet used (add as {side}):"));
            for id in &g.candidates {
                widgets::header_row(
                    ui,
                    |ui| {
                        ui.label(RichText::new(label_of(id)).color(t.text));
                    },
                    |ui| {
                        if ui.add(small_button(&t, &format!("Add as {side}"), t.accent)).clicked() {
                            add = Some(*id);
                        }
                    },
                );
            }
        } else if writable && g.stage != Stage::Finished && !g.can_advance {
            widgets::note(ui, &t, "Import each capture with Import below; it then shows up here to add.");
        }
        if !g.other_game.is_empty() && g.stage != Stage::Finished {
            let mut games: Vec<&str> = g.other_game.iter().map(|(_, k)| k.as_str()).collect();
            games.dedup();
            widgets::note(
                ui,
                &t,
                format!(
                    "Not offered: {} newer run(s) from another game ({}). A test compares the same game with itself; \
                     set a run's game name in its details if it's wrong.",
                    g.other_game.len(),
                    games.join(", ")
                ),
            );
        }

        let mut advance = false;
        let mut verdict_now = false;
        let mut finish = false;
        let mut reopen = false;
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| match g.stage {
            Stage::Before => {
                if ui.add_enabled(writable && g.can_advance, primary_button(&t, "I've made the change")).clicked() {
                    advance = true;
                }
            }
            Stage::After => {
                let busy = self.trialp.result.is_some();
                if ui.add_enabled(writable && g.can_advance && !busy, primary_button(&t, "Get the verdict")).clicked() {
                    verdict_now = true;
                }
                if busy {
                    widgets::spinner(ui, &t);
                }
                if tr.result.is_some() && ui.add_enabled(writable, secondary_button(&t, "Finish")).clicked() {
                    finish = true;
                }
            }
            Stage::Finished => {
                if ui.add_enabled(writable, secondary_button(&t, "Add more runs")).clicked() {
                    reopen = true;
                }
                if ui.add(secondary_button(&t, "Show the comparison")).clicked() {
                    verdict_now = true;
                }
            }
        });

        // The verdict for this trial (fresh, or the saved headline).
        let fresh = self.trialp.comparison.as_ref().filter(|(id, _)| *id == tr.id).map(|(_, c)| Arc::clone(c));
        if let Some(c) = &fresh {
            let v = verdict::judge_stated(c, 0, Some(&tr.change));
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                status_badge(ui, &t, v.outcome.label(), tone(v.outcome)).on_hover_text(v.outcome.explain());
                ui.label(RichText::new(&v.headline).color(t.text));
            });
            for l in v.reasons.iter().chain(&v.measurements) {
                widgets::bullet(ui, &t, l, t.text_muted);
            }
            for l in &v.confounders {
                widgets::bullet(ui, &t, l, t.warning);
            }
            if let Some(n) = v.runs_needed {
                widgets::note(ui, &t, format!("Record at least {n} runs on each side, then ask again."));
            }
            for l in &v.caveats {
                widgets::note(ui, &t, l);
            }
            egui::CollapsingHeader::new(RichText::new("Full comparison").size(13.0).color(t.text_muted))
                .id_salt(("trial_cmp", tr.id.to_string()))
                .show(ui, |ui| comparison_view(ui, &t, c));
        } else if let Some(r) = &tr.result {
            ui.horizontal_wrapped(|ui| {
                status_badge(ui, &t, &r.outcome, tone_of_label(&r.outcome));
                ui.label(RichText::new(&r.headline).color(t.text));
            });
        }

        let id = tr.id;
        if let Some(r) = remove {
            if let Some(x) = self.trial_mut(id) {
                x.before.retain(|i| *i != r);
                x.after.retain(|i| *i != r);
                x.result = None;
            }
            self.trials_save();
        }
        if let Some(a) = add {
            if let Some(x) = self.trial_mut(id) {
                if x.change_at.is_none() {
                    x.before.push(a);
                } else {
                    x.after.push(a);
                }
                x.result = None;
            }
            self.trials_save();
        }
        if advance {
            if let Some(x) = self.trial_mut(id) {
                x.change_at = Some(now());
            }
            self.trials_save();
        }
        if finish {
            if let Some(x) = self.trial_mut(id) {
                x.finished_at = Some(now());
            }
            self.trials_save();
        }
        if reopen {
            if let Some(x) = self.trial_mut(id) {
                x.finished_at = None;
            }
            self.trials_save();
        }
        if verdict_now {
            self.trial_verdict_start(tr, sessions);
        }
    }
}
