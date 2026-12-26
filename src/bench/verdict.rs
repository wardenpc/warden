//! v0.6 Phase 6 (Validation): the verdict for a "test this change" A/B.
//!
//! Pure: reads a [`Comparison`] built by [`compare::compare`] and judges one
//! compared group (one entry of `Comparison::changes`) against the baseline
//! group. No I/O. Warden never decides cause from one pair of runs: the
//! verdict says what the runs measured on this PC and lists every confounder
//! Warden can see.
//!
//! Rules, in the order they are checked (every rule that applies adds a
//! reason; the first one that applies sets the headline):
//! 1. **Nothing to judge**: an unknown pair, or no measurement kind shared by
//!    every run, gives Inconclusive.
//! 2. **Comparable runs**: a comparison warning that the captures may not be
//!    alike (different application, source format or measurement kind, or
//!    durations more than 20% apart) gives Inconclusive.
//! 3. **Enough runs**: each group needs [`MIN_RUNS`] (3) runs; fewer gives
//!    Inconclusive with `runs_needed`. When either group's average FPS or 1%
//!    low varies by more than [`compare::HIGH_CV_PCT`] (5%) from run to run,
//!    each group needs [`MIN_RUNS_NOISY`] (5) runs.
//! 4. **Order**: the compared ("After") group recorded before the baseline
//!    gives Inconclusive. Groups recorded alternately (A B A B) are judged
//!    since 0.8.4, the stronger design against drift, when every run was
//!    captured with the Warden change in its group's state (switches counted
//!    from capture times); otherwise, or without capture times, Inconclusive.
//!    Switching the one change on and off between runs counts as one change.
//! 5. **Confounders**: anything Warden saw change between the groups other
//!    than the change under test gives Inconclusive, whatever the numbers say:
//!    - a change noticed outside Warden (graphics driver, Windows or Store
//!      update);
//!    - more than one Warden change. Exactly one (an applied change, or an
//!      undo of an earlier one) is the change under test. A change applied
//!      and undone inside the window cancels out and is not counted. No Warden
//!      change at all is allowed (the user may have changed a game setting)
//!      and is noted as a caveat;
//!    - a setup difference (power plan, driver, Windows build, ...) between
//!      the groups, unless it is the setting the change under test is about
//!      (for example "Power plan" with "High-performance power plan").
//! 6. **Measurement** (first shared kind, average FPS and slowest 1% avg FPS,
//!    the "1% low"): a metric shows a measurable difference only when the two
//!    groups' run ranges don't overlap ([`Variation::Separate`]) and the
//!    difference is at least [`MIN_DIFF_PCT`] (1%): runs held by an FPS cap
//!    barely vary, so their ranges separate over nothing.
//!    - Neither metric measurable: No measurable difference.
//!    - Measurable in opposite directions: Inconclusive.
//!    - Otherwise the measurable direction(s): Measured benefit or Worse.
//!    - A 1% low that is Unavailable is left out (caveat); an Unavailable
//!      average FPS gives Inconclusive.
//!
//! Only Benefit and Worse claim a measured difference, and only when rules
//! 1–5 found nothing. Comparison warnings are global to the comparison, so in
//! a comparison of more than two groups a warning caused by a third group
//! also blocks this pair.

use super::compare::{
    self, ChangeEvent, Comparison, DiffOutcome, MetricId, PairChanges, Variation, Verdict as MetricVerdict, WarningKind,
};
use super::report;

/// Runs per group needed for any verdict.
pub const MIN_RUNS: usize = compare::MIN_RUNS_FOR_RANGE;
/// Runs per group needed when run-to-run variation is above HIGH_CV_PCT.
pub const MIN_RUNS_NOISY: usize = 5;
/// Smallest difference (%) called a benefit or worse.
pub const MIN_DIFF_PCT: f64 = 1.0;

/// Always shown with a verdict.
pub const LIMITS: &str = "This is what your runs measured on this PC, not proof of what caused it. Warden can't see \
     game patches, background apps or differences in the scene you played.";
/// Caveat when Warden recorded no change of its own between the groups.
pub const NO_WARDEN_CHANGE: &str = "Warden recorded no change of its own between the groups. If you changed something \
     yourself, such as a game setting, the verdict is about that change.";
/// Caveat when some run's capture time isn't known.
pub const IMPORT_TIMES: &str = "The capture time isn't recorded for every run, so import times were used to find what \
     changed between the groups.";
/// Reason when the groups were recorded interleaved and Warden can't tell
/// which side each run was on.
pub const INTERLEAVED: &str = "The runs of the two groups were recorded interleaved in time, so they don't measure \
     a before and an after.";
/// Caveat when alternating runs are judged (0.8.4).
pub const INTERLEAVED_OK: &str = "The runs were recorded alternating between the two setups, which spreads slow \
     drift (heat, background tasks) over both groups.";
/// Reason when alternating runs lack a capture time.
pub const INTERLEAVED_NO_TIMES: &str = "The runs of the two groups were imported alternating, but the capture time \
     isn't recorded for every run, so Warden can't tell which runs had the change.";
/// Reason when a run's group doesn't match the change's state at capture.
pub const INTERLEAVED_MIXED_STATE: &str = "The runs were recorded alternating, but some runs in a group were recorded \
     with the change on and others with it off. Put each run in the group that matches the setup it was recorded \
     with.";
/// Reason when the compared group was recorded before the baseline.
pub const REVERSED: &str = "The compared runs were recorded before the baseline runs, so they don't measure a before \
     and an after.";
/// As [`REVERSED`], when only the import order is known.
pub const REVERSED_IMPORT: &str =
    "The compared runs were imported before the baseline runs, and the capture time isn't \
     recorded for every run, so Warden can't tell which group was recorded first.";
/// Reason when more than one Warden change falls between the groups.
pub const SEVERAL_CHANGES: &str = "More than one Warden change was made between the groups. Test one change at a time.";
/// Reason when average FPS and 1% low move in opposite directions.
pub const MIXED: &str = "Average FPS and 1% lows moved in opposite directions, beyond the run-to-run variation.";

pub const HEAD_NO_DATA: &str = "Warden can't compare these runs.";
pub const HEAD_NOT_ALIKE: &str = "Inconclusive: these runs may not be of the same test.";
pub const HEAD_ORDER: &str = "Inconclusive: the runs weren't recorded as a before and an after.";
pub const HEAD_ORDER_UNKNOWN: &str = "Inconclusive: Warden can't tell which runs were recorded first.";
pub const HEAD_CONFOUNDED: &str = "Inconclusive: other things changed between the groups.";
pub const HEAD_MIXED: &str = "Inconclusive: average FPS and 1% lows disagree.";
pub const HEAD_NO_DIFFERENCE: &str = "No measurable difference: the results are within your run-to-run variation.";
pub const HEAD_TOO_SMALL: &str = "No measurable difference: less than 1%.";

