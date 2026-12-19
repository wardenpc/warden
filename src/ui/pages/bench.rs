//! Benchmarks page (v0.4): import PresentMon / CapFrameX CSV exports, list
//! sessions, and show per-series metrics, a frame-time graph and a histogram.
//!
//! Offline only. Warden reads files the user exported; it never launches,
//! controls or watches PresentMon, CapFrameX or any game.
//!
//! Work happens on worker threads that report through `Arc<Mutex<..>>` slots
//! (no `Msg` variants); the UI takes short snapshots each frame.

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use eframe::egui::{self, Color32, Margin, RichText, Ui};
use egui_plot::{Bar, BarChart, HLine, Line, MarkerShape, Plot, PlotBounds, PlotPoints, Points};

use super::super::table::{self, Col};
use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, header_row, primary_button, secondary_button};
use super::super::{After, GenericConfirm, WardenApp};
use super::display::{kv_sheet, kv_sheet_from, list_block, list_header, Kv};
use crate::bench::metrics::{self, fmt_count, Analysis, GraphIndex, Histogram};
use crate::bench::model::{Avail, Dropped, InvalidCounts, MeasurementKind, SessionMeta, SourceFormat};
use crate::bench::parse::{self, ImportControl, ParseError, ParsedFile};
use crate::bench::store::{self, Extras, Library};
use crate::bench::take_session;
use crate::ident::Uuid;

/// Spike rows listed under the graph (the graph marks all of them).
const SPIKE_LIST_MAX: usize = 200;
/// Spike markers drawn at once (only those in the visible range are drawn).
const SPIKE_MARKERS_MAX: usize = 4000;
/// Histogram bars drawn at most (bins are never merged; past this the chart notes it).
const HIST_BARS_MAX: usize = 2000;
/// Session list: Title, Application, Source, Imported, Average FPS.
const SESSION_COLS: [Col; 5] =
    [table::flex(1.3, 150.0), table::flex(1.2, 130.0), Col::Fixed(110.0), Col::Fixed(118.0), table::flex(1.0, 150.0)];
/// Metric labels name the measurement kind, so they are long: the metrics
/// sheet only splits into two columns on wide windows.
const METRICS_TWO_COLUMN_WIDTH: f32 = 1040.0;

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

#[derive(Default)]
struct LibSlot {
    loading: bool,
    lib: Option<Result<Library, String>>,
}

enum ImportPhase {
    Idle,
    Picking,
    Reading,
    /// Several applications in the file: the user picks one.
    ChooseApp {
        file: Box<ParsedFile>,
    },
    Saving,
    Duplicate {
        existing: Box<SessionMeta>,
    },
    Done {
        id: Uuid,
        title: String,
    },
    Failed(String),
    Cancelled,
}

impl ImportPhase {
    fn running(&self) -> bool {
        matches!(self, ImportPhase::Picking | ImportPhase::Reading | ImportPhase::Saving)
    }
}

/// One series of a loaded session, analysed once on a worker thread.
struct SeriesView {
    kind: Option<MeasurementKind>,
    frames: Vec<f32>,
    analysis: Result<Analysis, String>,
    graph: GraphIndex,
    /// End time (s) of every spike frame, same order as `metrics.spikes.indices`.
    spike_times: Vec<f64>,
    /// Whether the spikes come at a regular spacing (0.8 hitch detector).
    hitch: crate::bench::hitch::HitchPattern,
    max_ms: f64,
    invalid: InvalidCounts,
    unavailable: u64,
}

struct DetailData {
    meta: SessionMeta,
    extras: Extras,
    series: Vec<SeriesView>,
    /// Possible shader warm-up run (0.8), judged against the whole library.
    warmup: Option<crate::bench::warmup::WarmupReason>,
}

#[derive(Default)]
struct DetailSlot {
    gen: u64,
    loading: bool,
    data: Option<Result<Arc<DetailData>, String>>,
}

struct EditBuf {
    id: Uuid,
    title: String,
    game: String,
    notes: String,
}

/// Page-owned state, stored on WardenApp (`app.benchp`).
pub(in crate::ui) struct BenchState {
    base: Option<PathBuf>,
    lib: Arc<Mutex<LibSlot>>,
    lib_requested: bool,
    import: Arc<Mutex<ImportPhase>>,
    ctl: Option<Arc<ImportControl>>,
    /// Application entry highlighted in the picker.
    app_choice: Option<usize>,
    selected: Option<Uuid>,
    detail: Arc<Mutex<DetailSlot>>,
    series_idx: usize,
    edit: Option<EditBuf>,
    edit_result: Arc<Mutex<Option<Result<SessionMeta, String>>>>,
    saving_edit: bool,
    /// Graph: centre the view on this time (s) on the next frame.
    jump_to: Option<f64>,
    reset_view: bool,
    /// 0.9.0 "Automatic recording" preview (hidden; see `autobench`).
    #[cfg(feature = "test-instance")]
    pub(super) auto: super::autobench::AutoState,
}

