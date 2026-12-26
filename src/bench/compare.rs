//! Comparison maths, compatibility and confounder checks.
//! Pure functions over `bench::model` types; no I/O. See plan section 2.B.
//!
//! Rules:
//! - A metric is compared only between series of the same `MeasurementKind`.
//!   Kinds that not every session has are listed as not comparable; if the
//!   sessions share no kind at all, nothing is compared (side by side only).
//! - Each metric's better direction comes from its definition in [`METRICS`].
//! - An Unavailable value is never shown as 0 and never produces a difference.
//! - With 3+ runs in both groups, each group's min–max range is shown and a
//!   difference smaller than the overlap of the two ranges is labelled
//!   "within your run-to-run variation". No p-values, no significance claims.
//! - History entries between the runs are listed as association only.

use std::collections::BTreeSet;

use super::metrics;
use super::model::{Avail, MeasurementKind, Metrics, Session, SourceFormat};
use crate::ident::Uuid;
use crate::util::and_list;

// ---------------------------------------------------------------------------
// Fixed wording (shown on screen and in both exports)
// ---------------------------------------------------------------------------

/// Warning when the chosen sessions share no measurement kind.
pub const W_NO_COMMON_KIND: &str = "No measurement kind in common: these sessions are shown side by side only, \
     and no differences are calculated.";
/// Start of the warning for a kind that only some sessions have.
pub const W_KIND: &str = "Different measurement kinds:";
/// Start of the warning for different source formats.
pub const W_FORMAT: &str = "Different source formats:";
/// Start of the warning for different application names.
pub const W_APP: &str = "Different application names:";
/// Start of the warning for durations that differ by more than 20 %.
pub const W_DURATION: &str = "Durations differ by more than 20%:";
/// A run's file has no `FrameType` column: shown on the run.
pub const NO_FRAME_TYPES: &str = "This file doesn't say whether any frames were generated.";
/// As [`NO_FRAME_TYPES`], for a comparison where the other files do say it.
pub const NO_FRAME_TYPES_SOME: &str = "Some of these files don't say whether any frames were generated.";
/// Start of the warning for a possible shader warm-up run.
pub const W_WARMUP: &str = "Possible warm-up run:";
/// End of the warning for a metric that is Unavailable on one side.
pub const W_UNAVAILABLE: &str = "No difference is shown, and the value is never treated as 0.";
/// End of the warning for a series that has no metrics at all.
pub const W_NO_METRICS: &str = "so it is not compared.";

/// Noise note when every group has exactly one run.
pub const NOTE_SINGLE_RUN: &str = "noise can't be estimated from one run each. Repeat each test 3+ times";
/// Noise note when some group has 2 runs (or 1 against several).
pub const NOTE_FEW_RUNS: &str =
    "noise can't be estimated with fewer than 3 runs in each group. Repeat each test 3+ times";
/// Noise note when every group has 3+ runs.
pub const NOTE_RANGES: &str = "Each group's range is the lowest and highest value of its runs. A difference smaller \
     than the overlap of the two ranges is labelled \"within your run-to-run variation\". ±% is the run-to-run \
     coefficient of variation (sample standard deviation divided by the mean): lower means more repeatable runs.";
/// Shown when, with 3+ runs per group, a group's average FPS, 1% low or 99th
/// percentile varies by more than HIGH_CV_PCT from run to run.
pub const NOTE_HIGH_VARIANCE: &str = "Your runs vary a lot from one to the next (more than 5% on average FPS, 1% \
     lows or 99th percentile in at least one group). Record 5 or more runs per configuration, with the same scene, \
     game settings and background apps and the PC warmed up, before drawing a conclusion.";
/// Run-to-run variation (CV, %) above which NOTE_HIGH_VARIANCE is shown.
pub const HIGH_CV_PCT: f64 = 5.0;
/// Always shown with a comparison.
pub const NOTE_NO_STATS: &str = "These are measured differences between your runs, not statistical tests: Warden \
     shows no p-values and makes no claim of statistical significance. A group's value is the mean of its runs.";

/// Label of a difference smaller than the overlap of the two groups' ranges.
pub const WITHIN_VARIATION: &str = "within your run-to-run variation";
/// Ranges overlap but the difference is at least as large as the overlap.
pub const RANGES_OVERLAP: &str = "run ranges overlap";
/// Ranges don't overlap at all.
pub const RANGES_SEPARATE: &str = "run ranges don't overlap";

/// Heading of the configuration-association section.
pub const CHANGES_HEADING: &str = "Changes Warden recorded between these runs";
/// Fixed caveat shown with that section.
pub const CHANGES_CAVEAT: &str = "This is association, not causation: a change listed here happened between the \
     runs, which does not mean it caused any difference. Game patches and background apps are invisible to \
     Warden and are never listed here. Driver changes are listed only when Warden read the drivers before and \
     after the change; Windows and Microsoft Store updates come from Windows' own log.";
/// Shown when no history entry falls between the runs (capture times known).
/// Hedged: History can be unreadable or capped, so this is not proof.
pub const CHANGES_NONE: &str = "Warden's History lists no changes in this window.";
/// Shown instead of CHANGES_NONE when the window uses import times.
pub const CHANGES_NONE_IMPORT: &str = "No changes were recorded between the import times. Changes made between \
     capturing and importing a run aren't covered.";
/// Always shown with the section.
pub const CHANGES_HISTORY_LIMITS: &str = "Warden's History can be unavailable (for example when its file is locked, \
     damaged or from a newer Warden) and keeps at most 2,000 entries, so an empty list is not proof that nothing \
     changed.";
/// Shown when the window is shorter than SHORT_WINDOW_SECS and uses import times.
pub const CHANGES_SHORT_IMPORT: &str =
    "These runs were imported close together, so this window says little about what changed between the captures.";
/// Shown when the window is shorter than SHORT_WINDOW_SECS (capture times known).
pub const CHANGES_SHORT: &str =
    "These runs were recorded less than a minute apart, so this window covers very little time.";
/// Windows shorter than this get a short-window note.
pub const SHORT_WINDOW_SECS: u64 = 60;
/// Shown when a capture time is not known and the import time is used.
pub const CHANGES_IMPORT_TIME: &str = "The capture time is not recorded for at least one of these sessions, so its \
     import time is used instead. The list is only meaningful if each capture was imported soon after it was \
     recorded.";
/// Shown when the compared runs were recorded before the baseline.
pub const CHANGES_REVERSED: &str = "The compared runs were recorded before the baseline. The list covers the time \
     between them.";
/// Shown when the two groups' runs were recorded interleaved in time.
pub const CHANGES_INTERLEAVED: &str = "The runs of these two groups were recorded interleaved in time, so the list \
     covers everything from the first run to the last.";

/// As [`CHANGES_REVERSED`] and [`CHANGES_INTERLEAVED`], when import times are used.
pub const CHANGES_REVERSED_IMPORT: &str = "The compared runs were imported before the baseline. The list covers the \
     time between the imports.";
pub const CHANGES_INTERLEAVED_IMPORT: &str = "The runs of these two groups were imported in mixed order, so the list \
     covers everything from the first run to the last.";

/// Durations differ when the longer is more than this factor times the shorter.
pub const DURATION_FACTOR: f64 = 1.2;
/// Runs per group needed before ranges are shown.
pub const MIN_RUNS_FOR_RANGE: usize = 3;

// ---------------------------------------------------------------------------
// Metric definitions
// ---------------------------------------------------------------------------

/// Which way is better for a metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    HigherIsBetter,
    LowerIsBetter,
}

/// Display unit (and rounding) of a metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unit {
    /// 1 decimal.
    Fps,
    /// 2 decimals.
    Ms,
}

impl Unit {
    pub fn decimals(self) -> usize {
        match self {
            Unit::Fps => 1,
            Unit::Ms => 2,
        }
    }

    pub fn suffix(self) -> &'static str {
        match self {
            Unit::Fps => "FPS",
            Unit::Ms => "ms",
        }
    }

    /// Half of the last displayed digit: smaller differences show as 0.
    pub fn half_step(self) -> f64 {
        0.5 * 10f64.powi(-(self.decimals() as i32))
    }
}

/// A compared metric.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MetricId {
    AvgFps,
    AvgMs,
    MedianMs,
    P99Fps,
    Slowest1PctFps,
    P99Ms,
    P999Fps,
    Slowest01PctFps,
    P999Ms,
    StdDevMs,
    MeanAbsDeltaMs,
}

/// Definition of a compared metric: name (as on the Benchmarks page), unit,
/// better direction and how to read it from [`Metrics`].
pub struct MetricDef {
    pub id: MetricId,
    pub name: &'static str,
    pub unit: Unit,
    pub direction: Direction,
    pub get: fn(&Metrics) -> Avail<f64>,
}

