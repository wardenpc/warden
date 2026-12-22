//! Competitive Readiness section on the Overview page.
//!
//! Configuration checks only: not an FPS prediction. The I/O-backed inputs
//! (startup count, notification setting, memory snapshot) are read on a worker
//! thread when Overview is entered; everything else (tweak statuses, ping, DNS
//! benchmark, the Display Diagnostics report) comes from live UI state every
//! frame and is fed to the pure `readiness::evaluate`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, pos2, vec2, Align, Align2, Color32, Layout, RichText, Sense, Stroke, Ui};

use super::super::theme::{semibold, tokens, Theme};
use super::super::widgets::{self, card, card_title, header_row, secondary_button, small_button, status_badge, Tone};
use super::super::{After, GenericConfirm, WardenApp};
use super::diagnostics::ago;
use super::Page;
use crate::display::DisplayReport;
use crate::monitor::ResourceMonitor;
use crate::net_dns::DnsResult;
use crate::net_ping::PingStats;
use crate::readiness::{
    self, Action, Check, ChecklistSummary, DisplayInput, ExpectationResult, Outcome, ReadinessInput, Report,
    SessionFacts, Verdict,
};
use crate::tweaks::{self, Status};
use crate::util::{count, lock};

/// Results of the blocking reads (each `None` when that read failed).
#[derive(Clone, Debug, Default, PartialEq)]
struct IoSnapshot {
    startup_enabled: Option<usize>,
    notifications: Option<bool>,
    /// (total, available) bytes.
    memory: Option<(u64, u64)>,
    /// Active power plan and core-parking minimum (dual-CCD X3D power check).
    plan: Option<Result<crate::probe::gaming::PlanReading, String>>,
}

/// Everything the readiness card owns (lives on `WardenApp::ready`).
#[derive(Default)]
pub(in crate::ui) struct ReadinessState {
    /// Filled by the worker thread; taken by the UI.
    slot: Arc<Mutex<Option<IoSnapshot>>>,
    io: Option<IoSnapshot>,
    loading: bool,
    /// Set once a read was started (lazy first load).
    requested: bool,
    expanded: HashSet<&'static str>,
    show_optimized: bool,
    /// Session checklist: facts read on request (read-only), filled by a worker.
    facts_slot: Arc<Mutex<Option<SessionFacts>>>,
    facts: Option<SessionFacts>,
    facts_at: Option<Instant>,
    facts_loading: bool,
    /// Asked for while a read was running: that one may predate a change, so
    /// it is dropped and the facts are read once more.
    facts_again: bool,
    /// "Run checklist" was pressed at least once (results are shown).
    checklist_run: bool,
    /// A display re-read is pending: (address of the report shown before it, started).
    display_wait: Option<(usize, Instant)>,
    /// The last display re-read did not finish in time; older display data is shown.
    display_stale: bool,
    show_editor: bool,
    /// Checks seen still measuring since the page was entered or re-checked.
    /// They keep their row and place when they finish (shown with their
    /// result), so the rows below never jump up under the pointer.
    held: HashSet<&'static str>,
}

/// Give up waiting for a display re-read after this long (its error shows on Display).
const DISPLAY_WAIT: Duration = Duration::from_secs(10);