impl Default for BenchState {
    fn default() -> Self {
        BenchState {
            base: None,
            lib: Arc::new(Mutex::new(LibSlot::default())),
            lib_requested: false,
            import: Arc::new(Mutex::new(ImportPhase::Idle)),
            ctl: None,
            app_choice: None,
            selected: None,
            detail: Arc::new(Mutex::new(DetailSlot::default())),
            series_idx: 0,
            edit: None,
            edit_result: Arc::new(Mutex::new(None)),
            saving_edit: false,
            jump_to: None,
            reset_view: false,
            #[cfg(feature = "test-instance")]
            auto: Default::default(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Workers
// ---------------------------------------------------------------------------

fn spawn(name: &str, f: impl FnOnce() + Send + 'static) -> bool {
    std::thread::Builder::new().name(name.into()).spawn(f).is_ok()
}

/// Check, de-duplicate, build and save application entry `app` of `file`.
fn finish_import(base: &std::path::Path, mut file: ParsedFile, app: usize) -> ImportPhase {
    if let Err(e) = file.check_app(app) {
        return ImportPhase::Failed(e);
    }
    let application = file.apps[app].application.clone();
    match store::find_duplicate(base, &file.sha256, application.as_deref()) {
        Ok(Some(existing)) => return ImportPhase::Duplicate { existing: Box::new(existing) },
        Ok(None) => {}
        Err(e) => return ImportPhase::Failed(e),
    }
    let id = match Uuid::new_v4() {
        Ok(id) => id,
        Err(e) => return ImportPhase::Failed(format!("Could not create a session id: {e}")),
    };
    let (mut session, extras) = match take_session(&mut file, app, id, now_secs()) {
        Ok(s) => s,
        Err(e) => return ImportPhase::Failed(e),
    };
    drop(file);
    // The setup now, for "recorded under a different power plan" in comparisons.
    session.meta.context = Some(crate::bench::context::capture());
    match store::save_session(base, &session, &extras) {
        Ok(()) => ImportPhase::Done { id, title: session.meta.title.clone() },
        Err(e) => ImportPhase::Failed(e),
    }
}

fn build_detail(base: &std::path::Path, id: &Uuid) -> Result<DetailData, String> {
    let (session, extras) = store::load_session(base, id)?;
    let mut series = Vec::with_capacity(session.series.len());
    for s in session.series {
        let analysis = metrics::analyze(&s.frames, s.kind);
        let spike_times = match &analysis {
            Ok(a) => crate::bench::hitch::spike_end_times(&s.frames, &a.metrics.spikes.indices),
            Err(_) => Vec::new(),
        };
        let hitch = crate::bench::hitch::detect(&spike_times);
        let graph = GraphIndex::new(&s.frames);
        let max_ms = s.frames.iter().fold(0.0f32, |m, v| m.max(*v)) as f64;
        series.push(SeriesView {
            kind: s.kind,
            frames: s.frames,
            analysis,
            graph,
            spike_times,
            hitch,
            max_ms,
            invalid: s.invalid,
            unavailable: s.unavailable,
        });
    }
    let warmup = store::load_library(base).ok().and_then(|l| crate::bench::warmup::tag_of(&l.sessions, id));
    Ok(DetailData { meta: session.meta, extras, series, warmup })
}

impl WardenApp {
    /// The loaded session list (None while not loaded or unreadable).
    pub(super) fn bench_sessions(&self) -> Option<Vec<SessionMeta>> {
        lock(&self.benchp.lib).lib.as_ref().and_then(|r| r.as_ref().ok()).map(|l| l.sessions.clone())
    }

    fn bench_base(&mut self) -> PathBuf {
        self.benchp.base.get_or_insert_with(|| store::bench_dir(&crate::util::data_dir())).clone()
    }

    fn bench_reload_list(&mut self) {
        if crate::ui::READS_OFF {
            return;
        }
        {
            let mut s = lock(&self.benchp.lib);
            if s.loading {
                return;
            }
            s.loading = true;
        }
        let base = self.bench_base();
        let slot = Arc::clone(&self.benchp.lib);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-bench-list", move || {
            let r = std::panic::catch_unwind(|| store::load_library(&base))
                .unwrap_or_else(|_| Err("Reading the benchmark list failed unexpectedly.".into()));
            {
                let mut s = lock(&slot);
                s.lib = Some(r);
                s.loading = false;
            }
            ctx.request_repaint();
        });
        if !ok {
            let mut s = lock(&self.benchp.lib);
            s.loading = false;
            s.lib = Some(Err("Could not start reading the benchmark list.".into()));
        }
    }

    /// Test builds only (`WARDEN_DEV_DEMO=bench`): import two of the
    /// repository's synthetic captures into the scratch data folder and open
    /// the longer one, so the session pages can be checked on screen.
    #[cfg(feature = "test-instance")]
    pub(in crate::ui) fn bench_demo_import(&mut self) {
        let base = self.bench_base();
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bench");
        let mut first = None;
        for name in ["SYNTHETIC-capframex.csv", "SYNTHETIC-long-run.csv"] {
            let ctl = ImportControl::default();
            if let Ok(file) = parse::parse_file(&dir.join(name), &ctl) {
                if let ImportPhase::Done { id, .. } = finish_import(&base, file, 0) {
                    first = Some(id);
                }
            }
        }
        self.bench_reload_list();
        if let Some(id) = first {
            self.bench_select(id);
        }
    }

    fn bench_select(&mut self, id: Uuid) {
        if self.benchp.selected == Some(id) && lock(&self.benchp.detail).data.is_some() {
            return;
        }
        self.benchp.selected = Some(id);
        self.benchp.series_idx = 0;
        self.benchp.edit = None;
        self.benchp.jump_to = None;
        self.benchp.reset_view = true;
        let gen = {
            let mut d = lock(&self.benchp.detail);
            d.gen += 1;
            d.loading = true;
            d.data = None;
            d.gen
        };
        let base = self.bench_base();
        let slot = Arc::clone(&self.benchp.detail);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-bench-load", move || {
            let r = std::panic::catch_unwind(|| build_detail(&base, &id))
                .unwrap_or_else(|_| Err("Loading the session failed unexpectedly.".into()));
            {
                let mut d = lock(&slot);
                if d.gen == gen {
                    d.data = Some(r.map(Arc::new));
                    d.loading = false;
                }
            }
            ctx.request_repaint();
        });
        if !ok {
            let mut d = lock(&self.benchp.detail);
            d.loading = false;
            d.data = Some(Err("Could not start loading the session.".into()));
        }
    }