/// What the runs show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Faster beyond the run-to-run variation, with nothing else changed.
    Benefit,
    /// Within the run-to-run variation.
    NoDifference,
    /// Slower beyond the run-to-run variation, with nothing else changed.
    Worse,
    /// Not enough, or not clean enough, evidence to say.
    Inconclusive,
}

impl Outcome {
    pub fn label(self) -> &'static str {
        match self {
            Outcome::Benefit => "Measured benefit",
            Outcome::NoDifference => "No measurable difference",
            Outcome::Worse => "Worse",
            Outcome::Inconclusive => "Inconclusive",
        }
    }

    pub fn explain(self) -> &'static str {
        match self {
            Outcome::Benefit => {
                "After the change your runs were faster, and the before and after ranges don't overlap. Nothing \
                 else Warden can see changed between the groups."
            }
            Outcome::NoDifference => {
                "Any difference is under 1% or smaller than how much your runs vary from one to the next, so this \
                 change made no difference Warden can measure here."
            }
            Outcome::Worse => {
                "After the change your runs were slower, and the before and after ranges don't overlap. Nothing \
                 else Warden can see changed between the groups. Consider undoing the change."
            }
            Outcome::Inconclusive => {
                "Warden can't say whether this change helped. The reasons below say what to fix before testing \
                 again."
            }
        }
    }
}

/// The verdict for one Before/After pair.
#[derive(Clone, Debug, PartialEq)]
pub struct Verdict {
    pub outcome: Outcome,
    pub headline: String,
    /// Why the outcome is what it is (blocking problems first).
    pub reasons: Vec<String>,
    /// Things that changed between the groups besides the change under test.
    pub confounders: Vec<String>,
    /// Limits that don't change the outcome; always ends with [`LIMITS`].
    pub caveats: Vec<String>,
    /// One line per judged metric: values, difference and variation.
    pub measurements: Vec<String>,
    /// The Warden change under test (its History name), when exactly one.
    pub change: Option<String>,
    /// Runs per group needed before a verdict is possible.
    pub runs_needed: Option<usize>,
}

/// What one metric shows: Some(direction) only beyond run-to-run variation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Signal {
    Missing,
    Unmeasurable,
    /// Beyond run-to-run variation, but under [`MIN_DIFF_PCT`].
    TooSmall,
    Measured(MetricVerdict),
}

fn signal(d: Option<&DiffOutcome>) -> Signal {
    match d {
        Some(DiffOutcome::Value { verdict, variation: Variation::Separate, pct, .. })
            if *verdict != MetricVerdict::NoChange =>
        {
            if pct.is_some_and(|p| p.abs() < MIN_DIFF_PCT) {
                Signal::TooSmall
            } else {
                Signal::Measured(*verdict)
            }
        }
        Some(DiffOutcome::Value { .. }) => Signal::Unmeasurable,
        Some(DiffOutcome::Unavailable(_)) | None => Signal::Missing,
    }
}

/// Setting names (from `context::RunContext`) and words that tie them to a
/// Warden change's name: a setup difference in that setting is the change's
/// expected effect, not a confounder.
const SETTING_WORDS: [(&str, &[&str]); 6] = [
    ("Power plan", &["power plan"]),
    ("Game Mode", &["game mode"]),
    ("Hardware-accelerated GPU scheduling", &["gpu scheduling"]),
    ("Game Bar background recording", &["game bar", "game dvr"]),
    ("Memory integrity", &["memory integrity"]),
    ("Display mode", &["display mode"]),
];

fn explained_by(setting: &str, change: Option<&str>) -> bool {
    let Some(change) = change.map(str::to_lowercase) else { return false };
    SETTING_WORDS.iter().any(|(s, words)| *s == setting && words.iter().any(|w| change.contains(w)))
}

/// Warden's own changes between the groups, net of changes applied and
/// undone inside the window. Returns (net changes as display names, names
/// that cancelled out).
fn warden_changes(events: &[ChangeEvent]) -> (Vec<String>, Vec<String>) {
    let mut applied: Vec<&str> = Vec::new();
    let mut net: Vec<String> = Vec::new();
    let mut cancelled = Vec::new();
    for e in events.iter().filter(|e| !e.outside) {
        if e.undone {
            if let Some(i) = applied.iter().position(|a| *a == e.name) {
                applied.remove(i);
                cancelled.push(e.name.clone());
            } else {
                net.push(format!("Undo: {}", e.name));
            }
        } else {
            applied.push(&e.name);
        }
    }
    net.extend(applied.into_iter().map(String::from));
    (net, cancelled)
}

fn measurement_line(
    c: &Comparison,
    pair: &PairChanges,
    kind_rows: &[compare::MetricRow],
    id: MetricId,
) -> Option<String> {
    let d = compare::def(id);
    let row = kind_rows.iter().find(|r| r.metric == id)?;
    let (base, cmp) = (row.values.get(c.baseline)?, row.values.get(pair.group)?);
    let diff = &row.diffs.iter().find(|(g, _)| *g == pair.group)?.1;
    let mut s = format!(
        "{}: {} in {}, {} in {}",
        d.name,
        report::fmt_group_value(d.unit, base),
        c.groups[c.baseline].label,
        report::fmt_group_value(d.unit, cmp),
        c.groups[pair.group].label
    );
    match diff {
        DiffOutcome::Value { variation, .. } => {
            s.push_str(&format!("; difference {} ({})", report::fmt_abs(d.unit, diff), report::fmt_pct(diff)));
            if let Some(v) = report::variation_text(*variation) {
                s.push_str(&format!(", {v}"));
            }
        }
        DiffOutcome::Unavailable(why) => s.push_str(&format!("; not compared ({why})")),
    }
    s.push('.');
    Some(s)
}

/// Pure: for runs recorded alternately, is every run on the right side of the
/// Warden change switched between them? Every run of a group must have been
/// captured with the change in the same state (an even or odd number of
/// switches in the window before it), opposite to the other group's. With no
/// Warden change (the user may have switched a game setting) there is
/// nothing to check; with several, the confounder rule reports them. Err:
/// why the runs can't be judged.
fn sides_match(c: &Comparison, p: &PairChanges) -> Result<(), String> {
    let warden: Vec<&ChangeEvent> = p.events.iter().filter(|e| !e.outside).collect();
    let Some(first) = warden.first() else { return Ok(()) };
    if warden.iter().any(|e| e.name != first.name) {
        return Ok(());
    }
    let (Some(base), Some(cmp)) = (c.groups.get(c.baseline), c.groups.get(p.group)) else {
        return Err(INTERLEAVED.into());
    };
    // Import times say nothing about the state at capture.
    let times = |g: &compare::GroupInfo| -> Option<Vec<u64>> {
        g.runs.iter().map(|&i| c.runs.get(i).and_then(|r| r.captured_at)).collect()
    };
    let (Some(bt), Some(ct)) = (times(base), times(cmp)) else {
        return Err(INTERLEAVED_NO_TIMES.into());
    };
    let state = |t: u64| warden.iter().filter(|e| e.at < t).count() % 2;
    let side = |ts: &[u64]| -> Option<usize> {
        let s = state(*ts.first()?);
        ts.iter().all(|&t| state(t) == s).then_some(s)
    };
    match (side(&bt), side(&ct)) {
        (Some(b), Some(a)) if a != b => Ok(()),
        _ => Err(INTERLEAVED_MIXED_STATE.into()),
    }
}