/// Every compared metric, in the order of the Benchmarks page's metrics card
/// (`metrics_card` in ui/pages/bench.rs). Frames and duration are context,
/// not better/worse, and are shown per run instead. Warden-defined frame-time
/// spikes are relative to each run's own median, so their counts are not
/// compared between runs.
pub static METRICS: [MetricDef; 11] = [
    MetricDef {
        id: MetricId::AvgFps,
        name: "Average FPS",
        unit: Unit::Fps,
        direction: Direction::HigherIsBetter,
        get: |m| Avail::Value(m.avg_fps),
    },
    MetricDef {
        id: MetricId::AvgMs,
        name: "Average frame time",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| Avail::Value(m.avg_ms),
    },
    MetricDef {
        id: MetricId::MedianMs,
        name: "Median frame time",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| Avail::Value(m.median_ms),
    },
    MetricDef {
        id: MetricId::P99Ms,
        name: "P99 frame time",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| m.p99_ms.clone(),
    },
    MetricDef {
        id: MetricId::P99Fps,
        name: "P99 FPS",
        unit: Unit::Fps,
        direction: Direction::HigherIsBetter,
        get: |m| m.p99_fps.clone(),
    },
    MetricDef {
        id: MetricId::Slowest1PctFps,
        name: "Slowest 1% avg FPS",
        unit: Unit::Fps,
        direction: Direction::HigherIsBetter,
        get: |m| m.slowest_1pct_avg_fps.clone(),
    },
    MetricDef {
        id: MetricId::P999Ms,
        name: "P99.9 frame time",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| m.p999_ms.clone(),
    },
    MetricDef {
        id: MetricId::P999Fps,
        name: "P99.9 FPS",
        unit: Unit::Fps,
        direction: Direction::HigherIsBetter,
        get: |m| m.p999_fps.clone(),
    },
    MetricDef {
        id: MetricId::Slowest01PctFps,
        name: "Slowest 0.1% avg FPS",
        unit: Unit::Fps,
        direction: Direction::HigherIsBetter,
        get: |m| m.slowest_01pct_avg_fps.clone(),
    },
    MetricDef {
        id: MetricId::StdDevMs,
        name: "Standard deviation",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| Avail::Value(m.std_dev_ms),
    },
    MetricDef {
        id: MetricId::MeanAbsDeltaMs,
        name: "Mean frame-to-frame change",
        unit: Unit::Ms,
        direction: Direction::LowerIsBetter,
        get: |m| Avail::Value(m.mean_abs_delta_ms),
    },
];

/// Definition of a metric.
pub fn def(id: MetricId) -> &'static MetricDef {
    METRICS.iter().find(|d| d.id == id).expect("every MetricId has a definition")
}

// ---------------------------------------------------------------------------
// Input
// ---------------------------------------------------------------------------

/// One series of a run with its metrics (or why it has none).
#[derive(Clone, Debug)]
pub struct SeriesInput {
    pub kind: Option<MeasurementKind>,
    pub metrics: Result<Metrics, String>,
}

/// One session, reduced to what a comparison needs (no frames).
#[derive(Clone, Debug)]
pub struct RunInput {
    pub id: Uuid,
    pub title: String,
    /// Display label chosen by the caller (unique over the full session list,
    /// so the picker, results and exports agree). Empty: derived from the
    /// titles of the compared runs with [`unique_labels`].
    pub label: String,
    pub game: String,
    pub notes: String,
    pub application: Option<String>,
    pub format: SourceFormat,
    pub imported_at: u64,
    pub captured_at: Option<u64>,
    pub series: Vec<SeriesInput>,
    /// Setup snapshot taken at import (None for older sessions).
    pub context: Option<crate::bench::context::RunContext>,
    /// Possible shader warm-up run (set by the caller from the whole library).
    pub warmup: Option<crate::bench::warmup::WarmupReason>,
    /// The file has no `FrameType` column (set by the caller from the stored extras).
    pub no_frame_types: bool,
}

impl RunInput {
    /// Compute every series' metrics (CPU work: call off the UI thread).
    pub fn from_session(s: &Session) -> RunInput {
        let series = s
            .series
            .iter()
            .map(|x| SeriesInput { kind: x.kind, metrics: metrics::analyze(&x.frames, x.kind).map(|a| a.metrics) })
            .collect();
        RunInput {
            id: s.meta.id,
            title: s.meta.title.clone(),
            label: String::new(),
            game: s.meta.game.clone(),
            notes: s.meta.notes.clone(),
            application: s.meta.application.clone(),
            format: s.meta.format,
            imported_at: s.meta.imported_at,
            captured_at: s.meta.captured_at,
            series,
            context: s.meta.context.clone(),
            warmup: None,
            no_frame_types: false,
        }
    }

    fn metrics_of(&self, kind: MeasurementKind) -> Option<&Metrics> {
        self.series.iter().find(|s| s.kind == Some(kind)).and_then(|s| s.metrics.as_ref().ok())
    }

    /// Kinds with usable metrics.
    fn kinds(&self) -> BTreeSet<MeasurementKind> {
        self.series.iter().filter(|s| s.metrics.is_ok()).filter_map(|s| s.kind).collect()
    }

    /// Time used to place this run on the history timeline.
    fn time(&self) -> u64 {
        self.captured_at.unwrap_or(self.imported_at)
    }
}

/// A group of runs ("Before", "After", or one session on its own).
#[derive(Clone, Debug)]
pub struct GroupSpec {
    pub label: String,
    pub runs: Vec<usize>,
}

/// A Warden History entry, reduced to what the association needs.
#[derive(Clone, Debug, PartialEq)]
pub struct HistoryItem {
    pub timestamp: u64,
    pub restored_at: Option<u64>,
    pub name: String,
    pub original: String,
    pub new_value: String,
    /// For changes Warden noticed rather than made (drivers): the change
    /// happened after this time and no later than `timestamp`.
    pub since: Option<u64>,
    /// Replaces the original/new detail (events Warden read rather than made).
    pub note: Option<String>,
}

impl HistoryItem {
    pub fn from_driver(r: &crate::driver_history::Recorded) -> HistoryItem {
        HistoryItem {
            timestamp: r.by,
            restored_at: None,
            name: format!("{} changed", r.label),
            original: r.from.clone(),
            new_value: r.to.clone(),
            since: Some(r.after),
            note: None,
        }
    }

    /// An update Windows installed (from its event log).
    /// Defender signature updates (several a day) are left out: they would bury
    /// the updates that can matter.
    pub fn from_update(u: &crate::probe::winhealth::UpdateResult) -> Option<HistoryItem> {
        if u.defender_definitions() {
            return None;
        }
        Some(HistoryItem {
            timestamp: crate::history::unix_from_iso_utc(&u.time)?,
            restored_at: None,
            name: format!("Windows installed: {}", u.title),
            original: String::new(),
            new_value: String::new(),
            since: None,
            note: Some("Installed by Windows Update or the Microsoft Store (from Windows' event log).".into()),
        })
    }

    pub fn from_entry(e: &crate::history::HistoryEntry) -> HistoryItem {
        HistoryItem {
            timestamp: e.timestamp,
            restored_at: e.restored_at,
            name: e.name.clone(),
            original: e.original.clone(),
            new_value: e.new_value.clone(),
            since: None,
            note: None,
        }
    }
}