/// Deferred UI intent (applied after the card closure releases its borrows).
enum UiAct {
    Toggle(&'static str),
    ApplyTweak(&'static str),
    Open(&'static str),
    Ack(&'static str),
    Unack(&'static str),
    Recheck,
    ToggleOptimized,
    RunChecklist,
    ToggleEditor,
}

impl WardenApp {
    /// Pick up finished background reads; lazily start the first one.
    pub(in crate::ui) fn readiness_poll(&mut self) {
        let polled = lock(&self.ready.slot).take();
        if let Some(io) = polled {
            self.ready.io = Some(io);
            self.ready.loading = false;
        }
        if !self.ready.requested {
            self.readiness_enter();
        }
        self.readiness_poll_checklist();
    }

    /// The readiness report from what is loaded now (pure; call `readiness_poll` first).
    pub(in crate::ui) fn readiness_report(&self) -> (ReadinessInput, Report) {
        let view = self.bench_view();
        let bench = (view.finished && view.error.is_none()).then_some(view.results.as_slice());
        // Loaded once a status read finished (or failed: then reads are Unavailable).
        let tweaks_loaded = !self.statuses.is_empty() || !self.loading_tweaks;
        let display = self.display_report().map(DisplayInput::from_report);
        let mut input = build_input(
            &self.statuses,
            self.ping.stats(),
            &self.ping.target(),
            &self.current_dns,
            bench,
            self.ready.io.as_ref(),
            &self.settings.acknowledged_checks,
        );
        input.tweaks_loaded = tweaks_loaded;
        input.display = display;
        // Ping runs only while Overview / DNS and latency is visible: stale samples are ignored.
        input.ping_running = self.ping.running();
        input.dns_replaced = crate::net_dns::replaced_note(&self.dns_adapters);
        input.ping_off = self.ping.user_stopped();
        input.dns_progress = view.running.then_some((view.done, view.total));
        input.expectations = self.settings.expectations.clone();
        input.facts = self.ready.facts.clone();
        input.cpu = self.intel.facts().and_then(|f| f.cpu.clone());
        input.vcache_driver = self
            .intel
            .data
            .as_deref()
            .and_then(|d| d.platform.gaming.as_ref())
            .and_then(|g| g.ps.vcache_service.clone().ok());
        let gaming = self.intel.data.as_deref().and_then(|d| d.platform.gaming.as_ref());
        input.game_bar_missing = gaming.is_some_and(|g| matches!(g.ps.game_bar, Ok(None)));
        input.on_battery =
            self.intel.facts().is_some_and(|f| f.is_laptop() == Some(true)) && crate::hw::on_ac_now() == Some(false);
        // Wait for the hardware read only while it is running and nothing was read yet.
        input.cpu_loading = self.intel.loading && self.intel.facts().is_none();
        let report = readiness::evaluate(&input);
        (input, report)
    }

    /// Rendered on Overview.
    pub(in crate::ui) fn readiness_section(&mut self, ui: &mut Ui) {
        self.readiness_poll();
        let t = self.theme;
        let (input, report) = self.readiness_report();
        hold_running(&mut self.ready.held, &report.checks);
        let (main, optimized) = order_checks(&report.checks, &self.ready.held);

        // Session checklist (only expectations the user set).
        let results =
            readiness::check_expectations(&input.expectations, self.display_report(), self.ready.facts.as_ref());
        let checklist = ChecklistView {
            run: self.ready.checklist_run,
            busy: self.ready.facts_loading || self.ready.display_wait.is_some(),
            checked_ago: self.ready.facts_at.map(|at| at.elapsed()),
            display_stale: self.ready.display_stale,
            editor_open: self.ready.show_editor,
            results: &results,
        };

        let busy = self.busy.is_some();
        let loading = self.ready.loading;
        let show_optimized = self.ready.show_optimized;
        let expanded = &self.ready.expanded;
        let ctx = RowCtx { t: &t, busy, acknowledged: &input.acknowledged };

        let mut act: Option<UiAct> = None;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Competitive readiness"),
                |ui| {
                    let r = ui
                        .add_enabled(!loading, secondary_button(&t, "Re-check"))
                        .on_hover_text("Re-read displays, startup apps, memory and notification settings")
                        .on_disabled_hover_text("Reading…");
                    if r.clicked() {
                        act = Some(UiAct::Recheck);
                    }
                    if loading {
                        widgets::spinner(ui, &t);
                    }
                },
            );

            score_block(ui, &t, &report);

            ui.add_space(2.0);
            if !main.is_empty() {
                widgets::group(ui, &t, |ui| {
                    for (i, c) in main.iter().enumerate() {
                        if let Some(a) = check_row(ui, &ctx, c, expanded.contains(c.id), i == 0) {
                            act = Some(a);
                        }
                    }
                });
            }

            if !optimized.is_empty() {
                widgets::divider(ui, &t);
                let label = format!(
                    "{} {} optimised",
                    if show_optimized { "Hide" } else { "Show" },
                    count(optimized.len(), "check", "checks")
                );
                if ui.add(small_button(&t, &label, t.success)).clicked() {
                    act = Some(UiAct::ToggleOptimized);
                }
                if show_optimized {
                    widgets::group(ui, &t, |ui| {
                        for (i, c) in optimized.iter().enumerate() {
                            if let Some(a) = check_row(ui, &ctx, c, expanded.contains(c.id), i == 0) {
                                act = Some(a);
                            }
                        }
                    });
                }
            }

            if let Some(a) = checklist_block(ui, &t, &checklist) {
                act = Some(a);
            }
        });

        if self.ready.show_editor {
            self.expectations_editor(ui);
        }

        match act {
            None => {}
            Some(UiAct::Toggle(id)) => {
                if !self.ready.expanded.remove(id) {
                    self.ready.expanded.insert(id);
                }
            }
            Some(UiAct::ToggleOptimized) => self.ready.show_optimized = !self.ready.show_optimized,
            Some(UiAct::Recheck) => {
                self.refresh_tweaks();
                self.readiness_enter();
                // Re-check re-reads the display state too.
                self.readiness_reread_display();
            }
            Some(UiAct::RunChecklist) => self.run_checklist(),
            Some(UiAct::ToggleEditor) => self.ready.show_editor = !self.ready.show_editor,
            Some(UiAct::ApplyTweak(id)) => self.confirm_apply_tweak(id),
            Some(UiAct::Open(p)) => self.open_dest(p),
            Some(UiAct::Ack(id)) => {
                if !self.settings.acknowledged_checks.iter().any(|c| c == id) {
                    self.settings.acknowledged_checks.push(id.to_string());
                    self.settings_dirty = Some(Instant::now());
                }
            }
            Some(UiAct::Unack(id)) => {
                let before = self.settings.acknowledged_checks.len();
                self.settings.acknowledged_checks.retain(|c| c != id);
                if self.settings.acknowledged_checks.len() != before {
                    self.settings_dirty = Some(Instant::now());
                }
            }
        }
    }

    /// Open the page behind a readiness or findings link. Performance settings
    /// open the catalogue on their category.
    pub(in crate::ui) fn open_dest(&mut self, id: &str) {
        if id == "performance" {
            self.open_tweaks(crate::tweaks::Category::Performance);
        } else if let Some(page) = page_for(id) {
            self.go_to(page);
        }
    }

    /// A setting was applied or reverted: what the checklist read is old.
    pub(in crate::ui) fn readiness_tweaks_changed(&mut self) {
        if self.ready.checklist_run || self.ready.facts.is_some() {
            self.readiness_request_facts();
        }
    }

    /// Navigated to Overview (refresh the inputs that need I/O).
    pub(in crate::ui) fn readiness_enter(&mut self) {
        self.ready.requested = true;
        // The refresh-rate check judges the displays as they are now: a monitor
        // may have been changed or unplugged since the last read.
        self.display_enter();
        self.readiness_tweaks_changed();
        if crate::ui::READS_OFF {
            return;
        }
        // Entering the page or Re-check may re-sort the rows; until then a
        // finished check stays where it was.
        self.ready.held.clear();
        if self.ready.loading {
            return;
        }
        self.ready.loading = true;
        let slot = self.ready.slot.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            // Each read is isolated: one failing never hides the others.
            // A location that exists but cannot be read gives None (Unavailable),
            // never a falsely "optimized" low count.
            let startup_enabled = std::panic::catch_unwind(|| {
                crate::startup::list_checked().ok().map(|l| l.iter().filter(|e| e.enabled).count())
            })
            .ok()
            .flatten();
            let notifications = std::panic::catch_unwind(readiness::read_notifications).ok().flatten();
            let memory = std::panic::catch_unwind(ResourceMonitor::memory_now).ok().flatten();
            // Same read as the Diagnostics V-Cache audit (read-only power API).
            let plan = std::panic::catch_unwind(crate::probe::gaming::read_plan)
                .unwrap_or_else(|_| Err("Internal error while reading the power plan".into()));
            *lock(&slot) = Some(IoSnapshot { startup_enabled, notifications, memory, plan: Some(plan) });
            ctx.request_repaint();
        });
    }

