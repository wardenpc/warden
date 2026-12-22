//! "Compare runs" card on the Benchmarks page.
//!
//! Pick 2+ sessions, choose a baseline, optionally group repeats into
//! "Before" / "After", and see the differences per measurement kind with the
//! warnings from `bench::compare`. Export as Markdown or CSV.
//!
//! Loading sessions, computing metrics and reading History happen on worker
//! threads that report through `Arc<Mutex<..>>` slots (the same pattern as the
//! Benchmarks page); the frame only reads short snapshots.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, Color32, RichText, Ui};

use super::super::table::{self, Col};
use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, column_header, header_row, primary_button, secondary_button};
use super::super::WardenApp;
use super::bench::spawn;
use super::display::{list_block, list_header};
use super::export::{self, ExportSlot};
use crate::bench::compare::{
    self, Comparison, DiffOutcome, GroupSpec, HistoryItem, RunInput, Variation, Verdict, CHANGES_CAVEAT,
    CHANGES_HEADING, CHANGES_HISTORY_LIMITS, METRICS,
};
use crate::bench::model::SessionMeta;
use crate::bench::report::{self, ReportContext};
use crate::bench::store;
use crate::ident::Uuid;
use crate::util::lock;

#[derive(Default)]
struct ListSlot {
    loading: bool,
    list: Option<Result<Vec<SessionMeta>, String>>,
}

#[derive(Default)]
struct ResultSlot {
    gen: u64,
    /// A result for the current selection is being computed.
    loading: bool,
    /// A worker is alive (also after the selection changed); no second one
    /// starts until it has finished.
    running: bool,
    /// Cancel flag of the live worker, checked between sessions.
    cancel: Option<Arc<AtomicBool>>,
    data: Option<Result<Arc<Comparison>, String>>,
}

/// Page-owned state, stored on WardenApp (`app.comparep`).
#[derive(Default)]
pub(in crate::ui) struct CompareState {
    open: bool,
    list: Arc<Mutex<ListSlot>>,
    /// Chosen sessions.
    picked: Vec<Uuid>,
    /// Baseline when not grouped.
    baseline: Option<Uuid>,
    grouped: bool,
    /// Grouped mode: members of "After"; every other picked session is "Before".
    after: Vec<Uuid>,
    result: Arc<Mutex<ResultSlot>>,
    export: Arc<Mutex<ExportSlot>>,
}

/// The request built from the current selection: session ids (oldest first),
/// groups over their indices, and the baseline group.
pub(super) struct Request {
    pub(super) ids: Vec<Uuid>,
    /// Display label of each session, unique over the full list.
    pub(super) labels: Vec<String>,
    pub(super) groups: Vec<GroupSpec>,
    pub(super) baseline: usize,
}

/// Labels for the whole session list: the picker, the results and the
/// exports all use these.
pub(super) fn list_labels(sessions: &[SessionMeta]) -> Vec<String> {
    compare::unique_labels(&sessions.iter().map(|m| m.title.as_str()).collect::<Vec<_>>())
}

/// Drop chosen sessions that are no longer in the list. True if anything changed.
fn prune(st: &mut CompareState, sessions: &[SessionMeta]) -> bool {
    let exists = |id: &Uuid| sessions.iter().any(|m| m.id == *id);
    let before = (st.picked.len(), st.after.len(), st.baseline);
    st.picked.retain(exists);
    st.after.retain(exists);
    if !st.baseline.map(|b| exists(&b)).unwrap_or(true) {
        st.baseline = None;
    }
    before != (st.picked.len(), st.after.len(), st.baseline)
}

/// Why the selection can't be compared yet (None: it can). Only sessions in
/// the current list count, so Compare is never enabled when nothing would happen.
fn selection_problem(st: &CompareState, sessions: &[SessionMeta]) -> Option<&'static str> {
    let picked = sessions.iter().filter(|m| st.picked.contains(&m.id)).count();
    if picked < 2 {
        return Some("Tick two or more sessions to compare.");
    }
    if st.grouped {
        let after = sessions.iter().filter(|m| st.picked.contains(&m.id) && st.after.contains(&m.id)).count();
        if after == 0 {
            return Some("Put at least one session in \"After\".");
        }
        if after == picked {
            return Some("Leave at least one session in \"Before\".");
        }
    } else if !st.baseline.map(|b| st.picked.contains(&b) && sessions.iter().any(|m| m.id == b)).unwrap_or(false) {
        return Some("Choose which session is the baseline.");
    }
    None
}