    fn bench_start_import(&mut self) {
        if lock(&self.benchp.import).running() {
            return;
        }
        let ctl = Arc::new(ImportControl::default());
        self.benchp.ctl = Some(Arc::clone(&ctl));
        self.benchp.app_choice = None;
        *lock(&self.benchp.import) = ImportPhase::Picking;
        let base = self.bench_base();
        let slot = Arc::clone(&self.benchp.import);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-bench-import", move || {
            let set = |p: ImportPhase| {
                *lock(&slot) = p;
                ctx.request_repaint();
            };
            let Some(path) = crate::util::pick_open_file("Import a benchmark CSV", &[("CSV files (*.csv)", "*.csv")])
            else {
                set(ImportPhase::Idle);
                return;
            };
            set(ImportPhase::Reading);
            let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| parse::parse_file(&path, &ctl)))
                .unwrap_or_else(|_| Err(ParseError::Failed("The import failed unexpectedly.".into())));
            let next = match parsed {
                Err(ParseError::Cancelled) => ImportPhase::Cancelled,
                Err(ParseError::Failed(e)) => ImportPhase::Failed(e),
                Ok(file) if file.apps.len() > 1 => ImportPhase::ChooseApp { file: Box::new(file) },
                Ok(file) => {
                    set(ImportPhase::Saving);
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finish_import(&base, file, 0)))
                        .unwrap_or_else(|_| ImportPhase::Failed("Saving the session failed unexpectedly.".into()))
                }
            };
            set(next);
        });
        if !ok {
            *lock(&self.benchp.import) = ImportPhase::Failed("Could not start the import.".into());
        }
    }

    fn bench_import_chosen(&mut self, app: usize) {
        let file = {
            let mut p = lock(&self.benchp.import);
            match std::mem::replace(&mut *p, ImportPhase::Saving) {
                ImportPhase::ChooseApp { file } => file,
                other => {
                    *p = other;
                    return;
                }
            }
        };
        let base = self.bench_base();
        let slot = Arc::clone(&self.benchp.import);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-bench-save", move || {
            let next = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| finish_import(&base, *file, app)))
                .unwrap_or_else(|_| ImportPhase::Failed("Saving the session failed unexpectedly.".into()));
            *lock(&slot) = next;
            ctx.request_repaint();
        });
        if !ok {
            *lock(&self.benchp.import) = ImportPhase::Failed("Could not start saving the session.".into());
        }
    }

    fn bench_save_edit(&mut self) {
        let Some(e) = &self.benchp.edit else { return };
        if self.benchp.saving_edit {
            return;
        }
        self.benchp.saving_edit = true;
        let (id, title, game, notes) = (e.id, e.title.clone(), e.game.clone(), e.notes.clone());
        let base = self.bench_base();
        let slot = Arc::clone(&self.benchp.edit_result);
        let ctx = self.ctx.clone();
        let ok = spawn("warden-bench-edit", move || {
            let r = std::panic::catch_unwind(|| store::edit_session(&base, &id, &title, &game, &notes))
                .unwrap_or_else(|_| Err("Saving failed unexpectedly.".into()));
            *lock(&slot) = Some(r);
            ctx.request_repaint();
        });
        if !ok {
            self.benchp.saving_edit = false;
            self.toast(false, "Could not start saving the changes");
        }
    }

    fn bench_confirm_delete(&mut self, meta: &SessionMeta) {
        let base = self.bench_base();
        let id = meta.id;
        let frames: u64 = meta.series.iter().map(|s| s.frames).sum();
        let title = if meta.title.is_empty() { "Untitled session".to_string() } else { meta.title.clone() };
        self.confirm_generic(GenericConfirm {
            title: "Delete benchmark session".into(),
            lines: vec![
                format!(
                    "Deletes \"{title}\" ({} frames in {} series) from Warden",
                    fmt_count(frames),
                    meta.series.len()
                ),
                format!("Removes its frame file {id}.frames from Warden's benchmarks folder"),
                format!("Your original CSV file ({}) is not touched", meta.file_name),
            ],
            note: Some("This can't be undone. You can import the CSV again later.".into()),
            confirm_label: "Delete session".into(),
            danger: true,
            busy_label: "Deleting benchmark session".into(),
            after: After { then: Some(bench_after_delete), ..Default::default() },
            action: Box::new(move || match store::delete_session(&base, &id) {
                Ok(()) => (true, "Benchmark session deleted".to_string()),
                Err(e) => (false, format!("Could not delete the session: {e}")),
            }),
        });
    }

    /// Poll worker results that need follow-up on the UI thread.
    fn bench_poll(&mut self) {
        // Import finished: refresh the list and open the session.
        let done = {
            let p = lock(&self.benchp.import);
            match &*p {
                ImportPhase::Done { id, title } => Some((*id, title.clone())),
                _ => None,
            }
        };
        if let Some((id, title)) = done {
            *lock(&self.benchp.import) = ImportPhase::Idle;
            self.toast(true, format!("Imported \"{title}\""));
            self.bench_reload_list();
            self.bench_select(id);
        }
        // Edit saved.
        let edited = lock(&self.benchp.edit_result).take();
        if let Some(r) = edited {
            self.benchp.saving_edit = false;
            match r {
                Ok(meta) => {
                    self.benchp.edit = None;
                    self.toast(true, "Session details saved");
                    // Update the loaded detail in place (no other copy is alive
                    // between frames); otherwise load it again.
                    let updated = match &mut lock(&self.benchp.detail).data {
                        Some(Ok(d)) if d.meta.id == meta.id => match Arc::get_mut(d) {
                            Some(dd) => {
                                dd.meta = meta.clone();
                                true
                            }
                            None => false,
                        },
                        _ => true,
                    };
                    self.bench_reload_list();
                    if !updated {
                        self.benchp.selected = None;
                        self.bench_select(meta.id);
                    }
                }
                Err(e) => self.toast(false, e),
            }
        }
    }

    // -----------------------------------------------------------------------
    // Page
    // -----------------------------------------------------------------------

    pub(in crate::ui) fn page_benchmarks(&mut self, ui: &mut Ui) {
        if !self.benchp.lib_requested {
            self.benchp.lib_requested = true;
            self.bench_reload_list();
        }
        self.bench_poll();
        self.trial_card(ui);
        #[cfg(feature = "test-instance")]
        self.autobench_card(ui);
        self.bench_import_card(ui);
        self.bench_list_card(ui);
        if let Some(s) = self.bench_sessions() {
            self.scenario_card(ui, &s);
        }
        self.bench_compare_card(ui);
        self.bench_detail(ui);
    }

    /// Navigated to Benchmarks.
    pub(in crate::ui) fn bench_enter(&mut self) {
        self.benchp.lib_requested = true;
        self.bench_reload_list();
    }

    /// Navigated away from Benchmarks. An import keeps running in the
    /// background (it has its own Cancel); nothing else runs.
    pub(in crate::ui) fn bench_leave(&mut self) {}

    /// App is closing: cancel any import worker (it stops within one 64 KiB read).
    pub(in crate::ui) fn bench_shutdown(&mut self) {
        if let Some(c) = &self.benchp.ctl {
            c.cancel();
        }
    }

    fn bench_import_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        enum View {
            Idle,
            Picking,
            Reading,
            Saving,
            Choose(Vec<(String, u64, u64)>),
            Duplicate(Box<SessionMeta>),
            Failed(String),
            Cancelled,
        }
        let view = match &*lock(&self.benchp.import) {
            ImportPhase::Idle | ImportPhase::Done { .. } => View::Idle,
            ImportPhase::Picking => View::Picking,
            ImportPhase::Reading => View::Reading,
            ImportPhase::Saving => View::Saving,
            ImportPhase::ChooseApp { file } => View::Choose(
                file.apps
                    .iter()
                    .map(|a| {
                        let n = a.series.first().map(|s| s.frames.len() as u64).unwrap_or(0);
                        (a.label.clone(), a.rows, n)
                    })
                    .collect(),
            ),
            ImportPhase::Duplicate { existing } => View::Duplicate(existing.clone()),
            ImportPhase::Failed(e) => View::Failed(e.clone()),
            ImportPhase::Cancelled => View::Cancelled,
        };
        let running = matches!(view, View::Picking | View::Reading | View::Saving);
        let mut start = false;
        let mut cancel = false;
        let mut dismiss = false;
        let mut choose: Option<usize> = None;
        let mut open: Option<Uuid> = None;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Import a capture"),
                |ui| {
                    let r = ui
                        .add_enabled(!running && !matches!(view, View::Choose(_)), primary_button(&t, "Import CSV…"))
                        .on_hover_text("Choose a PresentMon or CapFrameX CSV export. The file is only read.")
                        .on_disabled_hover_text("An import is in progress");
                    if r.clicked() {
                        start = true;
                    }
                    if matches!(view, View::Reading) && ui.add(secondary_button(&t, "Cancel")).clicked() {
                        cancel = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Warden reads CSV files you exported yourself. It never launches, controls or watches PresentMon, CapFrameX or your games.",
            );
            match &view {
                View::Idle => {}
                View::Picking => widgets::loading_line(ui, &t, "Waiting for you to choose a file…"),
                View::Reading => {
                    let (done, total) = self
                        .benchp
                        .ctl
                        .as_ref()
                        .map(|c| (c.bytes_read.load(Ordering::Relaxed), c.total_bytes.load(Ordering::Relaxed)))
                        .unwrap_or((0, 0));
                    let frac = if total > 0 { (done as f64 / total as f64).clamp(0.0, 1.0) } else { 0.0 };
                    ui.add(egui::ProgressBar::new(frac as f32).fill(t.accent).corner_radius(3).desired_height(6.0));
                    widgets::note(
                        ui,
                        &t,
                        format!("Reading… {:.1} of {:.1} MB", done as f64 / 1_048_576.0, total as f64 / 1_048_576.0),
                    );
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                }
                View::Saving => widgets::loading_line(ui, &t, "Checking and saving the session…"),
                View::Choose(apps) => {
                    ui.label(
                        RichText::new("This capture contains several applications. Choose the one to import:")
                            .color(t.text),
                    );
                    widgets::note(
                        ui,
                        &t,
                        "Names come from the file. Warden doesn't guess which one is the game. Sorted by row count.",
                    );
                    let mut order: Vec<usize> = (0..apps.len()).collect();
                    order.sort_by(|a, b| apps[*b].1.cmp(&apps[*a].1));
                    list_block(ui, &t, |ui| {
                        let w = table::layout(ui, &[table::flex(1.0, 180.0), Col::Fixed(90.0), Col::Fixed(110.0)]);
                        list_header(ui, &t, &w, &[("Application", ""), ("Rows", ""), ("Valid frames", "")]);
                        for (n, i) in order.into_iter().enumerate() {
                            if n > 0 {
                                widgets::divider(ui, &t);
                            }
                            let (label, rows, frames) = &apps[i];
                            let sel = self.benchp.app_choice == Some(i);
                            table::row(ui, &w, 28.0, |c, ui| match c {
                                0 => {
                                    if ui.selectable_label(sel, RichText::new(label).color(t.text)).clicked() {
                                        self.benchp.app_choice = Some(i);
                                    }
                                }
                                1 => {
                                    ui.label(RichText::new(fmt_count(*rows)).color(t.text_muted));
                                }
                                _ => {
                                    ui.label(RichText::new(fmt_count(*frames)).color(t.text_muted));
                                }
                            });
                        }
                    });
                    ui.add_space(2.0);
                    ui.horizontal(|ui| {
                        let chosen = self.benchp.app_choice;
                        if ui.add_enabled(chosen.is_some(), primary_button(&t, "Import selected")).clicked() {
                            choose = chosen;
                        }
                        if ui.add(secondary_button(&t, "Cancel")).clicked() {
                            dismiss = true;
                        }
                    });
                }
                View::Duplicate(m) => {
                    ui.label(
                        RichText::new(format!(
                            "This file{} was already imported as \"{}\".",
                            m.application.as_deref().map(|a| format!(" ({a})")).unwrap_or_default(),
                            m.title
                        ))
                        .color(t.warning),
                    );
                    widgets::note(ui, &t, "Identical file contents (same SHA-256), so nothing new was added.");
                    ui.horizontal(|ui| {
                        if ui.add(primary_button(&t, "Open existing session")).clicked() {
                            open = Some(m.id);
                            dismiss = true;
                        }
                        if ui.add(secondary_button(&t, "Dismiss")).clicked() {
                            dismiss = true;
                        }
                    });
                }
                View::Failed(e) => {
                    widgets::error_line(ui, &t, e, "");
                    if ui.add(secondary_button(&t, "Dismiss")).clicked() {
                        dismiss = true;
                    }
                }
                View::Cancelled => {
                    widgets::muted(ui, &t, "Import cancelled. Nothing was saved.");
                    if ui.add(secondary_button(&t, "Dismiss")).clicked() {
                        dismiss = true;
                    }
                }
            }
        });

        if cancel {
            if let Some(c) = &self.benchp.ctl {
                c.cancel();
            }
        }
        if dismiss {
            *lock(&self.benchp.import) = ImportPhase::Idle;
            self.benchp.app_choice = None;
        }
        if let Some(i) = choose {
            self.bench_import_chosen(i);
        }
        if let Some(id) = open {
            self.bench_select(id);
        }
        if start {
            self.bench_start_import();
        }
    }

    fn bench_list_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let (loading, lib) = {
            let s = lock(&self.benchp.lib);
            (s.loading, s.lib.clone())
        };
        let mut select: Option<Uuid> = None;
        let mut refresh = false;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Sessions"),
                |ui| {
                    if ui.add_enabled(!loading, secondary_button(&t, "Refresh")).clicked() {
                        refresh = true;
                    }
                    if loading {
                        widgets::spinner(ui, &t);
                    }
                },
            );
            match &lib {
                None => widgets::loading_line(ui, &t, "Reading benchmark sessions…"),
                Some(Err(e)) => widgets::error_line(ui, &t, e, "Press Refresh to try again."),
                Some(Ok(lib)) => {
                    if let Some(r) = &lib.read_only {
                        widgets::bullet(ui, &t, r, t.warning);
                    }
                    for n in &lib.notes {
                        widgets::bullet(ui, &t, n, t.info);
                    }
                    if lib.sessions.is_empty() {
                        empty_state(ui, &t);
                    } else {
                        // Hairline rows; Source, then Imported, give way on narrow windows.
                        list_block(ui, &t, |ui| {
                            let w = table::layout_dropping(ui, &SESSION_COLS, &[2, 3]);
                            list_header(
                                ui,
                                &t,
                                &w,
                                &[
                                    ("Title", ""),
                                    ("Application", ""),
                                    ("Source", ""),
                                    ("Imported", ""),
                                    ("Average FPS", ""),
                                ],
                            );
                            for (n, m) in lib.sessions.iter().enumerate() {
                                if n > 0 {
                                    widgets::divider(ui, &t);
                                }
                                let sel = self.benchp.selected == Some(m.id);
                                let title = if m.title.is_empty() { "Untitled session" } else { m.title.as_str() };
                                let app = m.application.as_deref().unwrap_or("n/a");
                                let app =
                                    if m.game.is_empty() { app.to_string() } else { format!("{} · {app}", m.game) };
                                let imported = format_local(m.imported_at);
                                let avg = list_avg(m);
                                table::row(ui, &w, 28.0, |c, ui| match c {
                                    0 => {
                                        // Truncated: a capture's file name is one long word and
                                        // would otherwise push the whole page wider.
                                        // The open session is semibold in accent
                                        // ink, not boxed (the box read as a focus
                                        // outline on one row only).
                                        let text = if sel {
                                            RichText::new(title).font(semibold(14.0)).color(t.accent_ink)
                                        } else {
                                            RichText::new(title).color(t.text)
                                        };
                                        let r = table::text_sense(ui, text, title, egui::Sense::click());
                                        if r.clicked() {
                                            select = Some(m.id);
                                        }
                                    }
                                    1 => {
                                        table::text(ui, RichText::new(&app).color(t.text_muted), &app);
                                    }
                                    2 => {
                                        table::text(ui, RichText::new(m.format.label()).color(t.text_muted), "");
                                    }
                                    3 => {
                                        table::text(ui, RichText::new(&imported).color(t.text_muted), "");
                                    }
                                    _ => {
                                        table::text(ui, RichText::new(&avg).color(t.text_muted), &avg);
                                    }
                                });
                            }
                        });
                    }
                }
            }
        });
        if refresh {
            self.bench_reload_list();
        }
        if let Some(id) = select {
            self.bench_select(id);
        }
    }

    fn bench_detail(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.benchp.selected.is_none() {
            return;
        }
        let (loading, data) = {
            let d = lock(&self.benchp.detail);
            (d.loading, d.data.clone())
        };
        let data = match data {
            None if loading => {
                card(ui, &t, |ui| widgets::loading_line(ui, &t, "Loading and analysing the session…"));
                return;
            }
            None => return,
            Some(Err(e)) => {
                card(ui, &t, |ui| widgets::error_line(ui, &t, &e, "Select the session again to retry."));
                return;
            }
            Some(Ok(d)) => d,
        };
        let read_only =
            lock(&self.benchp.lib).lib.as_ref().and_then(|l| l.as_ref().ok()).and_then(|l| l.read_only.clone());

        self.bench_info_card(ui, &t, &data, read_only.is_some());
        self.sensor_card(ui, &data.meta, read_only.is_some());

        if data.series.is_empty() {
            return;
        }
        if self.benchp.series_idx >= data.series.len() {
            self.benchp.series_idx = 0;
        }
        // Series selector.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new("Series").color(t.text_muted));
            for (i, s) in data.series.iter().enumerate() {
                let label = format!("{} · {} frames", kind_label(s.kind), fmt_count(s.frames.len() as u64));
                let r = ui.add(widgets::chip(&t, &label, i == self.benchp.series_idx)).on_hover_text(kind_help(s.kind));
                if r.clicked() && i != self.benchp.series_idx {
                    self.benchp.series_idx = i;
                    self.benchp.jump_to = None;
                    self.benchp.reset_view = true;
                }
            }
        });
        let sv = &data.series[self.benchp.series_idx];
        metrics_card(ui, &t, sv, &data.meta);
        self.bench_graph_card(ui, &t, &data, self.benchp.series_idx);
        if let Ok(a) = &sv.analysis {
            histogram_card(ui, &t, &a.histogram, sv.kind);
        }
    }

    fn bench_info_card(&mut self, ui: &mut Ui, t: &Theme, data: &DetailData, read_only: bool) {
        let m = &data.meta;
        let mut start_edit = false;
        let mut delete = false;
        let mut save = false;
        let mut cancel_edit = false;
        let editing = self.benchp.edit.as_ref().map(|e| e.id == m.id).unwrap_or(false);
        let saving = self.benchp.saving_edit;
        card(ui, t, |ui| {
            header_row(
                ui,
                |ui| {
                    let title = if m.title.is_empty() { "Untitled session" } else { m.title.as_str() };
                    ui.add(egui::Label::new(widgets::title_text(t, title)).truncate());
                    widgets::tag(ui, t, m.format.label());
                },
                |ui| {
                    if !editing {
                        let r = ui.add_enabled(!read_only, widgets::danger_button(t, "Delete…"));
                        if r.on_disabled_hover_text("The benchmark list is read-only").clicked() {
                            delete = true;
                        }
                        let r = ui.add_enabled(!read_only, secondary_button(t, "Edit details"));
                        if r.on_disabled_hover_text("The benchmark list is read-only").clicked() {
                            start_edit = true;
                        }
                    }
                },
            );
            if editing {
                if let Some(e) = &mut self.benchp.edit {
                    egui::Grid::new("bench_edit").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                        let key = |ui: &mut Ui, k: &str| {
                            ui.label(RichText::new(k).color(t.text_muted));
                        };
                        key(ui, "Title");
                        ui.add(
                            egui::TextEdit::singleline(&mut e.title)
                                .desired_width(360.0)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        ui.end_row();
                        key(ui, "Game");
                        ui.add(
                            egui::TextEdit::singleline(&mut e.game)
                                .hint_text("Your own label")
                                .desired_width(360.0)
                                .margin(Margin::symmetric(8, 6)),
                        );
                        ui.end_row();
                        key(ui, "Notes");
                        ui.add(egui::TextEdit::multiline(&mut e.notes).desired_rows(3).desired_width(360.0));
                        ui.end_row();
                    });
                }
                ui.horizontal(|ui| {
                    if ui.add_enabled(!saving, primary_button(t, if saving { "Saving…" } else { "Save" })).clicked() {
                        save = true;
                    }
                    if ui.add_enabled(!saving, secondary_button(t, "Cancel")).clicked() {
                        cancel_edit = true;
                    }
                });
            } else {
                // Property sheet: two columns side by side when there is room.
                let mut rows: Vec<Kv> = Vec::new();
                let mut row = |k: &str, v: String| rows.push(Kv::new(k, Some(v)));
                let file = format!("{} ({:.1} MB)", m.file_name, m.file_size as f64 / 1_048_576.0);
                if !m.game.is_empty() {
                    row("Game", m.game.clone());
                }
                let app = if data.extras.app_label.is_empty() {
                    m.application.clone().unwrap_or_else(|| "n/a".into())
                } else {
                    data.extras.app_label.clone()
                };
                row("Application (from file)", app);
                row("Imported", format_local(m.imported_at));
                row(
                    "Captured",
                    match m.captured_at {
                        Some(c) => format!("{} (from the file name)", format_local(c)),
                        None => "unknown (the file has no clock times and its name has none Warden reads)".into(),
                    },
                );
                if let Some(span) = data.extras.timestamp_span_s {
                    row("Timestamp span (reference)", format!("{span:.2} s"));
                }
                row("Dropped frames", dropped_text(m.dropped));
                if !data.extras.frame_types.is_empty() {
                    let ft: Vec<String> =
                        data.extras.frame_types.iter().map(|(k, n)| format!("{k}: {}", fmt_count(*n))).collect();
                    row("Frame types", ft.join(", "));
                }
                if data.extras.skipped_rows > 0 {
                    row("Rows skipped", format!("{} (wrong number of fields)", fmt_count(data.extras.skipped_rows)));
                }
                // The file name is one long word: its own line, broken anywhere to fit.
                // After Game (if set) and Application.
                let at = if m.game.is_empty() { 1 } else { 2 };
                rows.insert(at, Kv::new("File", Some(file)).long());
                kv_sheet(ui, t, ("bench_info", m.id.to_string()), 130.0, rows);
                if !m.notes.is_empty() {
                    widgets::labelled_line(ui, t, "Notes", &m.notes);
                }
                if let Some(w) = &data.warmup {
                    widgets::labelled_line(
                        ui,
                        t,
                        "Warm-up",
                        &format!("Possibly a shader warm-up run: {}. Compare runs recorded after it.", w.text()),
                    );
                }
            }
        });
        if start_edit {
            self.benchp.edit =
                Some(EditBuf { id: m.id, title: m.title.clone(), game: m.game.clone(), notes: m.notes.clone() });
        }
        if cancel_edit {
            self.benchp.edit = None;
        }
        if save {
            self.bench_save_edit();
        }
        if delete {
            self.bench_confirm_delete(m);
        }
    }

    fn bench_graph_card(&mut self, ui: &mut Ui, t: &Theme, data: &DetailData, idx: usize) {
        let sv = &data.series[idx];
        let Ok(a) = &sv.analysis else { return };
        let spikes = &a.metrics.spikes;
        let total = sv.graph.total_s();
        let jump = self.benchp.jump_to.take();
        let reset = std::mem::take(&mut self.benchp.reset_view);
        let mut jump_req: Option<f64> = None;
        let mut reset_req = false;
        let line_color = t.graph_primary;
        let spike_color = t.warning;

        card(ui, t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, t, &format!("Frame times · {}", kind_label(sv.kind))),
                |ui| {
                    if ui.add(secondary_button(t, "Reset view")).clicked() {
                        reset_req = true;
                    }
                },
            );
            widgets::note(
                ui,
                t,
                "Drag to pan, Ctrl + scroll to zoom, right-drag to zoom to a box, double-click to reset. Each point is \
                 one frame. Zoomed out, each pixel column shows the slowest and fastest frame in it.",
            );
            let mut plot = Plot::new(("bench_frametimes", data.meta.id.to_string(), idx))
                .height(260.0)
                .allow_scroll(false)
                .allow_zoom(true)
                .allow_drag(true)
                .allow_boxed_zoom(true)
                .include_x(0.0)
                .include_x(total)
                .include_y(0.0)
                .x_axis_label("time (s, running sum of frame times)")
                .y_axis_label("ms")
                .label_formatter(|_, p| format!("{:.3} s\n{:.2} ms", p.x, p.y));
            if reset {
                plot = plot.reset();
            }
            plot.show(ui, |pui| {
                if let Some(at) = jump {
                    let half = (total / 200.0).clamp(0.5, 5.0);
                    let ymax = (sv.max_ms * 1.05).max(spikes.threshold_ms * 1.5);
                    pui.set_plot_bounds(PlotBounds::from_min_max([at - half, 0.0], [at + half, ymax]));
                }
                let b = pui.plot_bounds();
                let (x0, x1) = (b.min()[0], b.max()[0]);
                let cols = pui.transform().frame().width().max(1.0) as usize;
                let pts = sv.graph.points(&sv.frames, x0, x1, cols);
                pui.line(Line::new(PlotPoints::new(pts)).color(line_color).width(1.0_f32).name(kind_label(sv.kind)));
                pui.hline(
                    HLine::new(spikes.threshold_ms)
                        .color(spike_color.gamma_multiply(0.5))
                        .width(1.0_f32)
                        .name(format!("spike threshold {:.2} ms", spikes.threshold_ms)),
                );
                let lo = spikes.indices.len().min(sv.spike_times.len());
                let marks: Vec<[f64; 2]> = (0..lo)
                    .filter(|&k| sv.spike_times[k] >= x0 && sv.spike_times[k] <= x1)
                    .take(SPIKE_MARKERS_MAX)
                    .map(|k| [sv.spike_times[k], sv.frames[spikes.indices[k]] as f64])
                    .collect();
                if !marks.is_empty() {
                    pui.points(
                        Points::new(PlotPoints::new(marks))
                            .shape(MarkerShape::Circle)
                            .radius(3.0_f32)
                            .color(spike_color)
                            .name("Warden-defined frame-time spike"),
                    );
                }
            });
            if jump.is_some() || reset {
                ui.ctx().request_repaint();
            }

            // Warden-defined frame-time spikes.
            ui.add_space(4.0);
            ui.label(RichText::new("Warden-defined frame-time spikes").font(semibold(14.0)).color(t.text));
            widgets::note(
                ui,
                t,
                format!(
                    "{} frame{} at or above {:.2} ms (2.5 × the median frame time) · {:.1} per minute",
                    fmt_count(spikes.indices.len() as u64),
                    if spikes.indices.len() == 1 { "" } else { "s" },
                    spikes.threshold_ms,
                    spikes.per_minute
                ),
            );
            widgets::note(
                ui,
                t,
                "A simple heuristic that flags frames much slower than this session's typical frame. It is not an \
                 industry standard, does not measure perceived smoothness, and is relative: at very high FPS a 2.5× \
                 frame can still be short in absolute terms.",
            );
            // Periodic hitch detector (0.8): regular spacing points to something on a timer.
            let hitch_tone = if matches!(sv.hitch, crate::bench::hitch::HitchPattern::Periodic(_)) {
                t.warning
            } else {
                t.text_muted
            };
            widgets::bullet(ui, t, &crate::bench::hitch::summary(&sv.hitch), hitch_tone);
            if !spikes.indices.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Spike list").color(t.text))
                    .id_salt(("bench_spikes", data.meta.id.to_string(), idx))
                    .default_open(false)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(180.0).id_salt("bench_spike_scroll").show(ui, |ui| {
                            egui::Grid::new("bench_spike_grid").num_columns(4).spacing([18.0, 2.0]).show(ui, |ui| {
                                for h in ["Frame", "Time", "Frame time", ""] {
                                    widgets::column_header(ui, t, h);
                                }
                                ui.end_row();
                                for (k, &fi) in spikes.indices.iter().enumerate().take(SPIKE_LIST_MAX) {
                                    let at = sv.spike_times.get(k).copied().unwrap_or(0.0);
                                    ui.label(RichText::new(fmt_count(fi as u64 + 1)).color(t.text_muted));
                                    ui.label(RichText::new(format!("{at:.2} s")).color(t.text_muted));
                                    ui.label(RichText::new(format!("{:.2} ms", sv.frames[fi])).color(t.text));
                                    if ui.add(widgets::small_button(t, "Show", t.text)).clicked() {
                                        jump_req = Some(at);
                                    }
                                    ui.end_row();
                                }
                            });
                            if spikes.indices.len() > SPIKE_LIST_MAX {
                                widgets::note(
                                    ui,
                                    t,
                                    format!(
                                        "First {SPIKE_LIST_MAX} of {} listed. All are marked on the graph.",
                                        fmt_count(spikes.indices.len() as u64)
                                    ),
                                );
                            }
                        });
                    });
            }
        });
        if let Some(at) = jump_req {
            self.benchp.jump_to = Some(at);
            ui.ctx().request_repaint();
        }
        if reset_req {
            self.benchp.reset_view = true;
            ui.ctx().request_repaint();
        }
    }
}