    /// "Run checklist": re-read the display, tweak states and the checklist
    /// facts (all read-only), then compare them with the user's expectations.
    fn run_checklist(&mut self) {
        self.ready.checklist_run = true;
        self.refresh_tweaks();
        self.readiness_reread_display();
        self.readiness_request_facts();
    }

    /// Start a fresh display read and remember which report was shown before,
    /// so the checklist can tell when the new one has arrived.
    fn readiness_reread_display(&mut self) {
        let before = self.display_report().map(report_addr).unwrap_or(0);
        self.display_enter();
        self.ready.display_wait = Some((before, Instant::now()));
        self.ready.display_stale = false;
    }

    /// Read Game Mode, background recording and power plans in the background (read-only:
    /// the same reads as the configuration audit). Asked for while one is running:
    /// one more follows it.
    pub(super) fn readiness_request_facts(&mut self) {
        if self.ready.facts_loading {
            self.ready.facts_again = true;
            return;
        }
        self.ready.facts_loading = true;
        if crate::ui::READS_OFF {
            return;
        }
        let slot = self.ready.facts_slot.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let facts =
                std::panic::catch_unwind(|| SessionFacts::from_raw(&crate::audit::read())).unwrap_or_else(|_| {
                    SessionFacts {
                        game_mode: crate::audit::ConfigState::UnableToVerify,
                        background_recording: crate::audit::ConfigState::UnableToVerify,
                        power_plans: Err("Internal error while reading the power plans".into()),
                    }
                });
            *lock(&slot) = Some(facts);
            ctx.request_repaint();
        });
    }

    /// Pick up finished checklist reads.
    fn readiness_poll_checklist(&mut self) {
        let read = lock(&self.ready.facts_slot).take();
        if let Some(f) = read {
            self.ready.facts_loading = false;
            if std::mem::take(&mut self.ready.facts_again) {
                self.readiness_request_facts();
            } else {
                self.ready.facts = Some(f);
                self.ready.facts_at = Some(Instant::now());
            }
        }
        if let Some((before, since)) = self.ready.display_wait {
            let now = self.display_report().map(report_addr).unwrap_or(0);
            if now != 0 && now != before {
                self.ready.display_wait = None;
            } else if since.elapsed() >= DISPLAY_WAIT {
                self.ready.display_wait = None;
                self.ready.display_stale = true;
            } else {
                self.ctx.request_repaint_after(Duration::from_millis(250));
            }
        }
    }

    /// Facts from the last checklist read (power plans for the editor).
    pub(in crate::ui) fn readiness_facts(&self) -> Option<&SessionFacts> {
        self.ready.facts.as_ref()
    }

    pub(super) fn readiness_facts_loading(&self) -> bool {
        self.ready.facts_loading
    }

    pub(super) fn readiness_close_editor(&mut self) {
        self.ready.show_editor = false;
    }

    /// Confirmation for a readiness "Apply" action.
    pub(in crate::ui) fn confirm_apply_tweak(&mut self, id: &'static str) {
        let Some(tw) = self.tweaks.iter().find(|tw| tw.id == id).cloned() else {
            self.toast(false, "Unknown tweak");
            return;
        };
        let name = tw.name;
        let reboot = tw.needs_reboot;
        let mut lines = vec![format!("Apply: {name}")];
        if !tw.description.trim().is_empty() {
            lines.push(tw.description.to_string());
        }
        lines.push("The original value is backed up. Revert it from its page or from History.".into());
        if reboot {
            lines.push("Takes full effect after a restart.".into());
        }
        self.confirm_generic(GenericConfirm {
            title: format!("Apply {name}"),
            lines,
            note: tweaks::drops_connection(id).then(|| tweaks::LINK_DROP_NOTE.to_string()),
            confirm_label: "Apply".into(),
            danger: false,
            busy_label: format!("Applying {name}"),
            after: After { tweaks: true, then: Some(WardenApp::history_reload_if_loaded), ..Default::default() },
            action: Box::new(move || match crate::elevated::apply_tweak(id) {
                // Success only once Windows reports the setting as applied.
                Ok(()) if tweaks::status(id) == tweaks::Status::Applied => {
                    let suffix = if reboot { " (restart to take full effect)" } else { "" };
                    (true, format!("Applied and verified: {name}{suffix}"))
                }
                Ok(()) => (false, format!("{name}: Windows does not report the setting as applied afterwards")),
                Err(e) => (false, format!("{name}: {e}")),
            }),
        });
    }

    /// Revert after a confirmation, for changes that restart a network
    /// adapter (`tweaks::drops_connection`). Done when Warden's backup is gone.
    pub(in crate::ui) fn confirm_revert_tweak(&mut self, id: &'static str) {
        let Some(tw) = self.tweaks.iter().find(|tw| tw.id == id).cloned() else {
            self.toast(false, "Unknown tweak");
            return;
        };
        let name = tw.name;
        self.confirm_generic(GenericConfirm {
            title: format!("Revert {name}"),
            lines: vec![
                format!("Revert: {name}"),
                "Warden writes back the exact values you had before its change.".into(),
            ],
            note: tweaks::drops_connection(id).then(|| tweaks::LINK_DROP_NOTE.to_string()),
            confirm_label: "Revert".into(),
            danger: false,
            busy_label: format!("Reverting {name}"),
            after: After { tweaks: true, then: Some(WardenApp::history_reload_if_loaded), ..Default::default() },
            action: Box::new(move || match crate::elevated::revert_tweak(id) {
                Ok(()) if !tweaks::has_backup(id) => (true, format!("Reverted: {name}")),
                Ok(()) => (false, format!("{name}: some values are still waiting to be restored")),
                Err(e) => (false, format!("{name}: {e}")),
            }),
        });
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

struct RowCtx<'a> {
    t: &'a Theme,
    busy: bool,
    acknowledged: &'a HashSet<String>,
}