fn build_request(st: &CompareState, sessions: &[SessionMeta]) -> Option<Request> {
    if selection_problem(st, sessions).is_some() {
        return None;
    }
    let all_labels = list_labels(sessions);
    let mut chosen: Vec<(&SessionMeta, &String)> =
        sessions.iter().zip(&all_labels).filter(|(m, _)| st.picked.contains(&m.id)).collect();
    chosen.sort_by_key(|(m, _)| (m.captured_at.unwrap_or(m.imported_at), m.imported_at));
    let ids: Vec<Uuid> = chosen.iter().map(|(m, _)| m.id).collect();
    let labels: Vec<String> = chosen.iter().map(|(_, l)| (*l).clone()).collect();
    if st.grouped {
        let (after, before): (Vec<usize>, Vec<usize>) = (0..ids.len()).partition(|&i| st.after.contains(&ids[i]));
        Some(Request {
            ids,
            labels,
            groups: vec![
                GroupSpec { label: "Before".into(), runs: before },
                GroupSpec { label: "After".into(), runs: after },
            ],
            baseline: 0,
        })
    } else {
        let baseline = ids.iter().position(|id| Some(*id) == st.baseline)?;
        let groups =
            labels.iter().enumerate().map(|(i, label)| GroupSpec { label: label.clone(), runs: vec![i] }).collect();
        Some(Request { ids, labels, groups, baseline })
    }
}

const CANCELLED: &str = "The comparison was stopped because the selection changed.";

/// Worker: load each session, compute its metrics (frames are dropped right
/// after), read History, compare. `cancel` is checked before each session and
/// before History is read.
pub(super) fn run_comparison(base: &std::path::Path, req: &Request, cancel: &AtomicBool) -> Result<Comparison, String> {
    let mut runs = Vec::with_capacity(req.ids.len());
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    // Possible shader warm-up runs, judged against the whole library (a failed read tags none).
    let library = store::load_library(base).map(|l| l.sessions).unwrap_or_default();
    let tags = crate::bench::warmup::tags(&library);
    for (id, label) in req.ids.iter().zip(&req.labels) {
        if cancel.load(Ordering::Relaxed) {
            return Err(CANCELLED.into());
        }
        let (session, extras) = store::load_session(base, id)?;
        let mut run = RunInput::from_session(&session);
        run.label = label.clone();
        run.warmup = tags.iter().find(|(i, _)| i == id).map(|(_, w)| w.clone());
        run.no_frame_types = extras.frame_types.is_empty();
        runs.push(run);
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(CANCELLED.into());
    }
    compare::compare(&runs, &req.groups, req.baseline, &recorded_changes())
}

/// Worker: every change Warden knows of (its own, drivers, Windows updates).
pub(super) fn recorded_changes() -> Vec<HistoryItem> {
    let mut history: Vec<HistoryItem> =
        crate::history::list().iter().filter(|e| !e.is_note()).map(HistoryItem::from_entry).collect();
    history.extend(
        crate::driver_history::recorded_changes(&crate::driver_history::load()).iter().map(HistoryItem::from_driver),
    );
    // Windows and Store updates (last year; a failed read just lists none).
    if let Ok(u) = crate::probe::winhealth::installed_updates(365) {
        history.extend(u.iter().filter_map(HistoryItem::from_update));
    }
    history
}

/// Result colour. Always paired with the result words; a difference within
/// the run-to-run variation is muted, not shown as better or worse.
fn verdict_color(t: &Theme, d: &DiffOutcome) -> Color32 {
    match d {
        DiffOutcome::Value { variation: Variation::Within, .. } => t.text_muted,
        DiffOutcome::Value { verdict: Verdict::Better, .. } => t.success,
        DiffOutcome::Value { verdict: Verdict::Worse, .. } => t.danger,
        _ => t.text_muted,
    }
}