/// `After::then` of the delete confirmation.
fn bench_after_delete(app: &mut WardenApp) {
    if let Some(id) = app.benchp.selected {
        let base = app.bench_base();
        if !store::frame_path(&base, &id).exists() {
            app.benchp.selected = None;
            app.benchp.edit = None;
            let mut d = lock(&app.benchp.detail);
            d.gen += 1;
            d.data = None;
            d.loading = false;
        }
    }
    app.bench_reload_list();
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

fn empty_state(ui: &mut Ui, t: &Theme) {
    widgets::empty_state(ui, t, "No benchmark sessions yet", "");
    for line in [
        "Record a capture with PresentMon (Intel, free) or CapFrameX, then export or save it as CSV.",
        "PresentMon: run it while you play and it writes a CSV with one row per frame.",
        "CapFrameX: capture a run, then use its CSV export.",
        "Press Import CSV… and choose the file. Warden only reads it and never changes the original.",
    ] {
        widgets::bullet(ui, t, line, t.text_muted);
    }
    widgets::note(
        ui,
        t,
        "Warden never launches, controls or watches PresentMon, CapFrameX or your games, and it does not detect which game a capture came from.",
    );
}

fn kind_label(k: Option<MeasurementKind>) -> &'static str {
    k.map(|k| k.label()).unwrap_or("frame time")
}