fn score_color(t: &Theme, score: u8) -> Color32 {
    if score >= 80 {
        t.success
    } else if score >= 50 {
        t.warning
    } else {
        t.danger
    }
}

fn score_block(ui: &mut Ui, t: &Theme, report: &Report) {
    let score = report.score;
    let attention = report.checks.iter().filter(|c| c.verdict == Verdict::NeedsAttention).count();
    // A provisional score is drawn muted and always labelled, never as a clean result.
    let color = match score {
        Some(v) if !report.provisional => score_color(t, v),
        _ => t.text_muted,
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        score_ring(ui, t, score, color);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                match score {
                    Some(_) => {
                        ui.label(RichText::new("out of 100").size(tokens::TITLE).color(t.text_muted));
                    }
                    None => {
                        ui.label(RichText::new(report.score_text()).color(t.text_muted));
                    }
                }
                if score.is_some() && report.provisional {
                    // Deliberately an outline, so it never reads as a "Needs attention" verdict.
                    widgets::outline_badge(ui, "Not final yet", t.warning).on_hover_text(
                        "A required check is still running, not checked yet or could not be verified. \
                             It earns no points until it finishes and passes, so the score can't be 100 yet.",
                    );
                }
            });
            if attention > 0 {
                let text = format!("{} attention", count(attention, "check needs", "checks need"));
                ui.label(RichText::new(text).color(t.warning));
            }
            let mut note = report.coverage_text();
            if report.provisional {
                note.push_str(&format!(" ({}, they count once checked)", report.unverified_text()));
            }
            note.push_str(". This scores configuration, not expected FPS.");
            widgets::note(ui, t, note);
        });
    });
}

/// The score as a ring: a full track, an arc for the score from the top,
/// clockwise, and the number in the middle ("n/a" without a score).
fn score_ring(ui: &mut Ui, t: &Theme, score: Option<u8>, color: Color32) {
    const SIZE: f32 = 64.0;
    const WIDTH: f32 = 5.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(SIZE, SIZE), Sense::hover());
    let name = match score {
        Some(v) => format!("Score {v} out of 100"),
        None => "No score yet".to_owned(),
    };
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, &name));
    let p = ui.painter();
    let c = rect.center();
    let r = SIZE / 2.0 - WIDTH / 2.0 - 1.0;
    p.circle_stroke(c, r, Stroke::new(WIDTH, t.border));
    if let Some(v) = score {
        let frac = v.min(100) as f32 / 100.0;
        if frac >= 1.0 {
            p.circle_stroke(c, r, Stroke::new(WIDTH, color));
        } else if frac > 0.0 {
            // Fine steps for a smooth curve, and round ends (a dot at each end)
            // instead of the square cut a stroked path leaves.
            let steps = ((frac * 180.0).ceil() as usize).max(2);
            let points: Vec<_> = (0..=steps)
                .map(|i| {
                    let a = -std::f32::consts::FRAC_PI_2 + std::f32::consts::TAU * frac * i as f32 / steps as f32;
                    pos2(c.x + r * a.cos(), c.y + r * a.sin())
                })
                .collect();
            let (first, last) = (points[0], points[points.len() - 1]);
            p.add(egui::Shape::line(points, Stroke::new(WIDTH, color)));
            p.circle_filled(first, WIDTH / 2.0, color);
            p.circle_filled(last, WIDTH / 2.0, color);
        }
    }
    let text = score.map_or_else(|| "n/a".to_owned(), |v| v.to_string());
    let size = if score.is_some() { 22.0 } else { 16.0 };
    p.text(c, Align2::CENTER_CENTER, text, semibold(size), if score.is_some() { color } else { t.text_muted });
}