/// Pure: how often runs of a change that does nothing would still have
/// completely separate ranges in one given direction: 1 in C(n+m, n) for
/// independent runs (each ordering of the n+m results is equally likely).
/// 3 and 3 runs: 1 in 20; 5 and 5: 1 in 252.
pub fn chance_one_in(n: usize, m: usize) -> f64 {
    let k = n.min(m);
    (1..=k).fold(1.0, |c, i| c * (n + m - k + i) as f64 / i as f64)
}

fn chance_caveat(n: usize, m: usize) -> String {
    let x = chance_one_in(n, m);
    let odds = if x >= 1_000_000.0 { "less than 1 in a million".to_string() } else { format!("about 1 in {x:.0}") };
    let mut s = format!(
        "If the change did nothing and the runs were independent, {n} and {m} runs would still separate this way by \
         chance {odds} times, for each measure."
    );
    if n.min(m) < MIN_RUNS_NOISY {
        s.push_str(" 5 runs on each side makes that about 1 in 252.");
    }
    s
}

fn inconclusive(headline: &str, reasons: Vec<String>) -> Verdict {
    Verdict {
        outcome: Outcome::Inconclusive,
        headline: headline.into(),
        reasons,
        confounders: Vec::new(),
        caveats: vec![LIMITS.into()],
        measurements: Vec::new(),
        change: None,
        runs_needed: None,
    }
}

/// Pure: the verdict for `c.changes[pair]` (one compared group against the
/// baseline). See the module documentation for the rules.
pub fn judge(c: &Comparison, pair: usize) -> Verdict {
    judge_stated(c, pair, None)
}