fn kind_help(k: Option<MeasurementKind>) -> &'static str {
    match k {
        Some(MeasurementKind::PresentInterval) => {
            "MsBetweenPresents: time between the game's consecutive Present() calls (how often it submits frames)."
        }
        Some(MeasurementKind::DisplayInterval) => {
            "MsBetweenDisplayChange: time between changes visible on screen. Frames never displayed have no value."
        }
        Some(MeasurementKind::PmFrameTime) => {
            "PresentMon 2 FrameTime: kept as its own measurement until real exports show it equals the present interval."
        }
        None => "Frame time",
    }
}

fn dropped_text(d: Dropped) -> String {
    match d {
        Dropped::NotReported => "not reported by this file".into(),
        Dropped::Reported(n) => format!("{} (marked Dropped in the file)", fmt_count(n)),
    }
}

/// Average FPS of the default (most preferred) series, from the index only.
fn list_avg(m: &SessionMeta) -> String {
    let s = m
        .series
        .iter()
        .filter(|s| s.frames >= 2 && s.duration_s > 0.0)
        .min_by_key(|s| s.kind.map(|k| k.preference()).unwrap_or(u8::MAX));
    match s {
        Some(s) => format!("{:.1} · {}", s.frames as f64 / s.duration_s, kind_label(s.kind)),
        None => "n/a".into(),
    }
}