// ---------------------------------------------------------------------------
// Output
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarningKind {
    NoCommonKind,
    DifferentKind,
    DifferentFormat,
    DifferentApplication,
    Duration,
    Unavailable,
    NoMetrics,
    /// A run may be a shader warm-up run (0.8).
    WarmUp,
    /// A run's file doesn't say whether frames were generated.
    FrameTypes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Warning {
    pub kind: WarningKind,
    pub text: String,
}

/// Session facts shown with the comparison.
#[derive(Clone, Debug)]
pub struct RunInfo {
    pub id: Uuid,
    /// Title, made unique with "(#n)" when two sessions share one.
    pub label: String,
    pub game: String,
    pub notes: String,
    pub application: Option<String>,
    pub format: SourceFormat,
    pub imported_at: u64,
    pub captured_at: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct GroupInfo {
    pub label: String,
    pub runs: Vec<usize>,
}

/// A kind not every session has.
#[derive(Clone, Debug, PartialEq)]
pub struct NotComparable {
    pub kind: MeasurementKind,
    pub present_in: Vec<usize>,
    pub missing_in: Vec<usize>,
}

/// One group's value of one metric.
#[derive(Clone, Debug, PartialEq)]
pub struct GroupValue {
    /// Mean of the runs' values; Unavailable if any run lacks it.
    pub value: Avail<f64>,
    /// (min, max) over the runs, with MIN_RUNS_FOR_RANGE or more runs.
    pub range: Option<(f64, f64)>,
    pub runs: usize,
    /// Run-to-run coefficient of variation (sample SD / mean, %), with
    /// MIN_RUNS_FOR_RANGE or more runs. Shows how repeatable the runs were.
    pub cv_pct: Option<f64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Better,
    Worse,
    /// Rounds to zero at display precision.
    NoChange,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variation {
    /// Fewer than MIN_RUNS_FOR_RANGE runs in a group.
    NotEstimated,
    /// |difference| < overlap of the two ranges.
    Within,
    /// The ranges overlap, the difference is at least the overlap.
    Overlap,
    /// The ranges don't overlap.
    Separate,
}

#[derive(Clone, Debug, PartialEq)]
pub enum DiffOutcome {
    /// No difference: the reason (one side Unavailable).
    Unavailable(String),
    Value {
        /// compared − baseline, in the metric's unit.
        abs: f64,
        /// abs / baseline × 100 (None if the baseline is 0).
        pct: Option<f64>,
        verdict: Verdict,
        variation: Variation,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct MetricRow {
    pub metric: MetricId,
    /// One per group, same order as `Comparison::groups`.
    pub values: Vec<GroupValue>,
    /// (group, outcome) for every group except the baseline.
    pub diffs: Vec<(usize, DiffOutcome)>,
}

/// Compared metrics of one shared kind.
#[derive(Clone, Debug)]
pub struct KindTable {
    pub kind: MeasurementKind,
    pub rows: Vec<MetricRow>,
}

/// Every metric of one run's series (the side-by-side view).
#[derive(Clone, Debug)]
pub struct RunValues {
    pub run: usize,
    pub kind: MeasurementKind,
    pub frames: usize,
    pub duration_s: f64,
    /// Same order as METRICS.
    pub values: Vec<Avail<f64>>,
}

/// One history event between two runs.
#[derive(Clone, Debug, PartialEq)]
pub struct ChangeEvent {
    pub at: u64,
    /// True for an undo (restore) of an earlier change.
    pub undone: bool,
    /// Noticed by Warden (a driver or Windows update), not made by it.
    pub outside: bool,
    /// False when only a time range is known (`at` is when Warden saw it).
    pub exact: bool,
    pub name: String,
    pub detail: String,
}

/// History events between the baseline group and one compared group.
#[derive(Clone, Debug)]
pub struct PairChanges {
    pub group: usize,
    pub from: u64,
    pub to: u64,
    pub uses_import_time: bool,
    /// The compared group was recorded before the baseline.
    pub reversed: bool,
    /// The two groups' runs were recorded interleaved in time.
    pub interleaved: bool,
    pub events: Vec<ChangeEvent>,
    /// Changes made while one group's own runs were being recorded (so that
    /// group's runs don't all have the same setup), not already in `events`.
    pub within: Vec<ChangeEvent>,
    /// Windows settings that differed when the two groups' runs were imported.
    pub setup: Vec<crate::bench::context::SetupDiff>,
    /// Some run has no setup snapshot, or one taken long after its capture.
    pub setup_partial: bool,
}

impl PairChanges {
    /// Window length in seconds.
    pub fn length_secs(&self) -> u64 {
        self.to - self.from
    }

    /// Fixed notes that apply to this window, in display order.
    pub fn notes(&self) -> Vec<&'static str> {
        let mut v = Vec::new();
        if self.uses_import_time {
            v.push(CHANGES_IMPORT_TIME);
        }
        if self.length_secs() < SHORT_WINDOW_SECS {
            v.push(if self.uses_import_time { CHANGES_SHORT_IMPORT } else { CHANGES_SHORT });
        }
        if self.reversed {
            v.push(if self.uses_import_time { CHANGES_REVERSED_IMPORT } else { CHANGES_REVERSED });
        }
        if self.interleaved {
            v.push(if self.uses_import_time { CHANGES_INTERLEAVED_IMPORT } else { CHANGES_INTERLEAVED });
        }
        v
    }

    /// Text when no event falls in the window (never stated as fact).
    pub fn empty_text(&self) -> &'static str {
        if self.uses_import_time {
            CHANGES_NONE_IMPORT
        } else {
            CHANGES_NONE
        }
    }
}

/// "45 s", "12 min 5 s", "3 h 4 min", "2 d 5 h".
pub fn fmt_span(secs: u64) -> String {
    match secs {
        s if s < 60 => format!("{s} s"),
        s if s < 3600 => format!("{} min {} s", s / 60, s % 60),
        s if s < 86_400 => format!("{} h {} min", s / 3600, s % 3600 / 60),
        s => format!("{} d {} h", s / 86_400, s % 86_400 / 3600),
    }
}

#[derive(Clone, Debug)]
pub struct Comparison {
    pub runs: Vec<RunInfo>,
    pub groups: Vec<GroupInfo>,
    pub baseline: usize,
    /// Shared kinds, in preference order. Empty: side by side only.
    pub common_kinds: Vec<MeasurementKind>,
    pub not_comparable: Vec<NotComparable>,
    pub warnings: Vec<Warning>,
    pub notes: Vec<&'static str>,
    pub tables: Vec<KindTable>,
    pub run_values: Vec<RunValues>,
    pub changes: Vec<PairChanges>,
}

impl Comparison {
    /// True when differences were calculated.
    pub fn has_differences(&self) -> bool {
        !self.common_kinds.is_empty()
    }
}

// ---------------------------------------------------------------------------
// Maths
// ---------------------------------------------------------------------------

/// Better/worse/no change for `delta = compared − baseline`.
pub fn verdict(d: &MetricDef, delta: f64) -> Verdict {
    if !delta.is_finite() || delta.abs() < d.unit.half_step() {
        return Verdict::NoChange;
    }
    match (d.direction, delta > 0.0) {
        (Direction::HigherIsBetter, true) | (Direction::LowerIsBetter, false) => Verdict::Better,
        _ => Verdict::Worse,
    }
}

/// Run-to-run variation label for a difference between two groups' ranges.
pub fn variation(base: Option<(f64, f64)>, cmp: Option<(f64, f64)>, delta: f64) -> Variation {
    let (Some((a0, a1)), Some((b0, b1))) = (base, cmp) else { return Variation::NotEstimated };
    let overlap = a1.min(b1) - a0.max(b0);
    if overlap < 0.0 {
        Variation::Separate
    } else if delta.abs() < overlap {
        Variation::Within
    } else {
        Variation::Overlap
    }
}

fn group_value(runs: &[&RunInput], kind: MeasurementKind, d: &MetricDef) -> GroupValue {
    let vals: Vec<Avail<f64>> = runs
        .iter()
        .map(|r| match r.metrics_of(kind) {
            Some(m) => (d.get)(m),
            None => Avail::Unavailable("no series of this kind".into()),
        })
        .collect();
    let n = vals.len();
    let missing: Vec<&String> = vals
        .iter()
        .filter_map(|v| match v {
            Avail::Unavailable(why) => Some(why),
            Avail::Value(_) => None,
        })
        .collect();
    if let Some(first) = missing.first() {
        let why =
            if n == 1 { (*first).clone() } else { format!("unavailable in {} of {n} runs ({first})", missing.len()) };
        return GroupValue { value: Avail::Unavailable(why), range: None, runs: n, cv_pct: None };
    }
    let xs: Vec<f64> = vals.iter().filter_map(|v| v.value()).collect();
    let mean = xs.iter().sum::<f64>() / n as f64;
    let range = (n >= MIN_RUNS_FOR_RANGE).then(|| {
        (xs.iter().copied().fold(f64::INFINITY, f64::min), xs.iter().copied().fold(f64::NEG_INFINITY, f64::max))
    });
    GroupValue { value: Avail::Value(mean), range, runs: n, cv_pct: cv_pct(&xs) }
}

/// Difference of `cmp` against `base` for one metric.
pub fn diff(d: &MetricDef, base: &GroupValue, cmp: &GroupValue) -> DiffOutcome {
    match (&base.value, &cmp.value) {
        (Avail::Value(b), Avail::Value(c)) => {
            let abs = c - b;
            let pct = (*b != 0.0).then(|| abs / b.abs() * 100.0);
            DiffOutcome::Value { abs, pct, verdict: verdict(d, abs), variation: variation(base.range, cmp.range, abs) }
        }
        (Avail::Unavailable(why), _) | (_, Avail::Unavailable(why)) => DiffOutcome::Unavailable(why.clone()),
    }
}

/// History events in the inclusive window [from, to] (seconds). Both ends are
/// included: a change recorded in the same second as a run is listed rather
/// than hidden. Applied changes and undos are separate events, oldest first.
pub fn changes_between(items: &[HistoryItem], from: u64, to: u64) -> Vec<ChangeEvent> {
    let (from, to) = (from.min(to), from.max(to));
    let inside = |t: u64| t >= from && t <= to;
    let one_line = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = Vec::new();
    for e in items {
        // A noticed change is listed when its window (since, timestamp] overlaps the runs' window.
        let listed = match e.since {
            Some(s) => e.timestamp >= from && s < to,
            None => inside(e.timestamp),
        };
        if listed {
            if let Some(n) = &e.note {
                out.push(ChangeEvent {
                    at: e.timestamp,
                    undone: false,
                    outside: true,
                    exact: e.since.is_none(),
                    name: one_line(&e.name),
                    detail: n.clone(),
                });
                continue;
            }
            let mut detail = format!("Original: {}", one_line(&e.original));
            if !e.new_value.trim().is_empty() {
                detail.push_str(&format!("; new: {}", one_line(&e.new_value)));
            }
            if let Some(s) = e.since {
                detail.push_str(&format!(
                    "; changed outside Warden, sometime between {} and {}",
                    crate::civil::local_stamp(s),
                    crate::civil::local_stamp(e.timestamp)
                ));
            }
            out.push(ChangeEvent {
                at: e.timestamp,
                undone: false,
                outside: e.since.is_some(),
                exact: e.since.is_none(),
                name: one_line(&e.name),
                detail,
            });
        }
        if let Some(r) = e.restored_at.filter(|r| inside(*r)) {
            out.push(ChangeEvent {
                at: r,
                undone: true,
                outside: false,
                exact: true,
                name: one_line(&e.name),
                detail: format!("Undone, back to: {}", one_line(&e.original)),
            });
        }
    }
    out.sort_by_key(|c| c.at);
    out
}

/// Pure: did History record a change (applied, undone or noticed) after the
/// run was captured and before its setup snapshot was taken? Then the
/// snapshot may describe the new setup, not the run's (backlog B1). Without
/// a capture time the snapshot is all Warden has, and is kept.
fn changed_after_capture(
    history: &[HistoryItem],
    captured_at: Option<u64>,
    ctx: &crate::bench::context::RunContext,
) -> bool {
    let Some(cap) = captured_at else { return false };
    // A snapshot taken before the capture describes it already.
    if ctx.recorded_at <= cap {
        return false;
    }
    // Strictly after the capture started: a change at the same second is
    // ambiguous and kept as before.
    !changes_between(history, cap + 1, ctx.recorded_at).is_empty()
}

/// Pure: the run's setup snapshot, if it describes the run: not stale, and
/// nothing in History changed between the capture and the import (
/// a "before" run imported after Warden's changes showed the new plan).
pub(super) fn own_setup<'a>(
    context: Option<&'a crate::bench::context::RunContext>,
    captured_at: Option<u64>,
    history: &[HistoryItem],
) -> Option<&'a crate::bench::context::RunContext> {
    context.filter(|c| !c.stale_for(captured_at) && !changed_after_capture(history, captured_at, c))
}

fn title_or_untitled(t: &str) -> String {
    if t.trim().is_empty() {
        "Untitled session".into()
    } else {
        t.trim().to_string()
    }
}

/// Unique display labels for session titles: an empty title becomes
/// "Untitled session" and duplicate titles get "(#n)" (1-based position).
pub fn unique_labels(titles: &[&str]) -> Vec<String> {
    let titles: Vec<String> = titles.iter().map(|t| title_or_untitled(t)).collect();
    titles
        .iter()
        .enumerate()
        .map(
            |(i, t)| {
                if titles.iter().filter(|x| *x == t).count() > 1 {
                    format!("{t} (#{})", i + 1)
                } else {
                    t.clone()
                }
            },
        )
        .collect()
}

fn quoted_list(labels: &[String], idx: &[usize]) -> String {
    idx.iter().map(|&i| format!("\"{}\"", labels[i])).collect::<Vec<_>>().join(", ")
}

fn push_unique(w: &mut Vec<Warning>, kind: WarningKind, text: String) {
    if !w.iter().any(|x| x.text == text) {
        w.push(Warning { kind, text });
    }
}

fn by_preference(kinds: impl IntoIterator<Item = MeasurementKind>) -> Vec<MeasurementKind> {
    let mut v: Vec<MeasurementKind> = kinds.into_iter().collect();
    v.sort_by_key(|k| k.preference());
    v.dedup();
    v
}

/// Compare `groups` of `runs` against group `baseline`. Every run must be in
/// exactly one group; at least two non-empty groups are needed.
pub fn compare(
    runs: &[RunInput],
    groups: &[GroupSpec],
    baseline: usize,
    history: &[HistoryItem],
) -> Result<Comparison, String> {
    if groups.len() < 2 {
        return Err("Choose at least two sessions (or two groups) to compare.".into());
    }
    if baseline >= groups.len() {
        return Err("Choose a baseline.".into());
    }
    if let Some(g) = groups.iter().find(|g| g.runs.is_empty()) {
        return Err(format!("The group \"{}\" has no sessions.", g.label));
    }
    let mut seen = vec![0usize; runs.len()];
    for g in groups {
        for &r in &g.runs {
            if r >= runs.len() {
                return Err("Internal error: unknown session in a group.".into());
            }
            seen[r] += 1;
        }
    }
    if seen.iter().any(|&n| n != 1) {
        return Err("Every session must be in exactly one group.".into());
    }

    let derived = unique_labels(&runs.iter().map(|r| r.title.as_str()).collect::<Vec<_>>());
    let given: Vec<&str> = runs.iter().map(|r| r.label.trim()).collect();
    let given_ok =
        given.iter().all(|l| !l.is_empty()) && given.iter().enumerate().all(|(i, l)| !given[..i].contains(l));
    let labels: Vec<String> = if given_ok { given.iter().map(|l| l.to_string()).collect() } else { derived };
    let mut warnings = Vec::new();

    // Kinds.
    let kinds: Vec<BTreeSet<MeasurementKind>> = runs.iter().map(|r| r.kinds()).collect();
    for (i, r) in runs.iter().enumerate() {
        for s in &r.series {
            if let (Some(k), Err(why)) = (s.kind, &s.metrics) {
                push_unique(
                    &mut warnings,
                    WarningKind::NoMetrics,
                    format!("{} in \"{}\" has no metrics ({why}), {W_NO_METRICS}", k.label(), labels[i]),
                );
            }
        }
    }
    let union: BTreeSet<MeasurementKind> = kinds.iter().flatten().copied().collect();
    let common = by_preference(union.iter().copied().filter(|k| kinds.iter().all(|s| s.contains(k))));
    let mut not_comparable = Vec::new();
    for k in by_preference(union.iter().copied().filter(|k| !common.contains(k))) {
        let present_in: Vec<usize> = (0..runs.len()).filter(|&i| kinds[i].contains(&k)).collect();
        let missing_in: Vec<usize> = (0..runs.len()).filter(|&i| !kinds[i].contains(&k)).collect();
        push_unique(
            &mut warnings,
            WarningKind::DifferentKind,
            format!(
                "{W_KIND} {} ({}) is only in {}, so it is listed as not comparable and is not compared.",
                k.label(),
                k.column(),
                quoted_list(&labels, &present_in)
            ),
        );
        not_comparable.push(NotComparable { kind: k, present_in, missing_in });
    }
    if common.is_empty() {
        warnings.insert(0, Warning { kind: WarningKind::NoCommonKind, text: W_NO_COMMON_KIND.into() });
    }

    // Source formats.
    let mut formats: Vec<SourceFormat> = Vec::new();
    for r in runs {
        if !formats.contains(&r.format) {
            formats.push(r.format);
        }
    }
    if formats.len() > 1 {
        let list = formats.iter().map(|f| f.label()).collect::<Vec<_>>().join(" vs ");
        warnings.push(Warning {
            kind: WarningKind::DifferentFormat,
            text: format!(
                "{W_FORMAT} {list}. Each tool measures and exports frame times in its own way, so a difference may \
                 come from the tool rather than from your system."
            ),
        });
    }

    // Application names (case-insensitive; Windows process names).
    let app_key = |r: &RunInput| r.application.as_deref().map(|a| a.trim().to_lowercase()).unwrap_or_default();
    let mut apps: Vec<String> = Vec::new();
    let mut app_shown: Vec<String> = Vec::new();
    for r in runs {
        let k = app_key(r);
        if !apps.contains(&k) {
            apps.push(k);
            app_shown.push(match r.application.as_deref().map(str::trim) {
                Some(a) if !a.is_empty() => format!("\"{a}\""),
                _ => "not recorded".into(),
            });
        }
    }
    if apps.len() > 1 {
        warnings.push(Warning {
            kind: WarningKind::DifferentApplication,
            text: format!("{W_APP} {}. These captures may not be of the same game or scene.", app_shown.join(" vs ")),
        });
    }

    // Durations: the first shared kind, else each run's preferred series.
    let durations: Vec<Option<f64>> = runs
        .iter()
        .map(|r| {
            let k = common.first().copied().or_else(|| by_preference(r.kinds()).first().copied())?;
            r.metrics_of(k).map(|m| m.duration_s)
        })
        .collect();
    let known: Vec<(usize, f64)> = durations.iter().enumerate().filter_map(|(i, d)| d.map(|d| (i, d))).collect();
    if let (Some(lo), Some(hi)) = (
        known.iter().copied().min_by(|a, b| a.1.total_cmp(&b.1)),
        known.iter().copied().max_by(|a, b| a.1.total_cmp(&b.1)),
    ) {
        if hi.1 > lo.1 * DURATION_FACTOR {
            warnings.push(Warning {
                kind: WarningKind::Duration,
                text: format!(
                    "{W_DURATION} \"{}\" ran {:.2} s and \"{}\" ran {:.2} s. Runs of different length can cover \
                     different scenes and loads.",
                    labels[lo.0], lo.1, labels[hi.0], hi.1
                ),
            });
        }
    }

    // Possible shader warm-up runs (0.8).
    for (i, r) in runs.iter().enumerate() {
        if let Some(w) = &r.warmup {
            warnings.push(Warning {
                kind: WarningKind::WarmUp,
                text: format!(
                    "{W_WARMUP} \"{}\" may include shader compilation: {}. Compare runs recorded after one warm-up \
                     run.",
                    labels[i],
                    w.text()
                ),
            });
        }
    }

    // Most capture tools never say it: only a mix is worth a warning.
    if runs.iter().any(|r| r.no_frame_types) && runs.iter().any(|r| !r.no_frame_types) {
        warnings.push(Warning { kind: WarningKind::FrameTypes, text: NO_FRAME_TYPES_SOME.into() });
    }

    // Tables.
    let members: Vec<Vec<&RunInput>> = groups.iter().map(|g| g.runs.iter().map(|&i| &runs[i]).collect()).collect();
    let mut tables = Vec::new();
    // (kind, group, reason) -> metric names, for one warning per combination.
    let mut unavailable: Vec<(MeasurementKind, usize, String, Vec<&'static str>)> = Vec::new();
    for &kind in &common {
        let mut rows = Vec::new();
        for d in &METRICS {
            let values: Vec<GroupValue> = members.iter().map(|m| group_value(m, kind, d)).collect();
            let mut diffs = Vec::new();
            for (g, v) in values.iter().enumerate() {
                if g == baseline {
                    continue;
                }
                let out = diff(d, &values[baseline], v);
                if let DiffOutcome::Unavailable(_) = &out {
                    for side in [baseline, g] {
                        if let Avail::Unavailable(why) = &values[side].value {
                            match unavailable.iter_mut().find(|u| u.0 == kind && u.1 == side && u.2 == *why) {
                                Some(u) if !u.3.contains(&d.name) => u.3.push(d.name),
                                Some(_) => {}
                                None => unavailable.push((kind, side, why.clone(), vec![d.name])),
                            }
                        }
                    }
                }
                diffs.push((g, out));
            }
            rows.push(MetricRow { metric: d.id, values, diffs });
        }
        tables.push(KindTable { kind, rows });
    }
    for (kind, side, why, names) in unavailable {
        let verb = if names.len() == 1 { "is" } else { "are" };
        warnings.push(Warning {
            kind: WarningKind::Unavailable,
            text: format!(
                "{} · {} {verb} unavailable for \"{}\": {why}. {W_UNAVAILABLE}",
                and_list(&names),
                kind.label(),
                groups[side].label
            ),
        });
    }

    // Per-run values (side by side).
    let mut run_values = Vec::new();
    for (i, r) in runs.iter().enumerate() {
        for k in by_preference(kinds[i].iter().copied()) {
            if let Some(m) = r.metrics_of(k) {
                run_values.push(RunValues {
                    run: i,
                    kind: k,
                    frames: m.frames,
                    duration_s: m.duration_s,
                    values: METRICS.iter().map(|d| (d.get)(m)).collect(),
                });
            }
        }
    }

    // Noise notes.
    let mut notes = Vec::new();
    let sizes: Vec<usize> = groups.iter().map(|g| g.runs.len()).collect();
    if sizes.iter().all(|&n| n == 1) {
        notes.push(NOTE_SINGLE_RUN);
    } else if sizes.iter().any(|&n| n < MIN_RUNS_FOR_RANGE) {
        notes.push(NOTE_FEW_RUNS);
    } else {
        notes.push(NOTE_RANGES);
    }
    let noisy = tables.iter().flat_map(|t| &t.rows).any(|r| {
        matches!(r.metric, MetricId::AvgFps | MetricId::Slowest1PctFps | MetricId::P99Fps)
            && r.values.iter().any(|v| v.cv_pct.is_some_and(|c| c > HIGH_CV_PCT))
    });
    if noisy {
        notes.push(NOTE_HIGH_VARIANCE);
    }
    notes.push(NOTE_NO_STATS);

    // Configuration association.
    let mut changes = Vec::new();
    for (g, spec) in groups.iter().enumerate() {
        if g == baseline {
            continue;
        }
        let base = &groups[baseline].runs;
        let span = |idx: &[usize]| {
            let t = idx.iter().map(|&i| runs[i].time());
            (t.clone().min().unwrap_or(0), t.max().unwrap_or(0))
        };
        let (b_lo, b_hi) = span(base);
        let (c_lo, c_hi) = span(&spec.runs);
        // From the last run of the earlier group to the first run of the later
        // one; if the groups' runs interleave, the whole span of both.
        let (from, to, reversed, interleaved) = if c_lo >= b_hi {
            (b_hi, c_lo, false, false)
        } else if b_lo >= c_hi {
            (c_hi, b_lo, true, false)
        } else {
            (b_lo.min(c_lo), b_hi.max(c_hi), false, true)
        };
        let uses_import_time = base.iter().chain(&spec.runs).any(|&i| runs[i].captured_at.is_none());
        let usable = |idx: &[usize]| -> Vec<&crate::bench::context::RunContext> {
            idx.iter().filter_map(|&i| own_setup(runs[i].context.as_ref(), runs[i].captured_at, history)).collect()
        };
        let (b_ctx, c_ctx) = (usable(base), usable(&spec.runs));
        let setup_partial = b_ctx.len() + c_ctx.len() < base.len() + spec.runs.len();
        let events = changes_between(history, from, to);
        let mut within = changes_between(history, b_lo, b_hi);
        within.extend(changes_between(history, c_lo, c_hi));
        within.retain(|e| !events.contains(e));
        changes.push(PairChanges {
            group: g,
            from,
            to,
            uses_import_time,
            reversed,
            interleaved,
            events,
            within,
            setup: crate::bench::context::differences(&b_ctx, &c_ctx),
            setup_partial,
        });
    }

    let runs_info = runs
        .iter()
        .zip(&labels)
        .map(|(r, l)| RunInfo {
            id: r.id,
            label: l.clone(),
            game: r.game.clone(),
            notes: r.notes.clone(),
            application: r.application.clone(),
            format: r.format,
            imported_at: r.imported_at,
            captured_at: r.captured_at,
        })
        .collect();
    Ok(Comparison {
        runs: runs_info,
        groups: groups.iter().map(|g| GroupInfo { label: g.label.clone(), runs: g.runs.clone() }).collect(),
        baseline,
        common_kinds: common,
        not_comparable,
        warnings,
        notes,
        tables,
        run_values,
        changes,
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bench::model::MeasurementKind::{DisplayInterval, PmFrameTime, PresentInterval};

    /// A run whose series are given as (kind, frame time ms, frame count).
    pub(crate) fn run(
        title: &str,
        app: &str,
        format: SourceFormat,
        series: &[(MeasurementKind, f64, usize)],
    ) -> RunInput {
        RunInput {
            id: Uuid::new_v4().unwrap(),
            title: title.into(),
            label: String::new(),
            game: String::new(),
            notes: String::new(),
            application: Some(app.into()),
            format,
            imported_at: 1_000,
            captured_at: None,
            context: None,
            warmup: None,
            no_frame_types: false,
            series: series
                .iter()
                .map(|&(k, ms, n)| SeriesInput {
                    kind: Some(k),
                    metrics: metrics::analyze(&vec![ms; n], Some(k)).map(|a| a.metrics),
                })
                .collect(),
        }
    }

    pub(crate) fn singles(n: usize) -> Vec<GroupSpec> {
        (0..n).map(|i| GroupSpec { label: format!("G{i}"), runs: vec![i] }).collect()
    }

    fn pm2(title: &str, ms: f64) -> RunInput {
        run(title, "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, ms, 2000), (DisplayInterval, ms, 2000)])
    }

    fn row(c: &Comparison, kind: MeasurementKind, id: MetricId) -> &MetricRow {
        c.tables.iter().find(|t| t.kind == kind).unwrap().rows.iter().find(|r| r.metric == id).unwrap()
    }

    fn has(c: &Comparison, k: WarningKind) -> bool {
        c.warnings.iter().any(|w| w.kind == k)
    }

    #[test]
    fn same_kind_compares_every_metric() {
        // 10 ms -> 100 FPS baseline, 8 ms -> 125 FPS; both 20 s and 0.1% metrics available.
        let mk = |t: &str, ms: f64, n: usize| {
            run(t, "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, ms, n), (DisplayInterval, ms, n)])
        };
        let runs = vec![mk("Before", 10.0, 10_000), mk("After", 8.0, 12_500)];
        let c = compare(&runs, &singles(2), 0, &[]).unwrap();
        assert!(c.has_differences());
        assert_eq!(c.common_kinds, vec![PresentInterval, DisplayInterval]);
        assert!(c.not_comparable.is_empty());
        assert!(!has(&c, WarningKind::NoCommonKind) && !has(&c, WarningKind::DifferentKind));
        assert!(!has(&c, WarningKind::DifferentFormat) && !has(&c, WarningKind::DifferentApplication));
        assert!(c.warnings.is_empty(), "{:?}", c.warnings);
        let r = row(&c, PresentInterval, MetricId::AvgFps);
        match &r.diffs[0].1 {
            DiffOutcome::Value { abs, pct, verdict, variation } => {
                assert!((abs - 25.0).abs() < 1e-9);
                assert!((pct.unwrap() - 25.0).abs() < 1e-9);
                assert_eq!(*verdict, Verdict::Better);
                assert_eq!(*variation, Variation::NotEstimated);
            }
            other => panic!("{other:?}"),
        }
        let r = row(&c, PresentInterval, MetricId::AvgMs);
        match &r.diffs[0].1 {
            DiffOutcome::Value { abs, pct, verdict, .. } => {
                assert!((abs + 2.0).abs() < 1e-9);
                assert!((pct.unwrap() + 20.0).abs() < 1e-9);
                assert_eq!(*verdict, Verdict::Better, "lower frame time is better");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(c.tables[0].rows.len(), METRICS.len());
    }

    #[test]
    fn mixed_kinds_show_no_differences_and_warn() {
        let a = run("A", "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 2000)]);
        let b = run("B", "Game.exe", SourceFormat::PresentMon2, &[(DisplayInterval, 8.0, 2000)]);
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        assert!(!c.has_differences());
        assert!(c.tables.is_empty(), "no difference values at all");
        assert_eq!(c.warnings[0].kind, WarningKind::NoCommonKind);
        assert_eq!(c.warnings[0].text, W_NO_COMMON_KIND);
        assert!(has(&c, WarningKind::DifferentKind));
        // Side by side: both runs' values are still shown.
        assert_eq!(c.run_values.len(), 2);
        assert_eq!(c.run_values[0].kind, PresentInterval);
        assert_eq!(c.run_values[1].kind, DisplayInterval);
        assert_eq!(c.not_comparable.len(), 2);
    }

    #[test]
    fn partial_overlap_compares_only_shared_kinds() {
        let a = run(
            "A",
            "Game.exe",
            SourceFormat::PresentMon2,
            &[(PresentInterval, 10.0, 2000), (DisplayInterval, 10.0, 2000), (PmFrameTime, 9.0, 2000)],
        );
        let b = run("B", "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, 9.0, 2000)]);
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        assert_eq!(c.common_kinds, vec![PresentInterval]);
        assert_eq!(c.tables.len(), 1);
        let nc: Vec<MeasurementKind> = c.not_comparable.iter().map(|n| n.kind).collect();
        assert_eq!(nc, vec![PmFrameTime, DisplayInterval], "preference order");
        assert_eq!(c.not_comparable[0].present_in, vec![0]);
        assert_eq!(c.not_comparable[0].missing_in, vec![1]);
        let kw: Vec<&Warning> = c.warnings.iter().filter(|w| w.kind == WarningKind::DifferentKind).collect();
        assert_eq!(kw.len(), 2);
        assert!(kw.iter().all(|w| w.text.starts_with(W_KIND)));
        assert!(kw[1].text.contains("display interval (MsBetweenDisplayChange) is only in \"A\""), "{}", kw[1].text);
        assert!(!has(&c, WarningKind::NoCommonKind));
    }

    #[test]
    fn noisy_runs_ask_for_more_runs() {
        // Before: 90, 100, 115 FPS (about 12% run-to-run); After: steady.
        let fps = [90.0, 100.0, 115.0, 104.0, 105.0, 104.5];
        let runs: Vec<RunInput> = fps.iter().enumerate().map(|(i, f)| pm2(&format!("r{i}"), 1000.0 / f)).collect();
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1, 2] },
            GroupSpec { label: "After".into(), runs: vec![3, 4, 5] },
        ];
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        assert!(c.notes.contains(&NOTE_HIGH_VARIANCE));
        // Fewer than 3 runs: variation isn't estimated, so the note can't apply.
        let few: Vec<RunInput> = [0, 2, 3].iter().map(|&i| runs[i].clone()).collect();
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1] },
            GroupSpec { label: "After".into(), runs: vec![2] },
        ];
        let c = compare(&few, &groups, 0, &[]).unwrap();
        assert!(!c.notes.contains(&NOTE_HIGH_VARIANCE));
        assert!(c.notes.contains(&NOTE_FEW_RUNS));
    }

    #[test]
    fn repeat_runs_show_ranges_and_label_overlap() {
        // Before: 100, 104, 110 FPS; After: 102, 108, 112 FPS (frame time = 1000 / FPS).
        let fps = [100.0, 104.0, 110.0, 102.0, 108.0, 112.0];
        let runs: Vec<RunInput> = fps.iter().enumerate().map(|(i, f)| pm2(&format!("r{i}"), 1000.0 / f)).collect();
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1, 2] },
            GroupSpec { label: "After".into(), runs: vec![3, 4, 5] },
        ];
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        assert!(c.notes.contains(&NOTE_RANGES));
        assert!(!c.notes.contains(&NOTE_SINGLE_RUN));
        assert!(!c.notes.contains(&NOTE_HIGH_VARIANCE), "about 4.8% run-to-run is not flagged");
        let r = row(&c, PresentInterval, MetricId::AvgFps);
        let (b, a) = (&r.values[0], &r.values[1]);
        let close = |x: f64, y: f64| (x - y).abs() < 1e-6;
        let (b0, b1) = b.range.unwrap();
        let (a0, a1) = a.range.unwrap();
        assert!(close(b0, 100.0) && close(b1, 110.0) && close(a0, 102.0) && close(a1, 112.0));
        assert!(close(b.value.value().unwrap(), 314.0 / 3.0));
        // Overlap = [102, 110] = 8; mean difference = 8/3 < 8.
        match &r.diffs[0].1 {
            DiffOutcome::Value { abs, variation, .. } => {
                assert!(close(*abs, 8.0 / 3.0));
                assert_eq!(*variation, Variation::Within);
            }
            other => panic!("{other:?}"),
        }
        // Rule boundaries.
        assert_eq!(variation(Some((100.0, 110.0)), Some((102.0, 112.0)), 7.99), Variation::Within);
        assert_eq!(variation(Some((100.0, 110.0)), Some((102.0, 112.0)), 8.0), Variation::Overlap);
        assert_eq!(variation(Some((100.0, 110.0)), Some((102.0, 112.0)), -8.5), Variation::Overlap);
        assert_eq!(variation(Some((100.0, 101.0)), Some((105.0, 106.0)), 5.0), Variation::Separate);
        assert_eq!(variation(None, Some((1.0, 2.0)), 0.1), Variation::NotEstimated);
        // Separate ranges in real data.
        let fps = [100.0, 101.0, 102.0, 120.0, 121.0, 122.0];
        let runs: Vec<RunInput> = fps.iter().enumerate().map(|(i, f)| pm2(&format!("r{i}"), 1000.0 / f)).collect();
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        match &row(&c, PresentInterval, MetricId::AvgFps).diffs[0].1 {
            DiffOutcome::Value { variation, verdict, .. } => {
                assert_eq!(*variation, Variation::Separate);
                assert_eq!(*verdict, Verdict::Better);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn single_and_few_run_wording() {
        let c = compare(&[pm2("a", 10.0), pm2("b", 9.0)], &singles(2), 0, &[]).unwrap();
        assert!(c.notes.contains(&NOTE_SINGLE_RUN));
        assert!(c.notes.contains(&NOTE_NO_STATS));
        assert_eq!(NOTE_SINGLE_RUN, "noise can't be estimated from one run each. Repeat each test 3+ times");
        assert!(row(&c, PresentInterval, MetricId::AvgFps).values.iter().all(|v| v.range.is_none()));
        // 2 vs 3 runs: no ranges, the few-runs note.
        let runs: Vec<RunInput> = (0..5).map(|i| pm2(&format!("r{i}"), 10.0 + i as f64)).collect();
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1] },
            GroupSpec { label: "After".into(), runs: vec![2, 3, 4] },
        ];
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        assert!(c.notes.contains(&NOTE_FEW_RUNS));
        let r = row(&c, PresentInterval, MetricId::AvgFps);
        assert!(r.values[0].range.is_none() && r.values[1].range.is_some());
        assert!(matches!(r.diffs[0].1, DiffOutcome::Value { variation: Variation::NotEstimated, .. }));
        // No statistical claims anywhere in the fixed wording.
        for s in [
            NOTE_SINGLE_RUN,
            NOTE_FEW_RUNS,
            NOTE_RANGES,
            NOTE_HIGH_VARIANCE,
            WITHIN_VARIATION,
            RANGES_OVERLAP,
            RANGES_SEPARATE,
        ] {
            assert!(!s.contains("p-value") && !s.contains("significan"), "{s}");
        }
    }

    #[test]
    fn direction_of_every_metric() {
        for d in &METRICS {
            // The direction follows from the unit: more FPS is better, more ms is worse.
            let want = match d.unit {
                Unit::Fps => Direction::HigherIsBetter,
                Unit::Ms => Direction::LowerIsBetter,
            };
            assert_eq!(d.direction, want, "{}", d.name);
            let up = verdict(d, 1.0);
            let down = verdict(d, -1.0);
            match d.direction {
                Direction::HigherIsBetter => assert_eq!((up, down), (Verdict::Better, Verdict::Worse), "{}", d.name),
                Direction::LowerIsBetter => assert_eq!((up, down), (Verdict::Worse, Verdict::Better), "{}", d.name),
            }
            assert_eq!(verdict(d, 0.0), Verdict::NoChange);
            assert_eq!(verdict(d, d.unit.half_step() * 0.99), Verdict::NoChange, "rounds to 0 on screen");
            assert!(std::ptr::eq(def(d.id), d));
        }
        // End to end: faster run (lower ms) is better on every metric.
        let slow = run("slow", "G.exe", SourceFormat::CapFrameX, &[(PresentInterval, 10.0, 12_000)]);
        let fast = run("fast", "G.exe", SourceFormat::CapFrameX, &[(PresentInterval, 5.0, 24_000)]);
        let c = compare(&[slow, fast], &singles(2), 0, &[]).unwrap();
        for r in &c.tables[0].rows {
            match (&r.metric, &r.diffs[0].1) {
                // Constant frame times: no variation in either run.
                (MetricId::StdDevMs | MetricId::MeanAbsDeltaMs, DiffOutcome::Value { verdict, .. }) => {
                    assert_eq!(*verdict, Verdict::NoChange)
                }
                (m, DiffOutcome::Value { verdict, .. }) => assert_eq!(*verdict, Verdict::Better, "{m:?}"),
                (m, other) => panic!("{m:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn unavailable_on_one_side_is_never_a_difference() {
        // 3,000 frames: 0.1% metrics unavailable; 12,000 frames: available.
        let a = run("short", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 3_000)]);
        let b = run("long", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 12_000)]);
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        for id in [MetricId::P999Fps, MetricId::Slowest01PctFps, MetricId::P999Ms] {
            let r = row(&c, PresentInterval, id);
            assert!(matches!(&r.values[0].value, Avail::Unavailable(w) if w == "needs ≥ 10,000 frames, has 3,000"));
            assert!(r.values[1].value.value().is_some());
            assert_eq!(r.diffs[0].1, DiffOutcome::Unavailable("needs ≥ 10,000 frames, has 3,000".into()));
        }
        let uw: Vec<&Warning> = c.warnings.iter().filter(|w| w.kind == WarningKind::Unavailable).collect();
        assert_eq!(uw.len(), 1, "one warning per kind, side and reason");
        assert_eq!(
            uw[0].text,
            format!(
                "P99.9 frame time, P99.9 FPS and Slowest 0.1% avg FPS · present interval are unavailable for \"G0\": \
                 needs ≥ 10,000 frames, has 3,000. {W_UNAVAILABLE}"
            )
        );
        assert_eq!(and_list(&["a"]), "a");
        assert_eq!(and_list(&["a", "b"]), "a and b");
        // Durations 30 s vs 120 s also warn.
        assert!(has(&c, WarningKind::Duration));
        // In a group, one unavailable run makes the whole group value unavailable.
        let runs = vec![
            pm2("x", 10.0),
            run("y", "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 500)]),
            pm2("z", 10.0),
        ];
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1] },
            GroupSpec { label: "After".into(), runs: vec![2] },
        ];
        let c = compare(&runs, &groups, 0, &[]).unwrap();
        let r = row(&c, PresentInterval, MetricId::P99Fps);
        assert_eq!(
            r.values[0].value,
            Avail::Unavailable("unavailable in 1 of 2 runs (needs ≥ 1,000 frames, has 500)".into())
        );
        assert!(matches!(r.diffs[0].1, DiffOutcome::Unavailable(_)));
    }

    #[test]
    fn duration_warning_above_twenty_percent_only() {
        // 1,000 frames of 100 ms = 100 s; 1,200 frames = exactly 120 s (+20 %): no warning.
        let mk = |n: usize| run("r", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 100.0, n)]);
        let c = compare(&[mk(1000), mk(1200)], &singles(2), 0, &[]).unwrap();
        assert!(!has(&c, WarningKind::Duration), "{:?}", c.warnings);
        let c = compare(&[mk(1000), mk(1201)], &singles(2), 0, &[]).unwrap();
        let w = c.warnings.iter().find(|w| w.kind == WarningKind::Duration).unwrap();
        assert!(w.text.starts_with(W_DURATION));
        assert!(w.text.contains("\"r (#1)\" ran 100.00 s and \"r (#2)\" ran 120.10 s"), "{}", w.text);
        // Shorter run as the compared side warns too.
        let c = compare(&[mk(1300), mk(1000)], &singles(2), 0, &[]).unwrap();
        assert!(has(&c, WarningKind::Duration));
    }

    #[test]
    fn different_app_and_format_warnings() {
        let a = run("a", "Game.exe", SourceFormat::PresentMon1, &[(PresentInterval, 10.0, 2000)]);
        let b = run("b", "game.EXE", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 2000)]);
        let c = compare(&[a.clone(), b], &singles(2), 0, &[]).unwrap();
        assert!(!has(&c, WarningKind::DifferentApplication), "process names compare case-insensitively");
        let w = c.warnings.iter().find(|w| w.kind == WarningKind::DifferentFormat).unwrap();
        assert!(w.text.starts_with(W_FORMAT));
        assert!(w.text.contains("PresentMon 1.x CSV vs PresentMon 2.x CSV"), "{}", w.text);
        let d = run("d", "Other.exe", SourceFormat::CapFrameX, &[(PresentInterval, 10.0, 2000)]);
        let mut e = run("e", "", SourceFormat::PresentMon1, &[(PresentInterval, 10.0, 2000)]);
        e.application = None;
        let c = compare(&[a, d, e], &singles(3), 0, &[]).unwrap();
        let w = c.warnings.iter().find(|w| w.kind == WarningKind::DifferentApplication).unwrap();
        assert!(w.text.starts_with(W_APP));
        assert!(w.text.contains("\"Game.exe\" vs \"Other.exe\" vs not recorded"), "{}", w.text);
        assert!(c.warnings.iter().any(|w| w.text.contains("PresentMon 1.x CSV vs CapFrameX CSV")));
        // Same app and format: neither warning.
        let c = compare(&[pm2("x", 10.0), pm2("y", 10.0)], &singles(2), 0, &[]).unwrap();
        assert!(!has(&c, WarningKind::DifferentApplication) && !has(&c, WarningKind::DifferentFormat));
    }

    fn item(at: u64, restored: Option<u64>, name: &str) -> HistoryItem {
        HistoryItem {
            timestamp: at,
            restored_at: restored,
            name: name.into(),
            original: "On".into(),
            new_value: "Off".into(),
            since: None,
            note: None,
        }
    }

    #[test]
    fn history_window_boundaries_and_wording() {
        let items = vec![
            item(99, None, "before window"),
            item(100, None, "at start"),
            item(150, Some(180), "inside, undone inside"),
            item(50, Some(200), "undone at end"),
            item(200, None, "at end"),
            item(201, None, "after window"),
            item(120, Some(300), "applied inside, undone after"),
        ];
        let ev = changes_between(&items, 100, 200);
        let got: Vec<(u64, bool, &str)> = ev.iter().map(|e| (e.at, e.undone, e.name.as_str())).collect();
        assert_eq!(
            got,
            vec![
                (100, false, "at start"),
                (120, false, "applied inside, undone after"),
                (150, false, "inside, undone inside"),
                (180, true, "inside, undone inside"),
                (200, true, "undone at end"),
                (200, false, "at end"),
            ]
        );
        assert_eq!(ev[0].detail, "Original: On; new: Off");
        assert_eq!(ev[3].detail, "Undone, back to: On");
        // Reversed bounds give the same window.
        assert_eq!(changes_between(&items, 200, 100), ev);
        // Noticed driver change: listed when (since, timestamp] overlaps the window.
        let drv = |since: u64, at: u64| HistoryItem {
            timestamp: at,
            restored_at: None,
            name: "Graphics driver: X changed".into(),
            original: "1.0".into(),
            new_value: "2.0".into(),
            since: Some(since),
            note: None,
        };
        assert_eq!(changes_between(&[drv(50, 150)], 100, 200).len(), 1, "noticed inside");
        assert_eq!(changes_between(&[drv(50, 300)], 100, 200).len(), 1, "window spans the runs");
        assert!(changes_between(&[drv(10, 90)], 100, 200).is_empty(), "noticed before the first run");
        assert!(changes_between(&[drv(200, 300)], 100, 200).is_empty(), "old version still seen at the last run");
        assert!(changes_between(&[drv(50, 150)], 100, 200)[0].detail.contains("changed outside Warden"));
        let upd = crate::probe::winhealth::UpdateResult {
            title: "2026-12 Cumulative Update (KB5099999)".into(),
            installed: true,
            error: None,
            time: "1970-01-01T00:02:30Z".into(),
        };
        let u = HistoryItem::from_update(&upd).unwrap();
        let ev = changes_between(std::slice::from_ref(&u), 100, 200);
        assert_eq!(ev.len(), 1);
        assert!(ev[0].name.contains("KB5099999") && ev[0].detail.contains("event log"), "{:?}", ev[0]);
        assert!(changes_between(&[u], 151, 200).is_empty());
        let defs = crate::probe::winhealth::UpdateResult {
            title: "Security Intelligence Update for Microsoft Defender Antivirus - KB2267602 (Version 1.465.70.0)"
                .into(),
            ..upd
        };
        assert!(HistoryItem::from_update(&defs).is_none(), "signature updates are noise");
        assert!(changes_between(&items, 202, 299).is_empty());

        // Setup differences: from snapshots that describe their run.
        {
            use crate::bench::context::RunContext;
            let snap = |plan: &str, at: u64| RunContext {
                recorded_at: at,
                power_plan: Some(plan.into()),
                ..Default::default()
            };
            let mut a = pm2("a", 10.0);
            let mut b = pm2("b", 10.0);
            a.context = Some(snap("Balanced", 100_000));
            b.context = Some(snap("High performance", 100_000));
            let c = compare(&[a.clone(), b.clone()], &singles(2), 0, &[]).unwrap();
            assert_eq!(c.changes[0].setup.len(), 1);
            assert_eq!(c.changes[0].setup[0].compared, "High performance");
            assert!(!c.changes[0].setup_partial);
            // Recorded long after capture: not used, and the pair is marked partial.
            let mut late = b.clone();
            late.captured_at = Some(100_000 - crate::bench::context::STALE_AFTER_SECS - 10);
            let c = compare(&[a.clone(), late], &singles(2), 0, &[]).unwrap();
            assert!(c.changes[0].setup.is_empty() && c.changes[0].setup_partial);

            // Backlog B1: captured at T, a Warden change at T + 5 min, imported
            // at T + 9 min. The snapshot shows the new setup, so it isn't used.
            let t = 100_000 - 9 * 60;
            let mut before = a.clone();
            before.captured_at = Some(t);
            before.context = Some(snap("Ultimate Performance", 100_000));
            let mut after = b.clone();
            after.captured_at = Some(100_000 - 60);
            after.context = Some(snap("Ultimate Performance", 100_000));
            let plan = HistoryItem {
                timestamp: t + 5 * 60,
                restored_at: None,
                name: "High-performance power plan".into(),
                original: "Balanced".into(),
                new_value: "Ultimate Performance".into(),
                since: None,
                note: None,
            };
            let c = compare(&[before.clone(), after.clone()], &singles(2), 0, std::slice::from_ref(&plan)).unwrap();
            assert!(c.changes[0].setup_partial, "the before run's snapshot isn't its own");
            assert!(c.changes[0].setup.is_empty());
            // No change in between: the snapshot is kept.
            let c = compare(&[before, after], &singles(2), 0, &[]).unwrap();
            assert!(!c.changes[0].setup_partial);
        }

        // Through compare(): baseline = latest Before run, compared = earliest After run.
        let mut runs: Vec<RunInput> = (0..4).map(|i| pm2(&format!("r{i}"), 10.0)).collect();
        for (r, t) in runs.iter_mut().zip([90, 100, 200, 400]) {
            r.imported_at = t;
        }
        runs[1].captured_at = Some(100);
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1] },
            GroupSpec { label: "After".into(), runs: vec![2, 3] },
        ];
        let c = compare(&runs, &groups, 0, &items).unwrap();
        let p = &c.changes[0];
        assert_eq!((p.group, p.from, p.to, p.reversed), (1, 100, 200, false));
        assert!(p.uses_import_time, "run 0, 2 and 3 have no capture time");
        assert_eq!(p.events.len(), 6);
        assert!(!p.interleaved);
        // Baseline (runs at 200, 400) recorded after the compared group (90, 100).
        let c = compare(&runs, &[groups[1].clone(), groups[0].clone()], 0, &items).unwrap();
        assert!(c.changes[0].reversed);
        assert_eq!((c.changes[0].from, c.changes[0].to), (100, 200));
        // Interleaved groups: the whole span.
        let mixed = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 2] },
            GroupSpec { label: "After".into(), runs: vec![1, 3] },
        ];
        let c = compare(&runs, &mixed, 0, &items).unwrap();
        assert!(c.changes[0].interleaved && !c.changes[0].reversed);
        assert_eq!((c.changes[0].from, c.changes[0].to), (90, 400));
        // Fixed wording.
        assert_eq!(CHANGES_HEADING, "Changes Warden recorded between these runs");
        assert!(CHANGES_CAVEAT.contains("association, not causation"));
        for w in ["Game patches", "background apps", "invisible to Warden", "Driver changes"] {
            assert!(CHANGES_CAVEAT.contains(w), "{w}");
        }
    }

    #[test]
    fn metric_order_mirrors_the_benchmarks_page() {
        // Mirrors the row order of `metrics_card` in src/ui/pages/bench.rs
        // (after Frames and Duration, which are shown per run here).
        let names: Vec<&str> = METRICS.iter().map(|d| d.name).collect();
        assert_eq!(
            names,
            vec![
                "Average FPS",
                "Average frame time",
                "Median frame time",
                "P99 frame time",
                "P99 FPS",
                "Slowest 1% avg FPS",
                "P99.9 frame time",
                "P99.9 FPS",
                "Slowest 0.1% avg FPS",
                "Standard deviation",
                "Mean frame-to-frame change",
            ]
        );
    }

    #[test]
    fn caller_labels_are_used_when_unique() {
        let mut runs = vec![pm2("Same", 10.0), pm2("Same", 10.0)];
        // Derived from the compared runs only.
        let c = compare(&runs, &singles(2), 0, &[]).unwrap();
        assert_eq!((c.runs[0].label.as_str(), c.runs[1].label.as_str()), ("Same (#1)", "Same (#2)"));
        // Labels from the full session list win.
        runs[0].label = "Same (#2)".into();
        runs[1].label = "Same (#5)".into();
        let c = compare(&runs, &singles(2), 0, &[]).unwrap();
        assert_eq!((c.runs[0].label.as_str(), c.runs[1].label.as_str()), ("Same (#2)", "Same (#5)"));
        // Duplicate or missing labels fall back to derived ones.
        runs[1].label = "Same (#2)".into();
        let c = compare(&runs, &singles(2), 0, &[]).unwrap();
        assert_eq!(c.runs[1].label, "Same (#2)");
        assert_eq!(c.runs[0].label, "Same (#1)");
    }

    #[test]
    fn zero_baseline_has_no_percentage() {
        // Constant frames: standard deviation exactly 0; alternating 10/20 ms: 5 ms.
        let flat = run("flat", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 15.0, 2000)]);
        let mut wobbly = flat.clone();
        wobbly.title = "wobbly".into();
        let frames: Vec<f64> = (0..2000).map(|i| if i % 2 == 0 { 10.0 } else { 20.0 }).collect();
        wobbly.series[0].metrics = metrics::analyze(&frames, Some(PresentInterval)).map(|a| a.metrics);
        let c = compare(&[flat, wobbly], &singles(2), 0, &[]).unwrap();
        match &row(&c, PresentInterval, MetricId::StdDevMs).diffs[0].1 {
            DiffOutcome::Value { abs, pct, verdict, .. } => {
                assert!((abs - 5.0).abs() < 1e-9);
                assert_eq!(*pct, None, "baseline is exactly 0");
                assert_eq!(*verdict, Verdict::Worse);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn window_notes_are_hedged() {
        let p = |from: u64, to: u64, import: bool| PairChanges {
            group: 1,
            from,
            to,
            uses_import_time: import,
            reversed: false,
            interleaved: false,
            events: Vec::new(),
            within: Vec::new(),
            setup: Vec::new(),
            setup_partial: false,
        };
        // Import times: hedged empty text, import note, short-window note under 60 s.
        let w = p(100, 159, true);
        assert_eq!(w.length_secs(), 59);
        assert_eq!(w.empty_text(), CHANGES_NONE_IMPORT);
        assert_eq!(w.notes(), vec![CHANGES_IMPORT_TIME, CHANGES_SHORT_IMPORT]);
        assert_eq!(p(100, 160, true).notes(), vec![CHANGES_IMPORT_TIME], "exactly 60 s is not short");
        // Capture times: still hedged, never "no changes" as fact.
        let w = p(100, 100, false);
        assert_eq!(w.empty_text(), CHANGES_NONE);
        assert_eq!(w.notes(), vec![CHANGES_SHORT]);
        assert!(p(0, 3600, false).notes().is_empty());
        for s in [CHANGES_NONE, CHANGES_NONE_IMPORT] {
            assert!(!s.contains("Warden recorded no changes"), "{s}");
        }
        assert!(CHANGES_HISTORY_LIMITS.contains("not proof that nothing changed"));
        assert!(CHANGES_HISTORY_LIMITS.contains("2,000"));
        assert_eq!(fmt_span(59), "59 s");
        assert_eq!(fmt_span(125), "2 min 5 s");
        assert_eq!(fmt_span(3 * 3600 + 240), "3 h 4 min");
        assert_eq!(fmt_span(2 * 86_400 + 5 * 3600), "2 d 5 h");
    }

    #[test]
    fn invalid_requests_are_rejected() {
        let runs = vec![pm2("a", 10.0), pm2("b", 10.0)];
        assert!(compare(&runs, &singles(1), 0, &[]).is_err());
        assert!(compare(&runs, &singles(2), 2, &[]).is_err());
        let overlap =
            vec![GroupSpec { label: "x".into(), runs: vec![0, 1] }, GroupSpec { label: "y".into(), runs: vec![1] }];
        assert!(compare(&runs, &overlap, 0, &[]).is_err());
        let empty =
            vec![GroupSpec { label: "x".into(), runs: vec![0, 1] }, GroupSpec { label: "y".into(), runs: vec![] }];
        assert_eq!(compare(&runs, &empty, 0, &[]).unwrap_err(), "The group \"y\" has no sessions.");
    }

    #[test]
    fn series_without_metrics_is_not_compared() {
        let a =
            run("a", "G.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 2000), (DisplayInterval, 10.0, 1)]);
        let b = pm2("b", 10.0);
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        assert_eq!(c.common_kinds, vec![PresentInterval]);
        let w = c.warnings.iter().find(|w| w.kind == WarningKind::NoMetrics).unwrap();
        assert!(w.text.contains("display interval in \"a\" has no metrics (needs at least 2 valid frames, has 1)"));
        assert!(w.text.ends_with(W_NO_METRICS));
    }

    /// Committed real exports through the existing parse → session → metrics API.
    #[test]
    fn real_exports_compare_through_the_public_api() {
        use crate::bench::parse::{parse_file, tests::fixture_dir, ImportControl};
        let dir = fixture_dir().join("real");
        let pm = dir.join("REAL-presentmon-genshin-2026-12-12.csv");
        let cfx = dir.join("REAL-capframex-genshin-2026-12-12.csv");
        if !pm.exists() || !cfx.exists() {
            println!("NOTE: real exports not present; skipped.");
            return;
        }
        let load = |p: &std::path::Path, app: &str| {
            let mut f = parse_file(p, &ImportControl::default()).unwrap();
            let i = f.apps.iter().position(|a| a.label == app).unwrap();
            let (s, _) = crate::bench::take_session(&mut f, i, Uuid::new_v4().unwrap(), 1).unwrap();
            RunInput::from_session(&s)
        };
        let a = load(&cfx, "GenshinImpact.exe");
        let b = load(&pm, "GenshinImpact.exe");
        let c = compare(&[a, b], &singles(2), 0, &[]).unwrap();
        // Both have present and display intervals; formats differ.
        assert_eq!(c.common_kinds, vec![PresentInterval, DisplayInterval]);
        assert!(has(&c, WarningKind::DifferentFormat));
        assert!(!has(&c, WarningKind::DifferentApplication));
        // 120.1 s vs 161.0 s: more than 20 % apart.
        assert!(has(&c, WarningKind::Duration));
        assert!(c.notes.contains(&NOTE_SINGLE_RUN));
        // Known values (docs/benchmark-metrics.md): 368.15 -> 350.59 FPS average.
        match &row(&c, PresentInterval, MetricId::AvgFps).diffs[0].1 {
            DiffOutcome::Value { abs, verdict, .. } => {
                assert!((abs - (350.588_208_975 - 368.152_791_479)).abs() < 1e-3, "{abs}");
                assert_eq!(*verdict, Verdict::Worse);
            }
            other => panic!("{other:?}"),
        }
        // P99.9 frame time 36.99 ms -> 18.96 ms: lower is better.
        match &row(&c, PresentInterval, MetricId::P999Ms).diffs[0].1 {
            DiffOutcome::Value { abs, verdict, .. } => {
                assert!((abs - (18.9647 - 36.9932)).abs() < 1e-3, "{abs}");
                assert_eq!(*verdict, Verdict::Better);
            }
            other => panic!("{other:?}"),
        }
        // Report builders accept it and carry every warning.
        let md = crate::bench::report::markdown(&c, &crate::bench::report::ReportContext::utc(0));
        for w in &c.warnings {
            assert!(md.contains(&crate::bench::report::md_text(&w.text)), "{}", w.text);
        }
    }
}

/// Pure: sample coefficient of variation in percent, None below
/// MIN_RUNS_FOR_RANGE values or when the mean is zero.
pub fn cv_pct(xs: &[f64]) -> Option<f64> {
    let n = xs.len();
    if n < MIN_RUNS_FOR_RANGE {
        return None;
    }
    let mean = xs.iter().sum::<f64>() / n as f64;
    if mean.abs() < f64::EPSILON {
        return None;
    }
    let var = xs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64;
    Some(var.sqrt() / mean.abs() * 100.0)
}

#[cfg(test)]
mod cv_tests {
    use super::*;

    #[test]
    fn cv_is_sample_based_and_needs_enough_runs() {
        assert_eq!(cv_pct(&[100.0]), None);
        assert_eq!(cv_pct(&[0.0, 0.0, 0.0]), None);
        let identical = cv_pct(&[144.0; MIN_RUNS_FOR_RANGE]).unwrap();
        assert!(identical.abs() < 1e-9);
        // 90, 100, 110: sample SD 10, mean 100 -> 10 %.
        let xs = [90.0, 100.0, 110.0];
        if xs.len() >= MIN_RUNS_FOR_RANGE {
            assert!((cv_pct(&xs).unwrap() - 10.0).abs() < 1e-9);
        }
    }
}