impl WardenApp {
    fn compare_reload_list(&mut self) {
        {
            let mut s = lock(&self.comparep.list);
            if s.loading {
                return;
            }
            s.loading = true;
        }
        let slot = Arc::clone(&self.comparep.list);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-compare-list", move || {
            let base = store::bench_dir(&crate::util::data_dir());
            let r = std::panic::catch_unwind(|| store::load_library(&base).map(|l| l.sessions))
                .unwrap_or_else(|_| Err("Reading the benchmark list failed unexpectedly.".into()));
            {
                let mut s = lock(&slot);
                s.list = Some(r);
                s.loading = false;
            }
            ctx.request_repaint();
        });
        if !ok {
            let mut s = lock(&self.comparep.list);
            s.loading = false;
            s.list = Some(Err("Could not start reading the benchmark list.".into()));
        }
    }

    /// The selection changed: any shown result no longer matches it.
    fn compare_invalidate(&mut self) {
        let mut r = lock(&self.comparep.result);
        r.gen += 1;
        r.loading = false;
        r.data = None;
        if let Some(c) = &r.cancel {
            c.store(true, Ordering::Relaxed);
        }
    }

    fn compare_start(&mut self, req: Request) {
        let cancel = Arc::new(AtomicBool::new(false));
        let gen = {
            let mut r = lock(&self.comparep.result);
            if r.running {
                return;
            }
            r.gen += 1;
            r.loading = true;
            r.running = true;
            r.cancel = Some(Arc::clone(&cancel));
            r.data = None;
            r.gen
        };
        let slot = Arc::clone(&self.comparep.result);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-compare", move || {
            let base = store::bench_dir(&crate::util::data_dir());
            let r = std::panic::catch_unwind(|| run_comparison(&base, &req, &cancel))
                .unwrap_or_else(|_| Err("The comparison failed unexpectedly.".into()));
            {
                let mut s = lock(&slot);
                s.running = false;
                s.cancel = None;
                if s.gen == gen {
                    s.data = Some(r.map(Arc::new));
                    s.loading = false;
                }
            }
            ctx.request_repaint();
        });
        if !ok {
            let mut r = lock(&self.comparep.result);
            r.loading = false;
            r.running = false;
            r.cancel = None;
            r.data = Some(Err("Could not start the comparison.".into()));
        }
    }

    /// Save dialog and write on a worker thread (the dialog blocks). Only the
    /// file the user chose is written.
    fn compare_export(&mut self, c: &Comparison, csv: bool) {
        let rc = ReportContext { generated_at: crate::util::now(), utc_offset_secs: crate::civil::local_offset() };
        let stamp = report::format_time(rc.generated_at, rc.utc_offset_secs);
        let stamp = stamp.split(" (").next().unwrap_or("").replace(':', "");
        let name = format!("Warden comparison {stamp}");
        let bytes: Vec<u8> = if csv {
            // BOM so spreadsheet apps read the UTF-8 text (≥, ·, –) correctly.
            let mut b = vec![0xEF, 0xBB, 0xBF];
            b.extend_from_slice(report::csv(c, &rc).as_bytes());
            b
        } else {
            report::markdown(c, &rc).into_bytes()
        };
        let pick = move || {
            if csv {
                let filter = [("CSV files (*.csv)", "*.csv")];
                crate::util::pick_save_file("Export comparison (CSV)", &name, &filter, "csv")
            } else {
                crate::util::pick_save_file("Export comparison report", &name, &[("Markdown (*.md)", "*.md")], "md")
            }
        };
        let slot = &self.comparep.export;
        if export::start(slot, &self.ctx, "warden-compare-export", "export", bytes, pick).is_err() {
            lock(slot).done = Some(Err("Could not open the save dialog.".into()));
        }
    }

    /// Drawn on the Benchmarks page below the session list (W0-FOUNDATION hook).
    pub(in crate::ui) fn bench_compare_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let done = lock(&self.comparep.export).done.take();
        match done {
            Some(Ok(path)) => self.toast(true, format!("Comparison saved to {}", path.display())),
            Some(Err(e)) => self.toast(false, e),
            None => {}
        }

        let open = self.comparep.open;
        let (list_loading, list) = {
            let s = lock(&self.comparep.list);
            (s.loading, s.list.clone())
        };
        let (cmp_loading, cmp_running, result) = {
            let r = lock(&self.comparep.result);
            (r.loading, r.running, r.data.clone())
        };
        let exporting = lock(&self.comparep.export).running;

        let mut toggle = false;
        let mut refresh = false;
        let mut changed = false;
        let mut start: Option<Request> = None;
        let mut export: Option<bool> = None;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Compare runs"),
                |ui| {
                    if ui.add(secondary_button(&t, if open { "Hide" } else { "Compare sessions…" })).clicked() {
                        toggle = true;
                    }
                    if open {
                        if ui.add_enabled(!list_loading, secondary_button(&t, "Refresh")).clicked() {
                            refresh = true;
                        }
                        if list_loading {
                            widgets::spinner(ui, &t);
                        }
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Compare two or more sessions against a baseline. Metrics are compared only between the same \
                 measurement kind, and every difference comes with the warnings that apply to it.",
            );
            if !open {
                return;
            }
            let sessions = match &list {
                None => {
                    widgets::loading_line(ui, &t, "Reading benchmark sessions…");
                    return;
                }
                Some(Err(e)) => {
                    widgets::error_line(ui, &t, e, "Press Refresh to try again.");
                    return;
                }
                Some(Ok(s)) => s,
            };
            if sessions.len() < 2 {
                widgets::muted(ui, &t, "Import at least two sessions to compare them.");
                return;
            }
            let st = &mut self.comparep;
            // Sessions deleted or gone since the last selection don't count.
            if prune(st, sessions) {
                changed = true;
            }
            if ui
                .checkbox(&mut st.grouped, "Group repeat runs into \"Before\" and \"After\" (Before is the baseline)")
                .changed()
            {
                changed = true;
            }
            let labels = list_labels(sessions);
            let offset = crate::civil::local_offset();
            // The picker scrolls, so it sits in an inset well; the header stays
            // put above the scrolling rows. Source, Imported, then Application
            // give way on narrow windows.
            widgets::panel(ui, &t, |ui| {
                list_block(ui, &t, |ui| {
                    let w = table::responsive(
                        ui.available_width() - SCROLLBAR_ROOM,
                        ui.spacing().item_spacing.x,
                        &PICK_COLS,
                        &[3, 4, 2],
                    );
                    list_header(
                        ui,
                        &t,
                        &w,
                        &[
                            ("", ""),
                            ("Session", ""),
                            ("Application", ""),
                            ("Source", ""),
                            ("Imported", ""),
                            ("Role", ""),
                        ],
                    );
                    egui::ScrollArea::vertical()
                        .max_height(260.0)
                        .auto_shrink([false, true])
                        .id_salt("compare_pick_scroll")
                        .show(ui, |ui| {
                            for (n, (m, label)) in sessions.iter().zip(&labels).enumerate() {
                                if n > 0 {
                                    widgets::divider(ui, &t);
                                }
                                let mut on = st.picked.contains(&m.id);
                                let app = m.application.as_deref().unwrap_or("n/a");
                                let imported = report::format_time(m.imported_at, offset);
                                table::row(ui, &w, 30.0, |c, ui| match c {
                                    0 => {
                                        if ui.checkbox(&mut on, "").changed() {
                                            if on {
                                                st.picked.push(m.id);
                                                if st.baseline.is_none() {
                                                    st.baseline = Some(m.id);
                                                }
                                            } else {
                                                st.picked.retain(|x| *x != m.id);
                                                st.after.retain(|x| *x != m.id);
                                                if st.baseline == Some(m.id) {
                                                    st.baseline = None;
                                                }
                                            }
                                            changed = true;
                                        }
                                    }
                                    1 => {
                                        table::text(ui, RichText::new(label).color(t.text), label);
                                    }
                                    2 => {
                                        table::text(ui, RichText::new(app).color(t.text_muted), app);
                                    }
                                    3 => {
                                        table::text(ui, RichText::new(m.format.label()).color(t.text_muted), "");
                                    }
                                    4 => {
                                        table::text(ui, RichText::new(&imported).color(t.text_muted), "");
                                    }
                                    _ => {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        if !on {
                                            return;
                                        }
                                        if st.grouped {
                                            let is_after = st.after.contains(&m.id);
                                            if ui.add(widgets::chip(&t, "Before", !is_after)).clicked() && is_after {
                                                st.after.retain(|x| *x != m.id);
                                                changed = true;
                                            }
                                            if ui.add(widgets::chip(&t, "After", is_after)).clicked() && !is_after {
                                                st.after.push(m.id);
                                                changed = true;
                                            }
                                        } else {
                                            let is_base = st.baseline == Some(m.id);
                                            let text = if is_base { "Baseline" } else { "Set as baseline" };
                                            if ui.add(widgets::chip(&t, text, is_base)).clicked() && !is_base {
                                                st.baseline = Some(m.id);
                                                changed = true;
                                            }
                                        }
                                    }
                                });
                            }
                        });
                });
            });
            let problem = selection_problem(st, sessions);
            let has_result = matches!(result, Some(Ok(_)));
            ui.horizontal(|ui| {
                let r = ui
                    .add_enabled(problem.is_none() && !cmp_running, primary_button(&t, "Compare"))
                    .on_disabled_hover_text(problem.unwrap_or("A comparison is still running"));
                if r.clicked() {
                    start = build_request(st, sessions);
                }
                let r = ui
                    .add_enabled(has_result && !exporting, secondary_button(&t, "Export Markdown…"))
                    .on_disabled_hover_text("Compare first");
                if r.clicked() {
                    export = Some(false);
                }
                let r = ui
                    .add_enabled(has_result && !exporting, secondary_button(&t, "Export CSV…"))
                    .on_disabled_hover_text("Compare first");
                if r.clicked() {
                    export = Some(true);
                }
            });
            if let Some(p) = problem {
                widgets::note(ui, &t, p);
            }
            match &result {
                None if cmp_loading => {
                    widgets::loading_line(ui, &t, "Loading the sessions and comparing…");
                }
                None if cmp_running => {
                    widgets::loading_line(ui, &t, "Stopping the previous comparison…");
                }
                None => {}
                Some(Err(e)) => widgets::error_line(ui, &t, e, "Press Refresh, then Compare again."),
                Some(Ok(c)) => comparison_view(ui, &t, c, None),
            }
        });

        if toggle {
            self.comparep.open = !open;
            if self.comparep.open {
                self.compare_reload_list();
            }
        }
        if refresh {
            self.compare_reload_list();
        }
        if changed {
            self.compare_invalidate();
        }
        if let Some(req) = start {
            self.compare_start(req);
        }
        if let (Some(csv), Some(Ok(c))) = (export, &result) {
            let c = Arc::clone(c);
            self.compare_export(&c, csv);
        }
    }
}