fn fps(v: f64) -> String {
    format!("{v:.1} FPS")
}

fn ms(v: f64) -> String {
    format!("{v:.2} ms")
}

fn avail(v: &Avail<f64>, f: fn(f64) -> String) -> (String, bool) {
    match v {
        Avail::Value(x) => (f(*x), true),
        Avail::Unavailable(why) => (format!("Unavailable: {why}"), false),
    }
}

const LOW_FPS_HELP: &str = "Two different methods, shown separately and never as one \"1% low\":\n\
    • P99 FPS (percentile method) = 1000 ÷ the 99th-percentile frame time (nearest rank).\n\
    • Slowest 1% avg FPS (average method) = 1000 ÷ the mean of the slowest 1% of frames.\n\
    The same applies to the 0.1% pair. Each needs at least 10 frames in its tail \
    (1,000 frames for 1%, 10,000 for 0.1%).";

fn metrics_card(ui: &mut Ui, t: &Theme, sv: &SeriesView, meta: &SessionMeta) {
    let kind = kind_label(sv.kind);
    card(ui, t, |ui| {
        card_title(ui, t, &format!("Metrics · {kind}"));
        let a = match &sv.analysis {
            Ok(a) => a,
            Err(e) => {
                widgets::muted(ui, t, format!("No metrics for this series: {e}."));
                counts_lines(ui, t, sv, meta);
                return;
            }
        };
        let m = &a.metrics;
        // The numbers people read first, as a strip; every metric (with its
        // measurement kind) follows in the sheet below.
        let headline = |caption: &'static str, v: &Avail<f64>, f: fn(f64) -> String| match avail(v, f) {
            (text, true) => widgets::Stat::new(caption, text),
            (text, false) => widgets::Stat::new(caption, "Unavailable".to_string()).help(text),
        };
        widgets::stat_strip(
            ui,
            t,
            &[
                widgets::Stat::new("Average FPS", fps(m.avg_fps)),
                headline("Slowest 1% avg FPS", &m.slowest_1pct_avg_fps, fps),
                headline("P99 frame time", &m.p99_ms, ms),
                widgets::Stat::new("Frames", fmt_count(m.frames as u64)),
            ],
        );
        ui.add_space(4.0);
        let m = &a.metrics;
        let rows: Vec<(String, String, bool, bool)> = {
            let mut r = vec![
                (format!("Frames · {kind}"), fmt_count(m.frames as u64), true, false),
                (format!("Duration (Σ frame times) · {kind}"), format!("{:.2} s", m.duration_s), true, false),
                (format!("Average FPS · {kind}"), fps(m.avg_fps), true, false),
                (format!("Average frame time · {kind}"), ms(m.avg_ms), true, false),
                (format!("Median frame time · {kind}"), ms(m.median_ms), true, false),
            ];
            let push = |r: &mut Vec<_>, label: String, v: &Avail<f64>, f: fn(f64) -> String, low: bool| {
                let (text, ok) = avail(v, f);
                r.push((label, text, ok, low));
            };
            push(&mut r, format!("P99 frame time · {kind}"), &m.p99_ms, ms, false);
            push(&mut r, format!("P99 FPS · {kind}"), &m.p99_fps, fps, true);
            push(&mut r, format!("Slowest 1% avg FPS · {kind}"), &m.slowest_1pct_avg_fps, fps, true);
            push(&mut r, format!("P99.9 frame time · {kind}"), &m.p999_ms, ms, false);
            push(&mut r, format!("P99.9 FPS · {kind}"), &m.p999_fps, fps, true);
            push(&mut r, format!("Slowest 0.1% avg FPS · {kind}"), &m.slowest_01pct_avg_fps, fps, true);
            r.push((format!("Standard deviation · {kind}"), ms(m.std_dev_ms), true, false));
            r.push((format!("Mean frame-to-frame change · {kind}"), ms(m.mean_abs_delta_ms), true, false));
            r
        };
        // Open property sheet; the long, kind-qualified labels need a wide
        // window before the rows split into two columns.
        let rows: Vec<Kv> = rows
            .into_iter()
            .map(|(label, value, ok, low)| {
                let kv = Kv::new(label, Some(value));
                let kv = if ok { kv.strong() } else { kv.color(t.text_muted) };
                if low {
                    kv.key_help(LOW_FPS_HELP)
                } else {
                    kv
                }
            })
            .collect();
        kv_sheet_from(ui, t, "bench_metrics", 200.0, METRICS_TWO_COLUMN_WIDTH, rows);
        widgets::note(
            ui,
            t,
            "FPS figures come from mean frame times (frames ÷ seconds), not from averaging per-frame FPS. Hover a low-FPS row for the method.",
        );
        counts_lines(ui, t, sv, meta);
    });
}