/// As [`judge`], with the change the user says they made (the "Test a change"
/// assistant). When Warden recorded no change of its own, a setting difference
/// that this description names is the change under test, not a confounder.
pub fn judge_stated(c: &Comparison, pair: usize, stated: Option<&str>) -> Verdict {
    let Some(p) = c.changes.get(pair) else {
        return inconclusive(HEAD_NO_DATA, vec!["There is no such pair of groups in this comparison.".into()]);
    };
    let (Some(base_g), Some(cmp_g)) = (c.groups.get(c.baseline), c.groups.get(p.group)) else {
        return inconclusive(HEAD_NO_DATA, vec!["There is no such pair of groups in this comparison.".into()]);
    };
    let Some(table) = c.common_kinds.first().and_then(|k| c.tables.iter().find(|t| t.kind == *k)) else {
        return inconclusive(HEAD_NO_DATA, vec![compare::W_NO_COMMON_KIND.into()]);
    };

    let mut headline: Option<String> = None;
    let set_head = |h: String, headline: &mut Option<String>| {
        if headline.is_none() {
            *headline = Some(h);
        }
    };
    let mut reasons = Vec::new();
    let mut confounders = Vec::new();
    let mut caveats = Vec::new();
    let mut runs_needed = None;

    // 2. Comparable runs.
    for w in &c.warnings {
        if matches!(
            w.kind,
            WarningKind::NoCommonKind
                | WarningKind::DifferentKind
                | WarningKind::DifferentFormat
                | WarningKind::DifferentApplication
                | WarningKind::Duration
        ) {
            set_head(HEAD_NOT_ALIKE.into(), &mut headline);
            reasons.push(w.text.clone());
        }
    }

    // A possible shader warm-up run, or a file that doesn't tell generated
    // frames apart, is a caution, not a reason to refuse a verdict.
    let caution = |w: &&compare::Warning| matches!(w.kind, WarningKind::WarmUp | WarningKind::FrameTypes);
    caveats.extend(c.warnings.iter().filter(caution).map(|w| w.text.clone()));

    // 3. Enough runs.
    let sizes = (base_g.runs.len(), cmp_g.runs.len());
    let fewest = sizes.0.min(sizes.1);
    let noisy = [MetricId::AvgFps, MetricId::Slowest1PctFps].iter().any(|id| {
        table.rows.iter().filter(|r| r.metric == *id).any(|r| {
            [c.baseline, p.group]
                .iter()
                .filter_map(|&g| r.values.get(g))
                .any(|v| v.cv_pct.is_some_and(|cv| cv > compare::HIGH_CV_PCT))
        })
    });
    let need = if noisy { MIN_RUNS_NOISY } else { MIN_RUNS };
    if fewest < need {
        runs_needed = Some(need);
        let reason = if noisy {
            format!(
                "Your runs vary by more than {}% from one to the next, so each group needs at least {need} runs \
                 ({} has {}, {} has {}).",
                compare::HIGH_CV_PCT,
                base_g.label,
                sizes.0,
                cmp_g.label,
                sizes.1
            )
        } else {
            format!(
                "Each group needs at least {need} runs to estimate run-to-run variation ({} has {}, {} has {}).",
                base_g.label, sizes.0, cmp_g.label, sizes.1
            )
        };
        let head = if noisy {
            format!("Your runs vary too much to judge: record at least {need} runs in each group.")
        } else {
            format!("Not enough runs to judge: record at least {need} runs in each group.")
        };
        set_head(head, &mut headline);
        reasons.push(reason);
    }

    // 4. Order. Since 0.8.4, runs recorded alternately (A B A B) are allowed:
    // they spread drift (heat, background tasks) over both groups, the
    // stronger test. Each run must still belong to the right side.
    // Import times don't say in which order the runs were recorded.
    let (head_order, reversed) =
        if p.uses_import_time { (HEAD_ORDER_UNKNOWN, REVERSED_IMPORT) } else { (HEAD_ORDER, REVERSED) };
    if p.interleaved {
        match sides_match(c, p) {
            Ok(()) if p.uses_import_time => {}
            Ok(()) => caveats.push(INTERLEAVED_OK.into()),
            Err(why) => {
                set_head(head_order.into(), &mut headline);
                reasons.push(why);
            }
        }
    } else if p.reversed {
        set_head(head_order.into(), &mut headline);
        reasons.push(reversed.into());
    }

    // 5. Confounders.
    for e in p.events.iter().filter(|e| e.outside) {
        confounders.push(format!("Changed outside Warden between the groups: {}.", e.name));
    }
    for e in &p.within {
        confounders.push(if e.exact {
            format!("Changed while one group's runs were being recorded: {}.", e.name)
        } else {
            format!(
                "May have changed while one group's runs were being recorded (Warden only knows a time range): {}.",
                e.name
            )
        });
    }
    let (net, cancelled) = if p.interleaved {
        // Switching the change under test on and off between alternating runs
        // is one change; each distinct Warden change counts once.
        let mut names: Vec<String> = Vec::new();
        for e in p.events.iter().filter(|e| !e.outside) {
            if !names.contains(&e.name) {
                names.push(e.name.clone());
            }
        }
        (names, Vec::new())
    } else {
        warden_changes(&p.events)
    };
    let change = match net.as_slice() {
        [one] => Some(one.clone()),
        [] => {
            caveats.push(NO_WARDEN_CHANGE.into());
            None
        }
        several => {
            reasons.push(SEVERAL_CHANGES.into());
            confounders.extend(several.iter().map(|n| format!("Warden change between the groups: {n}.")));
            None
        }
    };
    for n in cancelled {
        caveats.push(format!("{n} was applied and undone between the groups, so it isn't counted."));
    }
    // A driver change already listed as an event isn't listed twice.
    let driver_event = p.events.iter().any(|e| e.outside && e.name.starts_with("Graphics driver"));
    for d in &p.setup {
        if d.setting == "Graphics driver" && driver_event {
            continue;
        }
        let line =
            format!("{} differed: {} in {}, {} in {}.", d.setting, d.baseline, base_g.label, d.compared, cmp_g.label);
        if explained_by(d.setting, change.as_deref().or(stated)) {
            caveats.push(format!("{line} This is the setting the change under test is about."));
        } else {
            confounders.push(line);
        }
    }
    // The same confounder is listed once.
    let mut seen = std::collections::HashSet::new();
    confounders.retain(|c| seen.insert(c.clone()));
    if !confounders.is_empty() {
        set_head(HEAD_CONFOUNDED.into(), &mut headline);
        if !reasons.iter().any(|r| r == SEVERAL_CHANGES) {
            reasons.push(
                "Something besides the change under test changed between the groups (listed below), so any \
                 difference can't be put down to the change."
                    .into(),
            );
        }
    }
    if p.setup_partial {
        caveats.push(report::SETUP_PARTIAL.into());
    }
    if p.uses_import_time {
        caveats.push(IMPORT_TIMES.into());
    }

    // 6. Measurement.
    let diff_of = |id: MetricId| {
        table
            .rows
            .iter()
            .find(|r| r.metric == id)
            .and_then(|r| r.diffs.iter().find(|(g, _)| *g == p.group))
            .map(|d| &d.1)
    };
    let avg = signal(diff_of(MetricId::AvgFps));
    let low = signal(diff_of(MetricId::Slowest1PctFps));
    let measurements: Vec<String> = [MetricId::AvgFps, MetricId::Slowest1PctFps]
        .iter()
        .filter_map(|&id| measurement_line(c, p, &table.rows, id))
        .collect();
    if low == Signal::Missing && avg != Signal::Missing {
        caveats.push("The 1% low isn't available for every run, so the verdict uses average FPS only.".into());
    }
    let measured = match (avg, low) {
        (Signal::Missing, _) => {
            set_head(HEAD_NO_DATA.into(), &mut headline);
            reasons.push("Average FPS isn't available for every run.".into());
            None
        }
        (Signal::Measured(a), Signal::Measured(l)) if a != l => {
            set_head(HEAD_MIXED.into(), &mut headline);
            reasons.push(MIXED.into());
            None
        }
        (Signal::Measured(a), _) | (_, Signal::Measured(a)) => Some(a),
        _ => Some(MetricVerdict::NoChange),
    };

    let blocked = headline.is_some();
    let outcome = match (blocked, measured) {
        (true, _) | (false, None) => Outcome::Inconclusive,
        (false, Some(MetricVerdict::Better)) => Outcome::Benefit,
        (false, Some(MetricVerdict::Worse)) => Outcome::Worse,
        (false, Some(MetricVerdict::NoChange)) => Outcome::NoDifference,
    };
    let headline = match outcome {
        Outcome::Inconclusive => headline.unwrap_or_else(|| HEAD_NO_DATA.into()),
        Outcome::NoDifference if avg == Signal::TooSmall || low == Signal::TooSmall => {
            reasons.push(
                "Any difference is under 1%, or no bigger than your runs vary from one to the next. That is too small \
                 to call a benefit or worse."
                    .into(),
            );
            HEAD_TOO_SMALL.into()
        }
        Outcome::NoDifference => {
            reasons.push(if low == Signal::Missing {
                "Average FPS doesn't differ by more than your runs vary from one to the next.".into()
            } else {
                "Neither average FPS nor the 1% low differs by more than your runs vary from one to the next.".into()
            });
            HEAD_NO_DIFFERENCE.into()
        }
        Outcome::Benefit | Outcome::Worse => {
            let word = if outcome == Outcome::Benefit { "higher" } else { "lower" };
            for (s, name) in [(avg, "Average FPS"), (low, "The 1% low")] {
                if matches!(s, Signal::Measured(_)) {
                    reasons.push(format!(
                        "{name} was {word} in every {} run than in any {} run.",
                        cmp_g.label, base_g.label
                    ));
                }
            }
            // Name the metric that moved beyond the variation.
            let (id, name) = if matches!(avg, Signal::Measured(_)) {
                (MetricId::AvgFps, "average FPS")
            } else {
                (MetricId::Slowest1PctFps, "1% low")
            };
            let pct = diff_of(id).map(report::fmt_pct).unwrap_or_default();
            caveats.push(chance_caveat(sizes.0, sizes.1));
            if p.uses_import_time || !p.interleaved {
                let order = if p.uses_import_time {
                    "Warden doesn't know in which order these runs were recorded".to_string()
                } else {
                    format!("All {} runs were recorded before all {} runs", base_g.label, cmp_g.label)
                };
                caveats.push(format!(
                    "{order}, so slow drift (heat, background tasks, a restart in between) can look like a \
                     difference. Alternating the runs (before, after, before, after) guards against it."
                ));
            }
            if outcome == Outcome::Benefit {
                format!("Measured benefit on this PC ({name} {pct}).")
            } else {
                format!("Worse on this PC ({name} {pct}).")
            }
        }
    };
    caveats.push(LIMITS.into());
    Verdict { outcome, headline, reasons, confounders, caveats, measurements, change, runs_needed }
}