/// Status label of a check. Running shows its progress ("Testing 3/20").
fn verdict_label(check: &Check) -> String {
    match check.verdict {
        Verdict::Optimized => "Optimized".into(),
        Verdict::NeedsAttention => "Needs attention".into(),
        Verdict::Informational => "Informational".into(),
        Verdict::NotApplicable => "Unsupported".into(),
        Verdict::Running => match check.progress {
            Some((n, m)) => format!("Testing {}/{m}", n.min(m)),
            None => "Testing".into(),
        },
        Verdict::NotChecked => "Not checked".into(),
        Verdict::Unavailable => "Unable to verify".into(),
    }
}

/// Badges in a column of rows share one width so the titles line up.
pub(super) const ROW_BADGE_W: f32 = 118.0;

fn verdict_pill(ui: &mut Ui, t: &Theme, check: &Check) {
    let tone = match check.verdict {
        Verdict::Optimized => Tone::Success,
        Verdict::NeedsAttention => Tone::Warning,
        Verdict::Informational | Verdict::Running => Tone::Info,
        Verdict::NotApplicable | Verdict::NotChecked | Verdict::Unavailable => Tone::Muted,
    };
    widgets::status_badge_w(ui, t, &verdict_label(check), tone, ROW_BADGE_W).on_hover_text(match check.verdict {
        Verdict::Optimized => "Finished and passed: counts towards the score",
        Verdict::NeedsAttention => "Finished and did not pass: counts against the score",
        Verdict::Informational => "For information only: never changes the score",
        Verdict::NotApplicable => "Not available on this system: left out of the score",
        Verdict::Running => "Still measuring: earns no points until it finishes",
        Verdict::NotChecked => "Not measured yet: earns no points until it is",
        Verdict::Unavailable => "Warden could not read it, so it cannot count as passed",
    });
}

fn check_row(ui: &mut Ui, c: &RowCtx<'_>, check: &Check, expanded: bool, first: bool) -> Option<UiAct> {
    let t = c.t;
    let mut act = None;
    let acknowledged = c.acknowledged.contains(check.id);
    if !first {
        widgets::group_rule(ui, t);
    }
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        verdict_pill(ui, t, check);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let toggle = if expanded { "Hide" } else { "Details" };
            if ui.add(widgets::quiet_button(t, toggle)).clicked() {
                act = Some(UiAct::Toggle(check.id));
            }
            match &check.action {
                Some(Action::ApplyTweak(id)) => {
                    let r = ui
                        .add_enabled(!c.busy, small_button(t, "Apply", t.accent))
                        .on_disabled_hover_text("Another action is running");
                    if r.clicked() {
                        act = Some(UiAct::ApplyTweak(id));
                    }
                }
                Some(Action::OpenPage(p)) => {
                    if let Some(page) = page_for(p) {
                        if ui.add(small_button(t, &format!("Open {}", page.nav_label()), t.text)).clicked() {
                            act = Some(UiAct::Open(p));
                        }
                    }
                }
                None => {}
            }
            if check.acknowledgeable
                && acknowledged
                && ui.add(widgets::quiet_button(t, "Undo")).on_hover_text("Count this check again").clicked()
            {
                act = Some(UiAct::Unack(check.id));
            }
            // The name last, in the width the buttons leave (truncated, never
            // drawn under them).
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(
                    egui::Label::new(RichText::new(check.name).font(semibold(tokens::BODY)).color(t.text)).truncate(),
                );
            });
        });
    });
    widgets::note(ui, t, &check.detail);

    if expanded {
        ui.indent(("readiness_detail", check.id), |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            widgets::note(ui, t, check.explanation);
            if let Some(rec) = &check.recommendation {
                widgets::labelled_line(ui, t, "Recommendation", rec);
            }
            if check.acknowledgeable
                && !acknowledged
                && ui
                    .add(small_button(t, "I use this intentionally", t.text))
                    .on_hover_text("Stop counting this check against the score (can be undone)")
                    .clicked()
            {
                act = Some(UiAct::Ack(check.id));
            }
        });
    }
    act
}

/// What the checklist block needs (borrowed from live state for one frame).
struct ChecklistView<'a> {
    run: bool,
    busy: bool,
    checked_ago: Option<Duration>,
    display_stale: bool,
    editor_open: bool,
    results: &'a [ExpectationResult],
}

fn outcome_badge(ui: &mut Ui, t: &Theme, o: Outcome) {
    let (label, tone) = outcome_label(o);
    status_badge(ui, t, label, tone);
}

/// Pure: badge for one expectation result.
fn outcome_label(o: Outcome) -> (&'static str, Tone) {
    match o {
        Outcome::Met => ("As expected", Tone::Success),
        Outcome::Mismatch => ("Different", Tone::Warning),
        Outcome::UnableToVerify => ("Unable to verify", Tone::Muted),
        Outcome::NotChecked => ("Not checked", Tone::Muted),
    }
}