fn counts_lines(ui: &mut Ui, t: &Theme, sv: &SeriesView, meta: &SessionMeta) {
    let inv = sv.invalid.total();
    if inv > 0 {
        widgets::bullet(
            ui,
            t,
            &format!(
                "{} invalid value{} skipped: {}",
                fmt_count(inv),
                if inv == 1 { "" } else { "s" },
                parse::invalid_summary(&sv.invalid)
            ),
            t.warning,
        );
    } else {
        widgets::bullet(ui, t, "No invalid values", t.text_muted);
    }
    if sv.unavailable > 0 {
        let what = match sv.kind {
            Some(MeasurementKind::DisplayInterval) => "display measurement",
            _ => "measurement",
        };
        widgets::bullet(
            ui,
            t,
            &format!(
                "{what} unavailable for {} frame{} (NA or empty in the file, not dropped or invalid)",
                fmt_count(sv.unavailable),
                if sv.unavailable == 1 { "" } else { "s" }
            ),
            t.info,
        );
    }
    widgets::bullet(ui, t, &format!("Dropped frames: {}", dropped_text(meta.dropped)), t.text_muted);
    if meta.format == SourceFormat::PresentMon1 {
        widgets::note(
            ui,
            t,
            "PresentMon 1.x support follows the documentation and has not been verified with a real file.",
        );
    }
}

