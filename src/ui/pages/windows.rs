//! System > Windows health: system file checks and repairs, restore points.
//!
//! Checks change nothing. Repairs and restore points change Windows, so each
//! goes through the shared confirmation dialog first, and repairs are only
//! offered after a check found the problem (`repair::offer`).

use eframe::egui::{RichText, Ui};

use super::super::widgets::{self, card, card_title, header_row, primary_button, secondary_button, Tone};
use super::super::{After, GenericConfirm, WardenApp};
use crate::probe::winhealth::{RestoreEventKind, WinHealth};
use crate::repair::{self, FilesResult, Job, Saved, StoreHealth};

/// After a check or repair: read everything again so Diagnostics and this
/// page show the new result.
fn reread(app: &mut WardenApp) {
    let ctx = app.ctx.clone();
    app.intel.request(&ctx);
}

fn now_unix() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Run a job on the action worker. Repairs get their approval here, which is
/// only reached from the confirmation dialog's button.
fn job_action(job: Job) -> impl FnOnce() -> (bool, String) + Send + 'static {
    move || {
        // Elevated in this process, or through the administrator helper, which
        // only repairs what its own check found (A2).
        match crate::elevated::run_repair(job, now_unix()) {
            Ok(repair::Finished::Store(s)) => (s == StoreHealth::Healthy, format!("{}: {}", job.title(), s.label())),
            Ok(repair::Finished::Files(r, _)) => {
                (matches!(r, FilesResult::Clean | FilesResult::Repaired), format!("{}: {}", job.title(), r.label()))
            }
            Err(e) => (false, format!("{}: {e}", job.title())),
        }
    }
}

impl WardenApp {
    fn winhealth(&self) -> Option<&WinHealth> {
        self.intel.data.as_deref().and_then(|d| d.platform.winhealth.as_ref())
    }

    pub(in crate::ui) fn page_windows(&mut self, ui: &mut Ui) {
        self.system_files_card(ui);
        self.restore_points_card(ui);
    }

    fn start_check(&mut self, job: Job) {
        self.spawn_action(
            &format!("{} (typically {})", job.title(), job.typical()),
            After { then: Some(reread), ..Default::default() },
            job_action(job),
        );
    }

    fn confirm_repair(&mut self, job: Job) {
        self.confirm_generic(GenericConfirm {
            title: job.title().into(),
            lines: vec![
                job.explain().into(),
                format!("Typically takes {}. Leave the PC on; Warden can't stop it halfway.", job.typical()),
                "A restart may be needed afterwards. The result is recorded in History.".into(),
            ],
            note: Some(
                "Consider creating a restore point first (below). Repairs use Windows' own tools and only replace \
                 files Windows itself reports as damaged."
                    .into(),
            ),
            confirm_label: job.title().into(),
            danger: false,
            busy_label: job.title().into(),
            after: After { then: Some(reread), ..Default::default() },
            action: Box::new(job_action(job)),
        });
    }