fn checklist_block(ui: &mut Ui, t: &Theme, v: &ChecklistView<'_>) -> Option<UiAct> {
    let mut act = None;
    // A sub-section of readiness: a little more air than between check rows.
    ui.add_space(6.0);
    widgets::divider(ui, t);
    header_row(
        ui,
        |ui| card_title(ui, t, "Session checklist"),
        |ui| {
            let r = ui
                .add_enabled(!v.busy, secondary_button(t, "Run checklist"))
                .on_hover_text("Read your displays, power plan, Game Mode and background recording and compare them with your expectations. Nothing is changed.")
                .on_disabled_hover_text("Checking…");
            if r.clicked() {
                act = Some(UiAct::RunChecklist);
            }
            let label = if v.editor_open { "Close expectations" } else { "Edit expectations" };
            if ui.add(small_button(t, label, t.text)).clicked() {
                act = Some(UiAct::ToggleEditor);
            }
            if v.busy {
                widgets::spinner(ui, t);
            }
        },
    );

    if v.results.is_empty() {
        widgets::note(
            ui,
            t,
            "Optional. Say how your PC should be set before you play (resolution and refresh rate per monitor, power \
             plan, Game Mode, background recording) and Warden checks it for you. Anything you leave unset is never counted.",
        );
        return act;
    }
    if !v.run {
        widgets::note(
            ui,
            t,
            format!(
                "{} set. Press Run checklist before a session to compare them with your current setup.",
                count(v.results.len(), "expectation", "expectations")
            ),
        );
        return act;
    }
    if v.busy {
        widgets::loading_line(ui, t, "Checking your setup…");
        return act;
    }

    let summary = ChecklistSummary::of(v.results);
    let mut line = summary.text();
    if let Some(d) = v.checked_ago {
        line.push_str(&format!(" · checked {}", ago(d)));
    }
    widgets::note(ui, t, line);
    if v.display_stale {
        widgets::note(ui, t, "The display re-read didn't finish. Display results are from the previous read.");
    }
    for r in v.results {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            outcome_badge(ui, t, r.outcome);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if r.outcome != Outcome::Met {
                    if let Some(page) = page_for(r.page) {
                        if ui.add(small_button(t, &format!("Open {}", page.nav_label()), t.text)).clicked() {
                            act = Some(UiAct::Open(r.page));
                        }
                    }
                }
                // The message last, in the width the button leaves.
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                    ui.add(egui::Label::new(RichText::new(r.message()).color(t.text)).truncate());
                });
            });
        });
    }
    widgets::note(ui, t, "Only what you set is checked. Nothing is changed from here.");
    act
}

/// Address of a display report: changes when a new read has arrived.
fn report_addr(r: &DisplayReport) -> usize {
    std::ptr::from_ref(r) as usize
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// Page id used by `readiness::Action::OpenPage` and `findings::Fix::Open`.
pub(in crate::ui) fn page_for(id: &str) -> Option<Page> {
    match id {
        "performance" => Some(Page::Tweaks),
        "network" => Some(Page::Latency),
        "investigate" => Some(Page::Investigate),
        "system" => Some(Page::Startup),
        "drivers" => Some(Page::Drivers),
        "games" => Some(Page::Games),
        "display" => Some(Page::Display),
        "hardware" => Some(Page::Hardware),
        "windows" => Some(Page::Windows),
        "bios" => Some(Page::BiosGuide),
        "gaming_setup" => Some(Page::GamingSetup),
        _ => None,
    }
}

/// (non-optimized checks: needs attention, unavailable, not checked, informational,
/// not applicable; optimized checks).
///
/// A `held` check (one that was still measuring) is ranked as running and
/// stays in the main list whatever its verdict now, so finishing never moves it.
fn order_checks<'a>(checks: &'a [Check], held: &HashSet<&'static str>) -> (Vec<&'a Check>, Vec<&'a Check>) {
    let rank = |c: &Check| match c.verdict {
        _ if held.contains(c.id) => 2,
        Verdict::NeedsAttention => 0,
        Verdict::Unavailable => 1,
        Verdict::Running | Verdict::NotChecked => 2,
        Verdict::Informational => 3,
        Verdict::NotApplicable => 4,
        Verdict::Optimized => 5,
    };
    let in_main = |c: &&Check| c.verdict != Verdict::Optimized || held.contains(c.id);
    let mut main: Vec<&Check> = checks.iter().filter(in_main).collect();
    main.sort_by_key(|c| rank(c)); // stable: keeps catalogue order within a group
    let optimized = checks.iter().filter(|c| !in_main(c)).collect();
    (main, optimized)
}

/// Remember every check that is measuring now (see [`order_checks`]).
fn hold_running(held: &mut HashSet<&'static str>, checks: &[Check]) {
    held.extend(checks.iter().filter(|c| c.verdict == Verdict::Running).map(|c| c.id));
}

/// From finished benchmark results: (best name, best score, current score).
/// `None` when nothing was reachable.
fn dns_bench_summary(results: &[DnsResult], current_dns: &[String]) -> Option<(String, f64, Option<f64>)> {
    let current_lc: Vec<String> = current_dns.iter().map(|s| s.to_ascii_lowercase()).collect();
    let in_use = |r: &DnsResult| crate::net_dns::in_use(r, &current_lc);
    // A server that was in use when the test ran, but isn't now, isn't one
    // Warden can switch to.
    let best = results
        .iter()
        .filter(|r| r.score.is_finite() && (crate::net_dns::is_preset(&r.name) || in_use(r)))
        .min_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal))?;
    let current = results.iter().find(|r| in_use(r)).map(|r| r.score);
    Some((best.name.clone(), best.score, current))
}