fn histogram_card(ui: &mut Ui, t: &Theme, h: &Histogram, kind: Option<MeasurementKind>) {
    let bar_color: Color32 = t.graph_secondary;
    card(ui, t, |ui| {
        card_title(ui, t, &format!("Distribution · {}", kind_label(kind)));
        widgets::note(
            ui,
            t,
            format!(
                "Frames per {:.1} ms bin, up to the P99.9 frame time. Slower frames are in the last bar (≥ {:.1} ms).",
                h.bin_ms, h.overflow_from_ms
            ),
        );
        let shown = h.counts.len().min(HIST_BARS_MAX);
        let mut bars: Vec<Bar> = h.counts[..shown]
            .iter()
            .enumerate()
            .filter(|(_, c)| **c > 0)
            .map(|(i, c)| {
                let lo = i as f64 * h.bin_ms;
                Bar::new(lo + h.bin_ms / 2.0, *c as f64)
                    .width(h.bin_ms * 0.9)
                    .fill(bar_color)
                    .name(format!("{lo:.1}–{:.1} ms", lo + h.bin_ms))
            })
            .collect();
        if h.overflow > 0 {
            bars.push(
                Bar::new(h.overflow_from_ms + h.bin_ms / 2.0, h.overflow as f64)
                    .width(h.bin_ms * 0.9)
                    .fill(t.warning)
                    .name(format!("≥ {:.1} ms", h.overflow_from_ms)),
            );
        }
        Plot::new(("bench_hist", kind.map(|k| k.label()).unwrap_or("")))
            .height(180.0)
            .allow_scroll(false)
            .allow_zoom(true)
            .allow_drag(true)
            .include_y(0.0)
            .x_axis_label("frame time (ms)")
            .y_axis_label("frames")
            .show(ui, |pui| pui.bar_chart(BarChart::new(bars).color(bar_color)));
        if h.counts.len() > HIST_BARS_MAX {
            widgets::note(ui, t, format!("Only the first {HIST_BARS_MAX} bins are drawn."));
        }
    });
}

// ---------------------------------------------------------------------------
// Local time (same approach as the History page)
// ---------------------------------------------------------------------------

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Current local offset from UTC (s), rounded to 15 minutes.
pub(super) fn local_offset_secs() -> i64 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let secs = |st: &SYSTEMTIME| {
        days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32) * 86_400
            + st.wHour as i64 * 3600
            + st.wMinute as i64 * 60
            + st.wSecond as i64
    };
    // SAFETY: plain out-structs filled by the OS.
    let (l, u) = unsafe {
        let mut l: SYSTEMTIME = std::mem::zeroed();
        let mut u: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        (l, u)
    };
    ((secs(&l) - secs(&u)) as f64 / 900.0).round() as i64 * 900
}

pub(super) fn format_local(secs: u64) -> String {
    let t = secs as i64 + local_offset_secs();
    let (y, mo, d) = civil_from_days(t.div_euclid(86_400));
    let rem = t.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::model::SeriesInfo;

    #[test]
    fn labels_never_say_just_one_percent_low() {
        assert!(LOW_FPS_HELP.contains("P99 FPS"));
        assert!(LOW_FPS_HELP.contains("Slowest 1% avg FPS"));
        assert_eq!(dropped_text(Dropped::NotReported), "not reported by this file");
        assert_eq!(dropped_text(Dropped::Reported(1234)), "1,234 (marked Dropped in the file)");
        assert_eq!(
            avail(&Avail::Unavailable("needs ≥ 10,000 frames, has 3,600".into()), fps).0,
            "Unavailable: needs ≥ 10,000 frames, has 3,600"
        );
        assert_eq!(avail(&Avail::Value(59.96), fps).0, "60.0 FPS");
        assert_eq!(ms(16.666), "16.67 ms");
    }

    #[test]
    fn list_average_uses_preferred_series() {
        let mut m = crate::bench::store::tests::sample_session("x", "s", vec![10.0; 100]).meta;
        m.series.push(SeriesInfo {
            kind: Some(MeasurementKind::PmFrameTime),
            frames: 10,
            duration_s: 1.0,
            ..Default::default()
        });
        assert_eq!(list_avg(&m), "100.0 · present interval");
        m.series.clear();
        assert_eq!(list_avg(&m), "n/a");
    }

    #[test]
    fn dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_434), (2025, 12, 12));
    }
}