// ---------------------------------------------------------------------------
// Tests: the scripted fixture set (plan section 6, Phase 6).
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalogue_names_still_match_their_settings() {
        // The link between a setup difference and the change under test is the
        // change's History name; a renamed tweak must not silently break it.
        let all = crate::tweaks::all();
        let name = |id: &str| all.iter().find(|t| t.id == id).map(|t| t.name).unwrap();
        for (id, setting) in [
            ("power_plan", "Power plan"),
            ("game_mode", "Game Mode"),
            ("hags", "Hardware-accelerated GPU scheduling"),
            ("game_dvr_off", "Game Bar background recording"),
        ] {
            assert!(explained_by(setting, Some(name(id))), "{id}: {}", name(id));
        }
        // `display_modes` records it under this name.
        assert!(explained_by("Display mode", Some("Display mode: MPG 271QRX")));
    }
    use crate::bench::compare::tests::run;
    use crate::bench::compare::{compare, GroupSpec, HistoryItem, RunInput};
    use crate::bench::context::RunContext;
    use crate::bench::metrics;
    use crate::bench::model::{MeasurementKind::PresentInterval, SourceFormat};

    const T_BEFORE: u64 = 10_000;
    const T_AFTER: u64 = 20_000;
    const T_CHANGE: u64 = 15_000;

    /// One constant-frame-time run at `fps`, captured at `at`.
    fn r(fps: f64, at: u64) -> RunInput {
        // About 20 s per run, so durations never differ by more than 20%.
        let n = (fps * 20.0).round() as usize;
        let mut x = run("run", "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, 1000.0 / fps, n)]);
        x.captured_at = Some(at);
        x.imported_at = at + 60;
        x
    }

    /// About 20 s of `fast_ms` frames with 1% hitches of `slow_ms`.
    fn spiky(fast_ms: f64, slow_ms: f64, at: u64) -> RunInput {
        let mut x = r(100.0, at);
        let n = (20_000.0 / (0.99 * fast_ms + 0.01 * slow_ms)).round() as usize;
        let frames: Vec<f64> = (0..n).map(|i| if i % 100 == 0 { slow_ms } else { fast_ms }).collect();
        x.series[0].metrics = metrics::analyze(&frames, Some(PresentInterval)).map(|a| a.metrics);
        x
    }

    /// Before runs at T_BEFORE + i·100, After runs at T_AFTER + i·100.
    fn runs(before: &[f64], after: &[f64]) -> Vec<RunInput> {
        let b = before.iter().enumerate().map(|(i, f)| r(*f, T_BEFORE + i as u64 * 100));
        let a = after.iter().enumerate().map(|(i, f)| r(*f, T_AFTER + i as u64 * 100));
        b.chain(a).collect()
    }

    fn groups(nb: usize, na: usize) -> Vec<GroupSpec> {
        vec![
            GroupSpec { label: "Before".into(), runs: (0..nb).collect() },
            GroupSpec { label: "After".into(), runs: (nb..nb + na).collect() },
        ]
    }

    fn change(name: &str, at: u64) -> HistoryItem {
        HistoryItem {
            timestamp: at,
            restored_at: None,
            name: name.into(),
            original: "Off".into(),
            new_value: "On".into(),
            since: None,
            note: None,
        }
    }

    fn game_mode() -> HistoryItem {
        change("Windows Game Mode", T_CHANGE)
    }

    /// 0.8.4: Before at T_BEFORE + 0/200/400, After at +100/300/500, with
    /// Game Mode switched on before each After run and off before each Before.
    fn alternating(before: [f64; 3], after: [f64; 3]) -> (Vec<RunInput>, Vec<HistoryItem>) {
        let mut rs: Vec<RunInput> = (0..3).map(|i| r(before[i], T_BEFORE + i as u64 * 200)).collect();
        rs.extend((0..3).map(|i| r(after[i], T_BEFORE + 100 + i as u64 * 200)));
        let on = |at: u64, off: Option<u64>| HistoryItem { restored_at: off, ..change("Windows Game Mode", at) };
        let history = vec![
            on(T_BEFORE + 50, Some(T_BEFORE + 150)),
            on(T_BEFORE + 250, Some(T_BEFORE + 350)),
            on(T_BEFORE + 450, None),
        ];
        (rs, history)
    }

    #[test]
    fn chance_of_separate_ranges_follows_the_run_count() {
        assert_eq!(chance_one_in(3, 3).round(), 20.0);
        assert_eq!(chance_one_in(5, 5).round(), 252.0);
        assert_eq!(chance_one_in(3, 5).round(), 56.0);
        assert_eq!(chance_one_in(5, 3), chance_one_in(3, 5));
        assert!(chance_caveat(3, 3).contains("about 1 in 20") && chance_caveat(3, 3).contains("5 runs"));
        assert!(!chance_caveat(5, 6).contains("5 runs on each side"));
        assert!(chance_caveat(30, 30).contains("less than 1 in a million"));

        // A measured verdict carries the chance and, for before-then-after runs, the drift note.
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Benefit);
        assert!(v.caveats.iter().any(|c| c.contains("about 1 in 20")), "{:?}", v.caveats);
        assert!(v.caveats.iter().any(|c| c.contains("runs were recorded before all")));
        let (rs, history) = alternating([100.0, 101.0, 102.0], [120.0, 121.0, 122.0]);
        let v = judge(&compare(&rs, &groups(3, 3), 0, &history).unwrap(), 0);
        assert!(!v.caveats.iter().any(|c| c.contains("runs were recorded before all")), "alternating runs");
        // No claim, no chance line.
        let rs = runs(&[100.0, 110.0, 120.0], &[105.0, 115.0, 118.0]);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert!(!v.caveats.iter().any(|c| c.contains("by chance")), "{:?}", v.outcome);
    }

    #[test]
    fn a_change_inside_one_groups_runs_blocks_the_verdict() {
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let at = |i: usize| rs[i].captured_at.unwrap_or(rs[i].imported_at);
        let (lo, hi) = (at(3), at(5));
        assert!(hi - lo >= 2, "the After runs span some time");
        let v = judge_runs(&rs, 3, &[game_mode(), change("Disable network throttling", lo + 1)]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert!(v.confounders.iter().any(|c| c.contains("Disable network throttling")), "{:?}", v.confounders);
        // Warden only knows when it first saw a change made outside it.
        let seen = HistoryItem { since: Some(lo), ..change("Graphics driver", lo + 1) };
        let v = judge_runs(&rs, 3, &[game_mode(), seen]);
        assert!(v.confounders.iter().any(|c| c.contains("only knows a time range): Graphics driver")), "{v:#?}");
    }

    #[test]
    fn alternating_runs_are_judged_when_every_run_is_on_its_side() {
        let (rs, history) = alternating([100.0, 101.0, 102.0], [120.0, 121.0, 122.0]);
        let c = compare(&rs, &groups(3, 3), 0, &history).unwrap();
        assert!(c.changes[0].interleaved);
        let v = judge(&c, 0);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert_eq!(v.change.as_deref(), Some("Windows Game Mode"), "switching on and off is one change");
        assert!(v.caveats.contains(&INTERLEAVED_OK.to_string()));
        assert!(!v.caveats.contains(&NO_WARDEN_CHANGE.to_string()));
        assert_wording(&v);

        // A run in the wrong group.
        let swapped = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1, 4] },
            GroupSpec { label: "After".into(), runs: vec![2, 3, 5] },
        ];
        let v = judge(&compare(&rs, &swapped, 0, &history).unwrap(), 0);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.reasons.contains(&INTERLEAVED_MIXED_STATE.to_string()), "{v:#?}");

        // No capture time: the side can't be told.
        let mut no_time = rs.clone();
        no_time[0].captured_at = None;
        let v = judge(&compare(&no_time, &groups(3, 3), 0, &history).unwrap(), 0);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.reasons.contains(&INTERLEAVED_NO_TIMES.to_string()), "{v:#?}");

        // A second, different Warden change in the window.
        let mut two = history.clone();
        two.push(change("Hardware-accelerated GPU scheduling", T_BEFORE + 460));
        let v = judge(&compare(&rs, &groups(3, 3), 0, &two).unwrap(), 0);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.reasons.contains(&SEVERAL_CHANGES.to_string()), "{v:#?}");
    }

    #[test]
    fn report_carries_the_verdict() {
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let c = compare(&rs, &groups(3, 3), 0, &[game_mode()]).unwrap();
        let md = crate::bench::report::markdown(&c, &crate::bench::report::ReportContext::utc(0));
        assert!(md.contains("## Verdict: "), "{md}");
        assert!(md.contains("**Measured benefit.**"), "{md}");
        assert!(md.contains("Change under test: Windows Game Mode"));
    }

    #[test]
    fn a_warm_up_run_is_a_caveat_not_a_refusal() {
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let clean = judge_runs(&rs, 3, &[game_mode()]);
        rs[0].warmup = Some(crate::bench::warmup::WarmupReason::FirstOfGame);
        let c = compare(&rs, &groups(3, 3), 0, &[game_mode()]).unwrap();
        let w: Vec<_> = c.warnings.iter().filter(|w| w.kind == WarningKind::WarmUp).collect();
        assert_eq!(w.len(), 1);
        assert!(w[0].text.starts_with(crate::bench::compare::W_WARMUP) && w[0].text.contains("first run"));
        let v = judge(&c, 0);
        assert_eq!(v.headline, clean.headline, "the verdict itself is unchanged");
        assert!(v.caveats.iter().any(|x| x.contains("warm-up")));
        let md = crate::bench::report::markdown(&c, &crate::bench::report::ReportContext::utc(0));
        assert!(md.contains("Possible warm-up run"), "{md}");
    }

    /// Capped runs barely vary, so their ranges separate over nothing.
    #[test]
    fn a_separate_difference_under_one_percent_is_no_benefit() {
        let v = judge_runs(&runs(&[119.90, 119.91, 119.92], &[119.97, 119.98, 119.99]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::NoDifference, "{v:#?}");
        assert_eq!(v.headline, HEAD_TOO_SMALL);
        assert!(!v.reasons.iter().any(|r| r.contains("Neither")), "{:?}", v.reasons);
        assert_wording(&v);
        let v = judge_runs(&runs(&[100.0, 100.1, 100.2], &[101.4, 101.5, 101.6]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
    }

    /// Without capture times only the import order is known, and the text says so.
    #[test]
    fn import_order_is_never_called_recording_order() {
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs.iter_mut().for_each(|x| x.captured_at = None);
        let pick = |b: [usize; 3], a: [usize; 3]| {
            let g = |label: &str, runs: [usize; 3]| GroupSpec { label: label.into(), runs: runs.to_vec() };
            compare(&rs, &[g("Before", b), g("After", a)], 0, &[]).unwrap()
        };
        let flipped = pick([3, 4, 5], [0, 1, 2]);
        let v = judge(&flipped, 0);
        assert_eq!((v.outcome, v.headline.as_str()), (Outcome::Inconclusive, HEAD_ORDER_UNKNOWN));
        assert!(v.reasons.contains(&REVERSED_IMPORT.to_string()), "{v:#?}");
        let mixed = pick([0, 1, 5], [2, 3, 4]);
        assert!(mixed.changes[0].interleaved);
        for c in [&flipped, &mixed, &pick([0, 1, 2], [3, 4, 5])] {
            let v = judge(c, 0);
            let texts = v.reasons.iter().chain(&v.caveats).map(String::as_str).chain(c.changes[0].notes());
            for s in texts {
                assert!(!s.contains("were recorded before") && !s.contains("were recorded alternating"), "{s}");
                assert!(!s.contains("recorded interleaved"), "{s}");
            }
        }
    }

    #[test]
    fn a_mix_of_files_with_and_without_frame_types_is_a_caveat_not_a_refusal() {
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs[0].no_frame_types = true;
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Benefit);
        assert!(v.caveats.contains(&compare::NO_FRAME_TYPES_SOME.to_string()), "{:?}", v.caveats);
        rs.iter_mut().for_each(|r| r.no_frame_types = true);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert!(!v.caveats.contains(&compare::NO_FRAME_TYPES_SOME.to_string()), "all alike: {:?}", v.caveats);
    }

    fn judge_runs(rs: &[RunInput], nb: usize, history: &[HistoryItem]) -> Verdict {
        let c = compare(rs, &groups(nb, rs.len() - nb), 0, history).unwrap();
        judge(&c, 0)
    }

    fn assert_wording(v: &Verdict) {
        assert!(!v.headline.is_empty());
        assert_eq!(v.caveats.last().map(String::as_str), Some(LIMITS));
        for s in v.reasons.iter().chain(&v.caveats).chain(&v.confounders).chain(std::iter::once(&v.headline)) {
            assert!(!s.contains("p-value") && !s.contains("significan") && !s.contains("caused by"), "{s}");
        }
    }

    #[test]
    fn better() {
        let v = judge_runs(&runs(&[100.0, 101.0, 102.0], &[110.0, 111.0, 112.0]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert_eq!(v.change.as_deref(), Some("Windows Game Mode"));
        assert!(v.confounders.is_empty() && v.runs_needed.is_none());
        assert_eq!(v.headline, "Measured benefit on this PC (average FPS +9.9%).");
        assert_eq!(v.reasons[0], "Average FPS was higher in every After run than in any Before run.");
        assert_eq!(v.reasons[1], "The 1% low was higher in every After run than in any Before run.");
        assert_eq!(v.measurements.len(), 2);
        assert!(
            v.measurements[0].starts_with("Average FPS: 101.0 FPS (range 100.0–102.0, 3 runs"),
            "{}",
            v.measurements[0]
        );
        assert!(v.measurements[0].contains("run ranges don't overlap"), "{}", v.measurements[0]);
        assert_wording(&v);
    }

    #[test]
    fn worse() {
        let v = judge_runs(&runs(&[110.0, 111.0, 112.0], &[100.0, 101.0, 102.0]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Worse, "{v:#?}");
        assert!(v.headline.starts_with("Worse on this PC (average FPS -"), "{}", v.headline);
        assert_wording(&v);
    }

    #[test]
    fn noisy_overlapping_ranges_are_no_difference() {
        // 100–110 vs 102–112: means differ by 2.7 FPS, ranges overlap.
        let v = judge_runs(&runs(&[100.0, 104.0, 110.0], &[102.0, 108.0, 112.0]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::NoDifference, "{v:#?}");
        assert_eq!(v.headline, HEAD_NO_DIFFERENCE);
        assert!(v.measurements[0].contains(compare::WITHIN_VARIATION), "{}", v.measurements[0]);
        // Overlapping but the difference is larger than the overlap: still no measurable difference.
        let v = judge_runs(&runs(&[100.0, 101.0, 106.0], &[105.0, 110.0, 111.0]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::NoDifference, "{v:#?}");
        assert!(v.measurements[0].contains(compare::RANGES_OVERLAP), "{}", v.measurements[0]);
        assert_wording(&v);
    }

    #[test]
    fn too_few_runs() {
        let v = judge_runs(&runs(&[100.0, 101.0], &[120.0, 121.0, 122.0]), 2, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert_eq!(v.runs_needed, Some(3));
        assert_eq!(v.headline, "Not enough runs to judge: record at least 3 runs in each group.");
        assert!(v.reasons[0].contains("Before has 2, After has 3"), "{:?}", v.reasons);
        // One run each: the classic single pair is never a verdict.
        let v = judge_runs(&runs(&[100.0], &[150.0]), 1, &[game_mode()]);
        assert_eq!((v.outcome, v.runs_needed), (Outcome::Inconclusive, Some(3)));
        assert_wording(&v);
    }

    #[test]
    fn high_variation_needs_five_runs() {
        // Before varies about 14% run to run; ranges don't overlap but 3 runs aren't enough.
        let v = judge_runs(&runs(&[80.0, 95.0, 105.0], &[140.0, 141.0, 142.0]), 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.runs_needed, Some(MIN_RUNS_NOISY));
        assert!(v.headline.starts_with("Your runs vary too much"), "{}", v.headline);
        // With 5 runs per group the same variation is judged.
        let v = judge_runs(
            &runs(&[80.0, 90.0, 100.0, 110.0, 120.0], &[140.0, 141.0, 142.0, 143.0, 144.0]),
            5,
            &[game_mode()],
        );
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert_eq!(v.runs_needed, None);
        // Low variation: 3 runs are enough (see `better`).
        assert_wording(&v);
    }

    #[test]
    fn confounded_by_driver_change() {
        let driver = HistoryItem {
            timestamp: T_CHANGE + 100,
            restored_at: None,
            name: "Graphics driver: AMD Radeon RX 9070 XT changed".into(),
            original: "32.0.1".into(),
            new_value: "32.0.2".into(),
            since: Some(T_BEFORE + 500),
            note: None,
        };
        let v = judge_runs(&runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]), 3, &[game_mode(), driver]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.headline, HEAD_CONFOUNDED);
        assert_eq!(v.change.as_deref(), Some("Windows Game Mode"), "the driver is not the change under test");
        assert_eq!(
            v.confounders,
            vec!["Changed outside Warden between the groups: Graphics driver: AMD Radeon RX 9070 XT changed."]
        );
        // The measurements are still shown.
        assert_eq!(v.measurements.len(), 2);
        // A Windows update counts the same way.
        let upd = HistoryItem {
            timestamp: T_CHANGE,
            restored_at: None,
            name: "Windows installed: 2026-12 Cumulative Update (KB5099999)".into(),
            original: String::new(),
            new_value: String::new(),
            since: None,
            note: Some("Installed by Windows Update".into()),
        };
        let v = judge_runs(&runs(&[100.0, 101.0, 102.0], &[100.5, 101.5, 102.5]), 3, &[game_mode(), upd]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "never No difference either: a confounder can hide an effect");
        assert!(v.confounders[0].contains("KB5099999"));
        assert_wording(&v);
    }

    #[test]
    fn confounded_by_setup_difference() {
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        for (i, x) in rs.iter_mut().enumerate() {
            x.context = Some(RunContext {
                recorded_at: x.imported_at,
                power_plan: Some(if i < 3 { "Balanced" } else { "Ultimate Performance" }.into()),
                ..Default::default()
            });
        }
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.confounders, vec!["Power plan differed: Balanced in Before, Ultimate Performance in After."]);
        // The same difference is the expected effect when the change under test is the power plan.
        let v = judge_runs(&rs, 3, &[change("High-performance power plan", T_CHANGE)]);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert!(v.caveats.iter().any(|c| c.starts_with("Power plan differed") && c.contains("change under test")));
        // Changed by hand (no Warden change), as described in "Test a change": also the change under test.
        let groups = vec![
            GroupSpec { label: "Before".into(), runs: vec![0, 1, 2] },
            GroupSpec { label: "After".into(), runs: vec![3, 4, 5] },
        ];
        let c = compare(&rs, &groups, 0, &[]).unwrap();
        assert_eq!(judge(&c, 0).outcome, Outcome::Inconclusive);
        let v = judge_stated(&c, 0, Some("Ultimate Performance power plan"));
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert!(v.confounders.is_empty());
        // A description that names something else explains nothing.
        assert_eq!(judge_stated(&c, 0, Some("New mouse")).outcome, Outcome::Inconclusive);
        // A driver setup difference is never explained by a Warden change.
        for (i, x) in rs.iter_mut().enumerate() {
            if let Some(ctx) = x.context.as_mut() {
                ctx.power_plan = None;
                ctx.graphics_drivers = vec![format!("GPU: {}", if i < 3 { "1.0" } else { "2.0" })];
            }
        }
        let v = judge_runs(&rs, 3, &[change("High-performance power plan", T_CHANGE)]);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.confounders[0].starts_with("Graphics driver differed"), "{:?}", v.confounders);
        assert_wording(&v);
        // The same driver change also recorded as an event: listed once.
        let drv = HistoryItem {
            timestamp: T_CHANGE + 50,
            restored_at: None,
            name: "Graphics driver: GPU changed".into(),
            original: "1.0".into(),
            new_value: "2.0".into(),
            since: Some(T_CHANGE - 50),
            note: None,
        };
        let v = judge_runs(&rs, 3, &[change("High-performance power plan", T_CHANGE), drv]);
        assert_eq!(v.confounders.len(), 1, "{:?}", v.confounders);
        assert!(v.confounders[0].starts_with("Changed outside Warden"));
    }

    #[test]
    fn memory_integrity_turned_on_by_an_update_between_groups_is_a_confounder() {
        // A Windows update can turn Memory integrity on between two groups of runs.
        let mut rs = runs(&[100.0, 101.0, 102.0], &[95.0, 96.0, 97.0]);
        for (i, x) in rs.iter_mut().enumerate() {
            x.context = Some(RunContext {
                recorded_at: x.imported_at,
                memory_integrity: Some(if i < 3 { "Off" } else { "On" }.into()),
                ..Default::default()
            });
        }
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.confounders, vec!["Memory integrity differed: Off in Before, On in After."]);
        assert_wording(&v);
    }

    #[test]
    fn confounded_by_a_second_warden_change() {
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let second = change("Disable network throttling", T_CHANGE + 10);
        let v = judge_runs(&rs, 3, &[game_mode(), second]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.change, None);
        assert!(v.reasons.contains(&SEVERAL_CHANGES.to_string()));
        assert_eq!(v.confounders.len(), 2);
        // Applied and undone between the groups: cancels out.
        let tried =
            HistoryItem { restored_at: Some(T_CHANGE + 50), ..change("Disable network throttling", T_CHANGE + 10) };
        let v = judge_runs(&rs, 3, &[game_mode(), tried]);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert!(v.caveats.iter().any(|c| c.contains("applied and undone")));
        // An undo of an earlier change is a change under test on its own.
        let earlier = HistoryItem { restored_at: Some(T_CHANGE), ..change("Windows Game Mode", 1_000) };
        let v = judge_runs(&rs, 3, &[earlier]);
        assert_eq!(v.outcome, Outcome::Benefit);
        assert_eq!(v.change.as_deref(), Some("Undo: Windows Game Mode"));
        // No Warden change: judged, with a caveat.
        let v = judge_runs(&rs, 3, &[]);
        assert_eq!(v.outcome, Outcome::Benefit);
        assert!(v.caveats.contains(&NO_WARDEN_CHANGE.to_string()));
        assert_wording(&v);
    }

    #[test]
    fn interleaved_and_reversed_groups() {
        // A "Before" run recorded after the change: on the wrong side.
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs[1].captured_at = Some(T_AFTER + 50);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.headline, HEAD_ORDER);
        assert!(v.reasons.contains(&INTERLEAVED_MIXED_STATE.to_string()));
        // "After" recorded before "Before".
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let flipped = vec![
            GroupSpec { label: "Before".into(), runs: vec![3, 4, 5] },
            GroupSpec { label: "After".into(), runs: vec![0, 1, 2] },
        ];
        let c = compare(&rs, &flipped, 0, &[game_mode()]).unwrap();
        let v = judge(&c, 0);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.reasons.contains(&REVERSED.to_string()));
        assert_wording(&v);
    }

    /// The guided test's way to 5 runs on each side: 3 before, 5 after, then
    /// the change is undone for the last 2 before runs.
    #[test]
    fn before_runs_recorded_after_undoing_the_change_count() {
        // 100 FPS on average in every run, with 1% lows that vary.
        let lows = |slow: f64, at: u64| spiky((1_000.0 - slow) / 99.0, slow, at);
        let mut rs: Vec<RunInput> = (0..3).map(|i| lows(20.0 + i as f64 * 10.0, T_BEFORE + i * 100)).collect();
        let after: Vec<RunInput> = (0..5).map(|i| lows(20.0 + (i % 3) as f64 * 10.0, T_AFTER + i * 100)).collect();
        let first: Vec<RunInput> = rs.iter().chain(&after[..3]).cloned().collect();
        assert_eq!(judge_runs(&first, 3, &[game_mode()]).runs_needed, Some(MIN_RUNS_NOISY));
        rs.extend((0..2).map(|i| lows(25.0 + i as f64 * 10.0, T_AFTER + 2_000 + i * 100)));
        rs.extend(after);
        let undone = HistoryItem { restored_at: Some(T_AFTER + 1_000), ..game_mode() };
        let v = judge_runs(&rs, 5, &[undone]);
        assert_eq!((v.outcome, v.runs_needed), (Outcome::NoDifference, None), "{v:#?}");
        // Without undoing it first, they aren't before runs.
        assert_eq!(judge_runs(&rs, 5, &[game_mode()]).headline, HEAD_ORDER);
    }

    #[test]
    fn mixed_metrics_are_inconclusive() {
        // Before: steady 10 ms (100 FPS, 1% low 100). After: mostly 8 ms with
        // 1% of 25 ms hitches: average FPS up, 1% low down, both beyond variation.
        let mut rs: Vec<RunInput> = (0..3).map(|i| r(100.0 + i as f64, T_BEFORE + i * 100)).collect();
        rs.extend((0..3).map(|i| spiky(8.0 - i as f64 * 0.05, 25.0, T_AFTER + i * 100)));
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive, "{v:#?}");
        assert_eq!(v.headline, HEAD_MIXED);
        assert!(v.reasons.contains(&MIXED.to_string()));
        // 1% low better beyond variation while average FPS is within it: a benefit.
        let mut rs: Vec<RunInput> = (0..3).map(|i| spiky(9.6 + i as f64 * 0.1, 30.0, T_BEFORE + i * 100)).collect();
        rs.extend((0..3).map(|i| r(98.0 + i as f64 * 2.0, T_AFTER + i * 100)));
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Benefit, "{v:#?}");
        assert_eq!(v.reasons, vec!["The 1% low was higher in every After run than in any Before run."]);
        assert!(v.headline.starts_with("Measured benefit on this PC (1% low +"), "{}", v.headline);
        assert_wording(&v);
    }

    #[test]
    fn comparison_warnings_block_a_verdict() {
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs[4].application = Some("Other.exe".into());
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert_eq!(v.headline, HEAD_NOT_ALIKE);
        assert!(v.reasons[0].starts_with(compare::W_APP), "{:?}", v.reasons);
        // Duration mismatch: one After run is twice as long.
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs[5] = run("long", "Game.exe", SourceFormat::PresentMon2, &[(PresentInterval, 1000.0 / 122.0, 4000)]);
        rs[5].captured_at = Some(T_AFTER + 200);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!(v.outcome, Outcome::Inconclusive);
        assert!(v.reasons[0].starts_with(compare::W_DURATION), "{:?}", v.reasons);
        // No shared kind at all.
        let mut rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        rs[3].series[0].kind = Some(crate::bench::model::MeasurementKind::DisplayInterval);
        let v = judge_runs(&rs, 3, &[game_mode()]);
        assert_eq!((v.outcome, v.headline.as_str()), (Outcome::Inconclusive, HEAD_NO_DATA));
        assert_wording(&v);
    }

    #[test]
    fn unknown_pair_and_labels() {
        let rs = runs(&[100.0, 101.0, 102.0], &[120.0, 121.0, 122.0]);
        let c = compare(&rs, &groups(3, 3), 0, &[]).unwrap();
        let v = judge(&c, 5);
        assert_eq!((v.outcome, v.headline.as_str()), (Outcome::Inconclusive, HEAD_NO_DATA));
        for o in [Outcome::Benefit, Outcome::NoDifference, Outcome::Worse, Outcome::Inconclusive] {
            assert!(!o.label().is_empty() && o.explain().ends_with('.'));
        }
        assert_eq!(Outcome::NoDifference.label(), "No measurable difference");
        assert_eq!(MIN_RUNS, 3);
    }
}