// ---------------------------------------------------------------------------
// Result rendering
// ---------------------------------------------------------------------------

/// Session picker: tick box, Session, Application, Source, Imported, Role.
const PICK_COLS: [Col; 6] = [
    Col::Fixed(24.0),
    table::flex(1.4, 140.0),
    table::flex(1.0, 110.0),
    Col::Fixed(100.0),
    Col::Fixed(120.0),
    Col::Fixed(170.0),
];
/// Room kept free for the picker's vertical scroll bar.
const SCROLLBAR_ROOM: f32 = 12.0;
/// Difference table: Metric, Baseline, other group, Difference, Change, Result.
const DIFF_COLS: [Col; 6] = [
    table::flex(1.4, 130.0),
    table::flex(1.2, 100.0),
    table::flex(1.2, 100.0),
    Col::Fixed(84.0),
    Col::Fixed(64.0),
    table::flex(1.0, 110.0),
];

/// Small semibold heading inside the results.
fn sub_heading(ui: &mut Ui, t: &Theme, text: impl Into<String>) {
    ui.label(RichText::new(text.into()).font(semibold(14.0)).color(t.text));
}

/// `stated`: the change the user says they made ("Test a change"), so the
/// verdict here is the one that screen shows.
pub(super) fn comparison_view(ui: &mut Ui, t: &Theme, c: &Comparison, stated: Option<&str>) {
    let offset = crate::civil::local_offset();
    ui.add_space(4.0);
    sub_heading(ui, t, format!("Baseline: {}", c.groups[c.baseline].label));
    list_block(ui, t, |ui| {
        let w = table::layout(ui, &[table::flex(1.2, 140.0), table::flex(1.0, 100.0), table::flex(1.6, 160.0)]);
        list_header(ui, t, &w, &[("Session", ""), ("Group", ""), ("Time", "")]);
        for (i, r) in c.runs.iter().enumerate() {
            if i > 0 {
                widgets::divider(ui, t);
            }
            table::row(ui, &w, 26.0, |col, ui| match col {
                0 => {
                    table::wrapped(ui, RichText::new(&r.label).color(t.text));
                }
                1 => {
                    table::wrapped(ui, RichText::new(report::group_of(c, i)).color(t.text_muted));
                }
                _ => {
                    table::wrapped(ui, RichText::new(report::run_time_text(r, offset)).color(t.text_muted));
                }
            });
        }
    });
    for w in &c.warnings {
        widgets::bullet(ui, t, &format!("Warning: {}", w.text), t.warning);
    }
    for n in &c.notes {
        widgets::bullet(ui, t, n, t.info);
    }
    if !c.not_comparable.is_empty() {
        sub_heading(ui, t, "Not comparable");
        for n in &c.not_comparable {
            let names =
                |idx: &[usize]| idx.iter().map(|&i| format!("\"{}\"", c.runs[i].label)).collect::<Vec<_>>().join(", ");
            widgets::bullet(
                ui,
                t,
                &format!(
                    "{} ({}): only in {}, missing in {}",
                    n.kind.label(),
                    n.kind.column(),
                    names(&n.present_in),
                    names(&n.missing_in)
                ),
                t.text_muted,
            );
        }
    }

    // One hairline table per group and measurement kind; long values wrap
    // inside their cell and Change gives way on narrow windows.
    let base = &c.groups[c.baseline].label;
    for table_ in c.tables.iter() {
        for g in 0..c.groups.len() {
            if g == c.baseline {
                continue;
            }
            ui.add_space(6.0);
            sub_heading(ui, t, format!("{} vs baseline {} · {}", c.groups[g].label, base, table_.kind.label()));
            let base_title = format!("Baseline: {base}");
            list_block(ui, t, |ui| {
                let w = table::layout_dropping(ui, &DIFF_COLS, &[4]);
                list_header(
                    ui,
                    t,
                    &w,
                    &[
                        ("Metric", ""),
                        (&base_title, ""),
                        (&c.groups[g].label, ""),
                        ("Difference", ""),
                        ("Change", ""),
                        ("Result", ""),
                    ],
                );
                let mut first = true;
                for row in &table_.rows {
                    let d = compare::def(row.metric);
                    let Some((_, out)) = row.diffs.iter().find(|(x, _)| *x == g) else { continue };
                    if !first {
                        widgets::divider(ui, t);
                    }
                    first = false;
                    table::row(ui, &w, 26.0, |col, ui| {
                        let text = match col {
                            0 => RichText::new(format!("{} · {}", d.name, table_.kind.label())).color(t.text_muted),
                            1 => RichText::new(report::fmt_group_value(d.unit, &row.values[c.baseline])).color(t.text),
                            2 => RichText::new(report::fmt_group_value(d.unit, &row.values[g])).color(t.text),
                            3 => RichText::new(report::fmt_abs(d.unit, out)).color(t.text),
                            4 => RichText::new(report::fmt_pct(out)).color(t.text),
                            _ => RichText::new(report::result_text(out))
                                .font(semibold(14.0))
                                .color(verdict_color(t, out)),
                        };
                        table::wrapped(ui, text);
                    });
                }
            });
        }
    }

    // Per-run values: the main view when nothing could be compared. Many
    // columns, so it keeps a grid that scrolls sideways.
    egui::CollapsingHeader::new(RichText::new("Per-run values (side by side)").color(t.text))
        .id_salt("compare_per_run")
        .default_open(!c.has_differences())
        .show(ui, |ui| {
            egui::ScrollArea::horizontal().id_salt("compare_per_run_scroll").show(ui, |ui| {
                egui::Grid::new("compare_per_run_grid")
                    .num_columns(4 + METRICS.len())
                    .striped(true)
                    .spacing([14.0, 4.0])
                    .show(ui, |ui| {
                        column_header(ui, t, "Session");
                        column_header(ui, t, "Kind");
                        column_header(ui, t, "Frames");
                        column_header(ui, t, "Duration");
                        for d in &METRICS {
                            column_header(ui, t, d.name);
                        }
                        ui.end_row();
                        for v in &c.run_values {
                            ui.label(RichText::new(&c.runs[v.run].label).color(t.text));
                            ui.label(RichText::new(v.kind.label()).color(t.text_muted));
                            ui.label(
                                RichText::new(crate::bench::metrics::fmt_count(v.frames as u64)).color(t.text_muted),
                            );
                            ui.label(RichText::new(format!("{:.2} s", v.duration_s)).color(t.text_muted));
                            for (d, x) in METRICS.iter().zip(&v.values) {
                                ui.label(RichText::new(report::fmt_avail(d.unit, x)).color(t.text));
                            }
                            ui.end_row();
                        }
                    });
            });
        });

    // Verdict (Before/After comparisons only).
    if c.groups.len() == 2 {
        for (i, p) in c.changes.iter().enumerate() {
            let v = crate::bench::verdict::judge_stated(c, i, stated);
            ui.add_space(4.0);
            sub_heading(ui, t, format!("Verdict: {}", c.groups[p.group].label));
            let tone = match v.outcome {
                crate::bench::verdict::Outcome::Benefit => widgets::Tone::Success,
                crate::bench::verdict::Outcome::Worse => widgets::Tone::Danger,
                crate::bench::verdict::Outcome::NoDifference => widgets::Tone::Neutral,
                crate::bench::verdict::Outcome::Inconclusive => widgets::Tone::Warning,
            };
            ui.horizontal_wrapped(|ui| {
                widgets::status_badge(ui, t, v.outcome.label(), tone).on_hover_text(v.outcome.explain());
                ui.label(RichText::new(&v.headline).color(t.text));
            });
            if let Some(ch) = &v.change {
                widgets::note(ui, t, format!("Change under test: {ch}"));
            }
            for l in v.reasons.iter().chain(&v.measurements) {
                widgets::bullet(ui, t, l, t.text_muted);
            }
            for l in &v.confounders {
                widgets::bullet(ui, t, l, t.warning);
            }
            for l in &v.caveats {
                widgets::note(ui, t, l);
            }
        }
    }

    // Configuration association.
    ui.add_space(4.0);
    sub_heading(ui, t, CHANGES_HEADING);
    widgets::note(ui, t, CHANGES_CAVEAT);
    widgets::note(ui, t, CHANGES_HISTORY_LIMITS);
    for p in &c.changes {
        ui.label(RichText::new(report::window_text(c, p, offset)).color(t.text));
        for n in p.notes() {
            widgets::note(ui, t, n);
        }
        if p.events.is_empty() {
            widgets::bullet(ui, t, p.empty_text(), t.text_muted);
        }
        for e in &p.events {
            widgets::bullet(ui, t, &report::event_text(e, offset), t.info);
        }
        if !p.setup.is_empty() {
            widgets::muted(ui, t, report::SETUP_INTRO);
            for l in report::setup_lines(c, p) {
                widgets::bullet(ui, t, &l, t.warning);
            }
        } else if p.setup_partial {
            widgets::note(ui, t, report::SETUP_PARTIAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::store::tests::sample_session;

    fn metas(n: usize) -> Vec<SessionMeta> {
        (0..n)
            .map(|i| {
                let mut m = sample_session(&format!("s{i}"), "x", vec![10.0; 4]).meta;
                m.imported_at = 100 + i as u64;
                m
            })
            .collect()
    }

    #[test]
    fn selection_rules_and_requests() {
        let ms = metas(4);
        let mut st = CompareState::default();
        assert!(selection_problem(&st, &ms).is_some());
        st.picked = vec![ms[2].id, ms[0].id];
        assert_eq!(selection_problem(&st, &ms), Some("Choose which session is the baseline."));
        st.baseline = Some(ms[2].id);
        assert_eq!(selection_problem(&st, &ms), None);
        let r = build_request(&st, &ms).unwrap();
        assert_eq!(r.ids, vec![ms[0].id, ms[2].id], "oldest first");
        assert_eq!(r.baseline, 1);
        assert_eq!(r.groups.len(), 2);
        assert_eq!(r.groups[1].label, "s2");
        // Grouped.
        st.grouped = true;
        st.picked = vec![ms[0].id, ms[1].id, ms[2].id, ms[3].id];
        assert_eq!(selection_problem(&st, &ms), Some("Put at least one session in \"After\"."));
        st.after = st.picked.clone();
        assert_eq!(selection_problem(&st, &ms), Some("Leave at least one session in \"Before\"."));
        st.after = vec![ms[3].id, ms[1].id];
        let r = build_request(&st, &ms).unwrap();
        assert_eq!(r.baseline, 0);
        assert_eq!(r.groups[0].label, "Before");
        assert_eq!(r.groups[0].runs, vec![0, 2]);
        assert_eq!(r.groups[1].runs, vec![1, 3]);
        // A deleted session no longer counts.
        let fewer = vec![ms[0].clone(), ms[1].clone()];
        st.after = vec![ms[1].id];
        assert!(build_request(&st, &fewer).is_some());
    }

    #[test]
    fn deleted_baseline_disables_compare_ungrouped() {
        let ms = metas(3);
        let mut st =
            CompareState { picked: vec![ms[0].id, ms[1].id, ms[2].id], baseline: Some(ms[1].id), ..Default::default() };
        assert_eq!(selection_problem(&st, &ms), None);
        // The baseline was deleted on the Benchmarks page; two sessions remain picked.
        let left = vec![ms[0].clone(), ms[2].clone()];
        assert_eq!(selection_problem(&st, &left), Some("Choose which session is the baseline."));
        assert!(build_request(&st, &left).is_none(), "Compare is disabled, never a silent no-op");
        // Pruning against the reloaded list clears it.
        assert!(prune(&mut st, &left));
        assert_eq!(st.picked, vec![ms[0].id, ms[2].id]);
        assert_eq!(st.baseline, None);
        assert!(!prune(&mut st, &left), "nothing left to prune");
        st.baseline = Some(ms[2].id);
        assert!(build_request(&st, &left).is_some());
    }

    #[test]
    fn labels_come_from_the_full_list() {
        let mut ms = metas(3);
        for m in &mut ms {
            m.title = "Run".into();
        }
        let st = CompareState { picked: vec![ms[0].id, ms[2].id], baseline: Some(ms[0].id), ..Default::default() };
        let r = build_request(&st, &ms).unwrap();
        // Same labels as the picker shows for the whole list, not renumbered.
        assert_eq!(list_labels(&ms), vec!["Run (#1)", "Run (#2)", "Run (#3)"]);
        assert_eq!(r.labels, vec!["Run (#1)", "Run (#3)"]);
        assert_eq!(r.groups[1].label, "Run (#3)");
    }

    #[test]
    fn cancelled_worker_stops_before_reading_anything() {
        let ms = metas(2);
        let st = CompareState { picked: vec![ms[0].id, ms[1].id], baseline: Some(ms[0].id), ..Default::default() };
        let req = build_request(&st, &ms).unwrap();
        let cancel = AtomicBool::new(true);
        // The folder does not exist: a cancelled worker never gets as far as reading it.
        let missing = std::env::temp_dir().join(format!("warden-test-compare-{}", Uuid::new_v4().unwrap()));
        assert_eq!(run_comparison(&missing, &req, &cancel).unwrap_err(), CANCELLED);
        assert!(!missing.exists());
    }

    /// "Test a change" shows its verdict above this view: both must agree
    /// when the user named the setting that differs.
    #[test]
    fn the_full_comparison_judges_the_change_the_user_named() {
        use crate::bench::compare::tests::run;
        use crate::bench::model::{MeasurementKind::PresentInterval, SourceFormat};
        let runs: Vec<RunInput> = (0..6u64)
            .map(|i| {
                let fps = if i < 3 { 100.0 } else { 120.0 } + i as f64 / 10.0;
                let mut r = run(
                    "r",
                    "g.exe",
                    SourceFormat::PresentMon2,
                    &[(PresentInterval, 1000.0 / fps, (fps * 20.0) as usize)],
                );
                r.captured_at = Some(10_000 + i * 100);
                r.context = Some(crate::bench::context::RunContext {
                    recorded_at: 10_000 + i * 100,
                    power_plan: Some(if i < 3 { "Balanced" } else { "Ultimate Performance" }.into()),
                    ..Default::default()
                });
                r
            })
            .collect();
        let g = |label: &str, runs: Vec<usize>| GroupSpec { label: label.into(), runs };
        let c = compare::compare(&runs, &[g("Before", vec![0, 1, 2]), g("After", vec![3, 4, 5])], 0, &[]).unwrap();
        fn texts(s: &egui::Shape, out: &mut Vec<String>) {
            match s {
                egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
                _ => {}
            }
        }
        let shown = |stated: Option<&str>| {
            let ctx = egui::Context::default();
            super::super::super::theme::install_fonts(&ctx);
            let t = Theme::build(super::super::super::theme::ThemeId::default(), None);
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1000.0, 6000.0))),
                ..Default::default()
            };
            let mut out = Vec::new();
            for _ in 0..2 {
                out.clear();
                let full = ctx.run(input(), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| comparison_view(ui, &t, &c, stated));
                });
                full.shapes.iter().for_each(|s| texts(&s.shape, &mut out));
            }
            out
        };
        let label = |o: crate::bench::verdict::Outcome| o.label().to_string();
        use crate::bench::verdict::Outcome;
        assert!(shown(Some("Ultimate Performance power plan")).contains(&label(Outcome::Benefit)));
        assert!(shown(None).contains(&label(Outcome::Inconclusive)));
    }

    #[test]
    fn within_variation_is_muted() {
        let t = Theme::build(super::super::super::theme::ThemeId::default(), None);
        let v = |verdict, variation| DiffOutcome::Value { abs: 1.0, pct: Some(1.0), verdict, variation };
        assert_eq!(verdict_color(&t, &v(Verdict::Better, Variation::NotEstimated)), t.success);
        assert_eq!(verdict_color(&t, &v(Verdict::Worse, Variation::Separate)), t.danger);
        assert_eq!(verdict_color(&t, &v(Verdict::Better, Variation::Within)), t.text_muted);
        assert_eq!(verdict_color(&t, &v(Verdict::Worse, Variation::Within)), t.text_muted);
        assert_eq!(verdict_color(&t, &DiffOutcome::Unavailable("x".into())), t.text_muted);
    }

    #[test]
    fn local_offset_is_whole_quarter_hours() {
        let o = crate::civil::local_offset();
        assert_eq!(o % 900, 0);
        assert!(o.abs() <= 14 * 3600);
    }
}