    fn system_files_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.busy.is_some();
        let saved = self.winhealth().map(|h| h.checks.clone()).unwrap_or_else(Saved::load);
        let offered = repair::offer(&saved);
        let mut run: Option<Job> = None;
        let mut repair_job: Option<Job> = None;
        card(ui, &t, |ui| {
            card_title(ui, &t, "System files");
            widgets::muted(
                ui,
                &t,
                "Windows keeps good copies of its own files and can check and repair them. The checks change \
                 nothing. A repair is offered only when a check finds damage, and runs only after you confirm it.",
            );
            widgets::muted(ui, &t, crate::elevated::ASKS_ONCE);
            let hint = "Another action is running";

            widgets::group(ui, &t, |ui| {
                // Component store.
                header_row(
                    ui,
                    |ui| {
                        ui.label(RichText::new("Component store").color(t.text));
                        match &saved.store {
                            Some(r) => {
                                let (label, tone) = match (r.state, &r.error) {
                                    (Some(StoreHealth::Healthy), _) => ("No damage found", Tone::Success),
                                    (Some(s), _) => (s.label(), Tone::Danger),
                                    (None, _) => ("Check failed", Tone::Warning),
                                };
                                widgets::status_badge(ui, &t, label, tone);
                                widgets::note(ui, &t, crate::history::format_local_unix(r.at));
                            }
                            None => {
                                widgets::tag(ui, &t, "Not checked");
                            }
                        }
                    },
                    |ui| {
                        for job in [Job::ScanStore, Job::CheckStore] {
                            let r = ui
                                .add_enabled(!busy, secondary_button(&t, job.title()))
                                .on_hover_text(format!("{} Typically {}.", job.explain(), job.typical()))
                                .on_disabled_hover_text(hint);
                            if r.clicked() {
                                run = Some(job);
                            }
                        }
                    },
                );
                if let Some(e) = saved.store.as_ref().and_then(|r| r.error.as_ref()) {
                    widgets::note(ui, &t, e);
                }

                // System files.
                widgets::group_rule(ui, &t);
                header_row(
                    ui,
                    |ui| {
                        ui.label(RichText::new("Protected Windows files").color(t.text));
                        match &saved.files {
                            Some(r) => {
                                let res = r.result.unwrap_or(FilesResult::Failed);
                                let tone = match res {
                                    FilesResult::Clean | FilesResult::Repaired => Tone::Success,
                                    FilesResult::Violations | FilesResult::NotRepaired => Tone::Danger,
                                    _ => Tone::Warning,
                                };
                                widgets::status_badge(ui, &t, res.label(), tone);
                                widgets::note(ui, &t, crate::history::format_local_unix(r.at));
                            }
                            None => {
                                widgets::tag(ui, &t, "Not checked");
                            }
                        }
                    },
                    |ui| {
                        let job = Job::VerifyFiles;
                        let r = ui
                            .add_enabled(!busy, secondary_button(&t, job.title()))
                            .on_hover_text(format!("{} Typically {}.", job.explain(), job.typical()))
                            .on_disabled_hover_text(hint);
                        if r.clicked() {
                            run = Some(job);
                        }
                    },
                );
                if let Some(r) = &saved.files {
                    if matches!(r.result, Some(FilesResult::Unknown | FilesResult::Failed)) && !r.message.is_empty() {
                        widgets::note(ui, &t, format!("Windows: {}", r.message));
                    }
                }

                // Repair, only when a check found something.
                if let Some(job) = offered {
                    widgets::group_rule(ui, &t);
                    ui.label(RichText::new(job.explain()).color(t.text));
                    let r = ui
                        .add_enabled(!busy, primary_button(&t, &format!("{}…", job.title())))
                        .on_disabled_hover_text(hint);
                    if r.clicked() {
                        repair_job = Some(job);
                    }
                } else if let Some(a) = repair::advice(&saved) {
                    widgets::group_rule(ui, &t);
                    widgets::muted(ui, &t, a);
                }
            });
        });
        if let Some(job) = run {
            self.start_check(job);
        }
        if let Some(job) = repair_job {
            self.confirm_repair(job);
        }
    }

    fn restore_points_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.busy.is_some();
        let mut create = false;
        let mut open_settings = false;
        let h = self.winhealth().cloned();
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Restore points"),
                |ui| {
                    if ui
                        .add(secondary_button(&t, "System Protection settings"))
                        .on_hover_text("Opens Windows' own System Protection window. Warden changes nothing there.")
                        .clicked()
                    {
                        open_settings = true;
                    }
                    let r = ui
                        .add_enabled(!busy, secondary_button(&t, "Create a restore point…"))
                        .on_disabled_hover_text("Another action is running");
                    if r.clicked() {
                        create = true;
                    }
                },
            );
            widgets::muted(
                ui,
                &t,
                "A restore point lets Windows undo driver, update and setting changes from its recovery options. \
                 Your files aren't affected.",
            );
            let Some(h) = h else {
                widgets::loading_line(ui, &t, "Reading restore points…");
                return;
            };
            match h.system_protection.as_ref().ok().and_then(|p| p.enabled()) {
                Some(true) => {}
                Some(false) => {
                    widgets::status_badge(ui, &t, "System Protection is off", Tone::Warning);
                    widgets::note(
                        ui,
                        &t,
                        "No restore points can be created until it's turned on in Windows' System Protection settings.",
                    );
                }
                None => {
                    widgets::note(ui, &t, "Warden couldn't tell whether System Protection is on.");
                }
            }
            match &h.restore_points {
                Ok(points) => {
                    ui.label(widgets::overline_text(&t, &format!("{} restore points exist", points.len())));
                    if !points.is_empty() {
                        widgets::prop_group(ui, &t, |ui| {
                            for (n, p) in points.iter().rev().take(8).enumerate() {
                                if n > 0 {
                                    widgets::group_rule(ui, &t);
                                }
                                widgets::prop_row(ui, &t, &p.date(), 140.0, |ui| {
                                    ui.label(RichText::new(&p.description).color(t.text));
                                });
                            }
                        });
                    }
                }
                Err(_) => {
                    ui.label(widgets::overline_text(&t, "Recently created (from the event log)"));
                    match &h.restore_events {
                        Ok(ev) => {
                            let created: Vec<_> =
                                crate::probe::winhealth::created_points(ev).into_iter().take(8).collect();
                            if !created.is_empty() {
                                widgets::prop_group(ui, &t, |ui| {
                                    for (n, e) in created.iter().enumerate() {
                                        if n > 0 {
                                            widgets::group_rule(ui, &t);
                                        }
                                        let who = if e.by_warden() { " (Warden)" } else { "" };
                                        widgets::prop_row(ui, &t, &e.date(), 140.0, |ui| {
                                            ui.label(RichText::new(format!("{}{who}", e.description)).color(t.text));
                                        });
                                    }
                                });
                            }
                            if created.is_empty() {
                                widgets::muted(ui, &t, "None in the last 180 days.");
                            }
                            if let Some(s) = ev.iter().find(|e| e.kind == RestoreEventKind::Skipped && e.by_warden()) {
                                widgets::note(
                                    ui,
                                    &t,
                                    format!(
                                        "Warden's request on {} was skipped by Windows: it creates at most one restore \
                                         point a day.",
                                        s.date()
                                    ),
                                );
                            }
                            widgets::note(
                                ui,
                                &t,
                                "The log records creation only; Windows deletes old points when it needs the space. \
                                 Run Warden as administrator to see the points that still exist.",
                            );
                        }
                        Err(e) => {
                            widgets::note(ui, &t, e);
                        }
                    }
                }
            }
        });
        if open_settings {
            // Started, not waited for: it's Windows' own window.
            if let Err(e) = std::process::Command::new(crate::util::tool_path("SystemPropertiesProtection.exe")).spawn()
            {
                self.toast(false, format!("Couldn't open System Protection: {e}"));
            }
        }
        if create {
            self.confirm_generic(GenericConfirm {
                title: "Create a restore point".into(),
                lines: vec![
                    "Windows saves a restore point named \"Warden: Manual restore point\".".into(),
                    "Windows creates at most one a day; if one exists from the last 24 hours it skips this.".into(),
                ],
                note: Some(
                    "Uses some disk space. Windows deletes old restore points itself when it needs room.".into(),
                ),
                confirm_label: "Create".into(),
                danger: false,
                busy_label: "Creating a restore point".into(),
                after: After { then: Some(reread), ..Default::default() },
                action: Box::new(|| match crate::elevated::create_restore_point("Manual restore point") {
                    Ok(m) => (true, m),
                    Err(e) => (false, e),
                }),
            });
        }
    }
}