/// Pure: assemble the evaluator input from cached reads + live UI state.
fn build_input(
    statuses: &HashMap<&'static str, Status>,
    ping: PingStats,
    ping_target: &str,
    current_dns: &[String],
    bench_results: Option<&[DnsResult]>,
    io: Option<&IoSnapshot>,
    acknowledged: &[String],
) -> ReadinessInput {
    ReadinessInput {
        // Callers with a loading flag override this; a non-empty map means a read finished.
        tweaks_loaded: !statuses.is_empty(),
        tweak_status: statuses.iter().map(|(k, v)| (k.to_string(), *v)).collect(),
        ping: (ping.count > 0).then_some(ping),
        ping_target: ping_target.to_string(),
        current_dns: current_dns.to_vec(),
        dns_bench: bench_results.and_then(|r| dns_bench_summary(r, current_dns)),
        dns_replaced: None,
        dns_progress: None,
        system_loaded: io.is_some(),
        enabled_startup_count: io.and_then(|i| i.startup_enabled),
        memory: io.and_then(|i| i.memory),
        acknowledged: acknowledged.iter().cloned().collect(),
        notifications_enabled: io.and_then(|i| i.notifications),
        display: None,
        // Callers set these from live state (ping lifecycle, saved expectations, last checklist).
        ping_running: false,
        ping_off: false,
        expectations: Default::default(),
        facts: None,
        cpu: None,
        vcache_driver: None,
        game_bar_missing: false,
        on_battery: false,
        cpu_loading: false,
        plan: io.and_then(|i| i.plan.clone()),
    }
}

/// A read is running (the page header disables Refresh meanwhile).
impl ReadinessState {
    pub(super) fn reading(&self) -> bool {
        self.loading
    }

    /// UI tests: a finished checklist read, and whether one is wanted now.
    #[cfg(test)]
    pub(in crate::ui) fn finish_facts(&mut self, f: SessionFacts) {
        assert!(self.facts_loading, "no read was asked for");
        *lock(&self.facts_slot) = Some(f);
    }

    #[cfg(test)]
    pub(in crate::ui) fn wants_facts(&self) -> bool {
        self.facts_loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn res(name: &str, primary: &str, score: f64, is_current: bool) -> DnsResult {
        DnsResult {
            name: name.into(),
            primary: primary.into(),
            v4: vec![primary.into()],
            v6: vec![],
            cached_ms: None,
            uncached_ms: None,
            jitter_ms: 0.0,
            loss_pct: 0.0,
            score,
            is_current,
        }
    }

    #[test]
    fn bench_summary_picks_best_and_current() {
        let r = vec![
            res("Current", "192.168.1.1", 40.0, true),
            res("Cloudflare", "1.1.1.1", 20.0, false),
            res("Dead", "9.9.9.9", f64::INFINITY, false),
        ];
        assert_eq!(dns_bench_summary(&r, &[]), Some(("Cloudflare".into(), 20.0, Some(40.0))));
        // Current matched by IP when no row is flagged.
        let r2 = vec![res("Cloudflare", "1.1.1.1", 20.0, false), res("Google", "8.8.8.8", 30.0, false)];
        assert_eq!(dns_bench_summary(&r2, &["8.8.8.8".into()]), Some(("Cloudflare".into(), 20.0, Some(30.0))));
        assert_eq!(dns_bench_summary(&r2, &["10.0.0.1".into()]).unwrap().2, None);
        // Switched after the benchmark: the server in use now counts, not the one in use then.
        assert_eq!(dns_bench_summary(&r, &["1.1.1.1".into()]), Some(("Cloudflare".into(), 20.0, Some(20.0))));
        // The router was fastest, but Cloudflare is in use now: Warden can't switch to a router.
        let r3 = vec![res("Current: 192.168.1.1", "192.168.1.1", 5.0, true), res("Google", "8.8.8.8", 20.0, false)];
        assert_eq!(dns_bench_summary(&r3, &["1.1.1.1".into()]), Some(("Google".into(), 20.0, None)));
        assert_eq!(dns_bench_summary(&[res("Dead", "x", f64::INFINITY, true)], &[]), None);
        assert_eq!(dns_bench_summary(&[], &[]), None);
    }

    #[test]
    fn build_input_maps_state() {
        let mut st = HashMap::new();
        st.insert("game_mode", Status::Applied);
        let io =
            IoSnapshot { startup_enabled: Some(7), notifications: Some(false), memory: Some((100, 50)), plan: None };
        let ping = PingStats { count: 30, avg: 10.0, ..Default::default() };
        let i = build_input(&st, ping, "1.1.1.1", &["1.1.1.1".into()], None, Some(&io), &["game_dvr".into()]);
        assert_eq!(i.tweak_status.get("game_mode"), Some(&Status::Applied));
        assert_eq!(i.ping.map(|p| p.count), Some(30));
        assert_eq!(i.enabled_startup_count, Some(7));
        assert_eq!(i.memory, Some((100, 50)));
        assert_eq!(i.notifications_enabled, Some(false));
        assert!(i.acknowledged.contains("game_dvr"));
        assert!(i.dns_bench.is_none());

        assert!(i.tweaks_loaded && i.system_loaded);

        // No samples / no I/O yet => not checked, no score.
        let i = build_input(&HashMap::new(), PingStats::default(), "", &[], None, None, &[]);
        assert!(i.ping.is_none() && i.enabled_startup_count.is_none() && i.memory.is_none());
        assert!(!i.tweaks_loaded && !i.system_loaded && i.display.is_none());
        let r = readiness::evaluate(&i);
        assert_eq!(r.score, None);
        assert!(r.provisional);
        let mem = r.checks.iter().find(|c| c.id == "memory").unwrap();
        assert_eq!(mem.verdict, Verdict::NotChecked);
    }

    #[test]
    fn ordering_puts_attention_first_and_splits_optimized() {
        let mut st = HashMap::new();
        st.insert("game_mode", Status::NotApplied);
        st.insert("game_dvr_off", Status::Applied);
        st.insert("power_plan", Status::Applied);
        let io =
            IoSnapshot { startup_enabled: Some(3), notifications: Some(true), memory: Some((100, 50)), plan: None };
        let i = build_input(&st, PingStats::default(), "1.1.1.1", &[], None, Some(&io), &[]);
        let report = readiness::evaluate(&i);
        let (main, opt) = order_checks(&report.checks, &HashSet::new());
        assert_eq!(main[0].id, "game_mode");
        assert_eq!(main[0].verdict, Verdict::NeedsAttention);
        assert!(opt.iter().all(|c| c.verdict == Verdict::Optimized));
        assert!(main.iter().all(|c| c.verdict != Verdict::Optimized));
        assert_eq!(main.len() + opt.len(), report.checks.len());
        // Not-checked items (ping, display) come after attention items, before informational.
        let pos = |v: Verdict| main.iter().position(|c| c.verdict == v);
        let nc = pos(Verdict::NotChecked).expect("ping / display are not checked");
        let info = pos(Verdict::Informational).expect("notifications / dns are informational");
        assert!(nc < info);
        assert!(main.iter().skip(nc).all(|c| c.verdict != Verdict::NeedsAttention));
    }

    #[test]
    fn finished_check_keeps_its_row_and_place() {
        let mk = |id: &'static str, verdict: Verdict| Check {
            id,
            name: id,
            verdict,
            detail: String::new(),
            recommendation: None,
            explanation: "",
            action: None,
            acknowledgeable: false,
            progress: None,
        };
        let ids = |v: &[&Check]| v.iter().map(|c| c.id).collect::<Vec<_>>();
        let before = [mk("a", Verdict::NeedsAttention), mk("net", Verdict::Running), mk("b", Verdict::Informational)];
        let mut held = HashSet::new();
        hold_running(&mut held, &before);
        let (main, _) = order_checks(&before, &held);
        let order = ids(&main);
        // Finishing as optimised or as needing attention keeps the same rows in the same order.
        for v in [Verdict::Optimized, Verdict::NeedsAttention, Verdict::Informational] {
            let after = [mk("a", Verdict::NeedsAttention), mk("net", v), mk("b", Verdict::Informational)];
            hold_running(&mut held, &after);
            let (main, opt) = order_checks(&after, &held);
            assert_eq!(ids(&main), order);
            assert!(opt.is_empty());
            assert_eq!(main[1].verdict, v, "the row shows its result");
        }
        // Without the hold (page re-entered), an optimised result moves to the optimised group.
        let after = [mk("a", Verdict::NeedsAttention), mk("net", Verdict::Optimized), mk("b", Verdict::Informational)];
        let (main, opt) = order_checks(&after, &HashSet::new());
        assert_eq!(ids(&main), ["a", "b"]);
        assert_eq!(ids(&opt), ["net"]);
    }

    #[test]
    fn stale_ping_is_not_shown_when_monitor_stopped() {
        // Samples remain in the monitor after it stops; the card must not show them.
        let ping = PingStats { count: 60, avg: 12.0, jitter: 1.0, ..Default::default() };
        let mut i = build_input(&HashMap::new(), ping, "1.1.1.1", &[], None, None, &[]);
        assert!(!i.ping_running, "callers must opt in with the live running flag");
        let r = readiness::evaluate(&i);
        let c = r.checks.iter().find(|c| c.id == "network_stability").unwrap();
        assert_eq!(c.detail, "Network stability: not measured right now");
        assert_eq!(c.verdict, Verdict::NotChecked);
        i.ping_running = true;
        let r = readiness::evaluate(&i);
        let c = r.checks.iter().find(|c| c.id == "network_stability").unwrap();
        assert!(c.detail.contains("12 ms"), "{}", c.detail);
    }

    #[test]
    fn checklist_badges_and_age() {
        assert_eq!(outcome_label(Outcome::Met).1, Tone::Success);
        assert_eq!(outcome_label(Outcome::Mismatch).1, Tone::Warning);
        // Unknown never looks like a problem.
        assert_eq!(outcome_label(Outcome::UnableToVerify), ("Unable to verify", Tone::Muted));
        assert_eq!(outcome_label(Outcome::NotChecked).1, Tone::Muted);
        assert_eq!(ago(Duration::from_secs(5)), "just now");
        assert_eq!(ago(Duration::from_secs(150)), "2 min ago");
        assert_eq!(ago(Duration::from_secs(7300)), "2 h ago");
        // Every page a checklist result links to resolves.
        for p in ["display", "performance"] {
            assert!(page_for(p).is_some(), "{p}");
        }
    }

    #[test]
    fn page_mapping() {
        assert_eq!(page_for("performance"), Some(Page::Tweaks));
        assert_eq!(page_for("network"), Some(Page::Latency));
        assert_eq!(page_for("system"), Some(Page::Startup));
        assert_eq!(page_for("drivers"), Some(Page::Drivers));
        assert_eq!(page_for("games"), Some(Page::Games));
        assert_eq!(page_for("display"), Some(Page::Display));
        assert_eq!(page_for("nope"), None);
        // Every OpenPage the evaluator can emit resolves to a page.
        let i = build_input(&HashMap::new(), PingStats::default(), "", &[], None, None, &[]);
        for c in readiness::evaluate(&i).checks {
            if let Some(Action::OpenPage(p)) = c.action {
                assert!(page_for(p).is_some(), "{p}");
            }
        }
    }
}
