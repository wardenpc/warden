//! Scenario history: the same test over time, split where the setup changed,
//! so a slowdown can be seen and lined up with what changed (v0.6 phase 6).
//!
//! A scenario is the sessions with the same game name (user-set) or, when
//! that's empty, the same application name from the capture file. Nothing
//! is detected from running programs.
//!
//! Rules (pure, tested):
//! - Runs are ordered by capture time (import time when unknown) and grouped
//!   into periods with identical recorded setups. A run without a setup
//!   snapshot, or with one that may not describe it ([`own_setups`]), starts
//!   its own "setup unknown" period.
//! - A period boundary where the display mode changed is a different
//!   workload: its FPS isn't compared at all.
//! - Otherwise two neighbouring periods are compared only with at least
//!   [`MIN_RUNS`] runs each, and only called faster or slower when their
//!   average-FPS ranges don't overlap and the averages are at least
//!   [`MIN_DIFF_PCT`] apart, as for a verdict. Anything else is "within variation" or
//!   "not enough runs". The comparison never says the setup change caused it.

use super::compare::{own_setup, HistoryItem};
use super::context::{differences, RunContext};
use super::model::SessionMeta;
use super::trial::avg_fps;
use super::verdict::{MIN_DIFF_PCT, MIN_RUNS};
use crate::ident::Uuid;

/// The scenario a session belongs to (None: no game or application name).
pub fn key(m: &SessionMeta) -> Option<String> {
    let g = m.game.trim();
    let name = if g.is_empty() { m.application.as_deref().unwrap_or("").trim() } else { g };
    (!name.is_empty()).then(|| name.to_lowercase())
}

/// Scenarios with at least two runs: (key, display name, run count), most runs first.
pub fn scenarios(lib: &[SessionMeta]) -> Vec<(String, String, usize)> {
    let mut out: Vec<(String, String, usize)> = Vec::new();
    for m in lib {
        let Some(k) = key(m) else { continue };
        match out.iter_mut().find(|(x, _, _)| *x == k) {
            Some(e) => e.2 += 1,
            None => {
                let name =
                    if m.game.trim().is_empty() { m.application.clone().unwrap_or_default() } else { m.game.clone() };
                out.push((k, name.trim().to_string(), 1));
            }
        }
    }
    out.retain(|e| e.2 >= 2);
    out.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.cmp(&b.1)));
    out
}

#[derive(Clone, Debug, PartialEq)]
pub struct Period {
    pub runs: Vec<Uuid>,
    pub first: u64,
    pub last: u64,
    /// Average FPS per run (runs without a usable series are left out).
    pub fps: Vec<f64>,
    /// None: the runs have no setup snapshot.
    pub context: Option<RunContext>,
}

impl Period {
    pub fn range(&self) -> Option<(f64, f64)> {
        let min = self.fps.iter().copied().fold(f64::INFINITY, f64::min);
        let max = self.fps.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        (!self.fps.is_empty()).then_some((min, max))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    Faster,
    Slower,
    WithinVariation,
    NotEnoughRuns,
    /// The display mode changed: a different workload.
    NotComparable,
    /// One side has no setup snapshot, so what changed is unknown.
    SetupUnknown,
}

impl Step {
    pub fn label(self) -> &'static str {
        match self {
            Step::Faster => "Faster",
            Step::Slower => "Slower",
            Step::WithinVariation => "Within variation",
            Step::NotEnoughRuns => "Not enough runs",
            Step::NotComparable => "Not comparable",
            Step::SetupUnknown => "Setup unknown",
        }
    }
}

/// What happened between two neighbouring periods.
#[derive(Clone, Debug, PartialEq)]
pub struct Boundary {
    /// "Power plan: Balanced → High performance".
    pub changes: Vec<String>,
    pub step: Step,
    pub explain: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct History {
    pub periods: Vec<Period>,
    /// `boundaries[i]` is between `periods[i]` and `periods[i + 1]`.
    pub boundaries: Vec<Boundary>,
    /// Index of the latest boundary that measured slower, if it's the latest comparable one.
    pub regression: Option<usize>,
}

fn same_setup(a: &RunContext, b: &RunContext) -> bool {
    // Runs saved before 0.9.1 don't say how the PC was powered: not a change.
    let power = a.power_source.is_some() && b.power_source.is_some();
    let strip = |c: &RunContext| RunContext {
        recorded_at: 0,
        power_source: c.power_source.clone().filter(|_| power),
        ..c.clone()
    };
    strip(a) == strip(b)
}

fn time(m: &SessionMeta) -> u64 {
    m.captured_at.unwrap_or(m.imported_at)
}

/// Pure: the sessions with only the setup snapshots that describe their run,
/// as Compare uses them. One taken long after the capture, or after a change
/// in `changes`, shows a later setup.
pub fn own_setups(lib: &[SessionMeta], changes: &[HistoryItem]) -> Vec<SessionMeta> {
    let own = |m: &SessionMeta| own_setup(m.context.as_ref(), m.captured_at, changes).cloned();
    lib.iter().map(|m| SessionMeta { context: own(m), ..m.clone() }).collect()
}

/// Pure: the history of one scenario (`lib` from [`own_setups`]).
pub fn history(lib: &[SessionMeta], scenario: &str) -> History {
    let mut runs: Vec<&SessionMeta> = lib.iter().filter(|m| key(m).as_deref() == Some(scenario)).collect();
    runs.sort_by_key(|m| (time(m), m.imported_at));
    let mut periods: Vec<Period> = Vec::new();
    for m in runs {
        let joins = periods.last().is_some_and(|p| match (&p.context, &m.context) {
            (Some(a), Some(b)) => same_setup(a, b),
            _ => false,
        });
        let fps = avg_fps(m);
        if joins {
            let p = periods.last_mut().expect("checked");
            p.runs.push(m.id);
            p.last = time(m);
            p.fps.extend(fps);
            // Known from this run on: later runs are compared with it, so battery
            // and plugged-in runs don't both join a period that didn't say.
            if let (Some(c), Some(new)) = (&mut p.context, &m.context) {
                c.power_source = c.power_source.take().or_else(|| new.power_source.clone());
            }
        } else {
            periods.push(Period {
                runs: vec![m.id],
                first: time(m),
                last: time(m),
                fps: fps.into_iter().collect(),
                context: m.context.clone(),
            });
        }
    }
    let boundaries: Vec<Boundary> = periods.windows(2).map(|w| boundary(&w[0], &w[1])).collect();
    let regression = boundaries
        .iter()
        .rposition(|b| matches!(b.step, Step::Faster | Step::Slower))
        .filter(|&i| boundaries[i].step == Step::Slower);
    History { periods, boundaries, regression }
}

fn boundary(a: &Period, b: &Period) -> Boundary {
    let (Some(ca), Some(cb)) = (&a.context, &b.context) else {
        return Boundary {
            changes: Vec::new(),
            step: Step::SetupUnknown,
            explain: "Warden doesn't know the setup of some of these runs. They were imported before Warden recorded \
                      it, more than 2 hours after they were captured, or after something had changed. What changed \
                      between them is unknown, so they aren't compared."
                .into(),
        };
    };
    let diffs = differences(&[ca], &[cb]);
    let changes: Vec<String> =
        diffs.iter().map(|d| format!("{}: {} → {}", d.setting, d.baseline, d.compared)).collect();
    if diffs.iter().any(|d| d.setting == "Display mode") {
        return Boundary {
            changes,
            step: Step::NotComparable,
            explain: "The display mode changed, so the game drew a different number of pixels or frames: a different \
                      workload. These periods aren't compared."
                .into(),
        };
    }
    let (Some(ra), Some(rb)) = (a.range(), b.range()) else {
        return Boundary { changes, step: Step::NotEnoughRuns, explain: "No usable frame data on one side.".into() };
    };
    if a.fps.len() < MIN_RUNS || b.fps.len() < MIN_RUNS {
        return Boundary {
            changes,
            step: Step::NotEnoughRuns,
            explain: format!(
                "{} and {} runs. At least {MIN_RUNS} runs on each side are needed to tell a change from run-to-run \
                 variation.",
                a.fps.len(),
                b.fps.len()
            ),
        };
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let (ma, mb) = (mean(&a.fps), mean(&b.fps));
    let pct = (mb - ma) / ma * 100.0;
    let apart = rb.0 > ra.1 || rb.1 < ra.0;
    if apart && pct.abs() < MIN_DIFF_PCT {
        return Boundary {
            changes,
            step: Step::WithinVariation,
            explain: format!(
                "Average FPS {ma:.1} → {mb:.1} ({pct:+.1}%). A difference under {MIN_DIFF_PCT}% is too small to call \
                 faster or slower."
            ),
        };
    }
    let (step, word) = if rb.0 > ra.1 {
        (Step::Faster, "higher")
    } else if rb.1 < ra.0 {
        (Step::Slower, "lower")
    } else {
        return Boundary {
            changes,
            step: Step::WithinVariation,
            explain: format!(
                "Average FPS {ma:.1} → {mb:.1} ({pct:+.1}%), but the runs overlap ({:.1}–{:.1} vs {:.1}–{:.1}), so \
                 the difference is within run-to-run variation.",
                ra.0, ra.1, rb.0, rb.1
            ),
        };
    };
    let cause = if changes.is_empty() {
        "No recorded setting changed, so something Warden doesn't record (game update, game settings, background \
         programs, temperature) may explain it."
    } else {
        "The setup also changed (listed); that may explain it, but it isn't proof."
    };
    Boundary {
        changes,
        step,
        explain: format!(
            "Average FPS {ma:.1} → {mb:.1} ({pct:+.1}%), {word} than every earlier run in this period. Average FPS \
             only; compare the runs for 1% lows. {cause}"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::store::tests::run_meta;

    fn ctx(driver: &str, display: &str) -> Option<RunContext> {
        Some(RunContext {
            recorded_at: 1,
            power_plan: Some("Balanced".into()),
            graphics_drivers: vec![format!("GPU: {driver}")],
            displays: vec![display.into()],
            ..Default::default()
        })
    }

    fn run(n: u8, game: &str, at: u64, fps: f64, c: Option<RunContext>) -> SessionMeta {
        SessionMeta {
            game: game.into(),
            application: Some("cs2.exe".into()),
            context: c.map(|mut c| {
                c.recorded_at = at;
                c
            }),
            ..run_meta(n, at, fps)
        }
    }

    const D: &str = "AW 1920 × 1080 @ 500 Hz";

    #[test]
    fn keys_and_scenarios() {
        let lib = vec![
            run(1, "CS2", 1, 100.0, None),
            run(2, " cs2 ", 2, 100.0, None),
            run(3, "", 3, 100.0, None), // falls back to cs2.exe
            run(4, "Valorant", 4, 100.0, None),
        ];
        assert_eq!(key(&lib[1]).as_deref(), Some("cs2"));
        assert_eq!(key(&lib[2]).as_deref(), Some("cs2.exe"));
        let s = scenarios(&lib);
        assert_eq!(s.len(), 1, "single-run scenarios left out");
        assert_eq!((s[0].0.as_str(), s[0].2), ("cs2", 2));
    }

    #[test]
    fn driver_update_then_slower_is_a_regression_without_blame() {
        let mut lib = Vec::new();
        for (i, f) in [300.0, 302.0, 301.0].iter().enumerate() {
            lib.push(run(i as u8, "CS2", 100 + i as u64, *f, ctx("1.0", D)));
        }
        for (i, f) in [280.0, 282.0, 281.0].iter().enumerate() {
            lib.push(run(10 + i as u8, "CS2", 200 + i as u64, *f, ctx("2.0", D)));
        }
        let h = history(&lib, "cs2");
        assert_eq!(h.periods.len(), 2);
        assert_eq!(h.boundaries[0].step, Step::Slower);
        assert_eq!(h.regression, Some(0));
        assert!(h.boundaries[0].changes[0].starts_with("Graphics driver"));
        assert!(h.boundaries[0].explain.contains("isn't proof"));
    }

    #[test]
    fn overlap_few_runs_display_change_and_unknown_setup() {
        let mut lib = Vec::new();
        for (i, f) in [300.0, 310.0, 305.0].iter().enumerate() {
            lib.push(run(i as u8, "CS2", 100 + i as u64, *f, ctx("1.0", D)));
        }
        for (i, f) in [306.0, 312.0, 308.0].iter().enumerate() {
            lib.push(run(10 + i as u8, "CS2", 200 + i as u64, *f, ctx("2.0", D)));
        }
        let h = history(&lib, "cs2");
        assert_eq!(h.boundaries[0].step, Step::WithinVariation);
        assert_eq!(h.regression, None);

        lib.push(run(20, "CS2", 300, 200.0, ctx("2.0", "AW 1440 × 1080 @ 500 Hz")));
        let h = history(&lib, "cs2");
        assert_eq!(h.boundaries[1].step, Step::NotComparable, "different workload never compared");

        lib.push(run(21, "CS2", 400, 200.0, None));
        lib.push(run(22, "CS2", 500, 100.0, None));
        let h = history(&lib, "cs2");
        assert_eq!(h.boundaries[2].step, Step::SetupUnknown);
        assert_eq!(h.periods.len(), 5, "runs without a setup never join a period");

        let two = vec![run(1, "X", 1, 100.0, ctx("1", D)), run(2, "X", 2, 50.0, ctx("2", D))];
        assert_eq!(history(&two, "x").boundaries[0].step, Step::NotEnoughRuns);
    }

    /// As in a verdict, whatever the ranges do.
    #[test]
    fn under_one_percent_is_not_called_slower() {
        let two = |second: [f64; 3]| {
            let mut lib = Vec::new();
            for (i, f) in [600.0, 600.5, 601.0].iter().enumerate() {
                lib.push(run(i as u8, "CS2", 100 + i as u64, *f, ctx("1.0", D)));
            }
            for (i, f) in second.iter().enumerate() {
                lib.push(run(10 + i as u8, "CS2", 200 + i as u64, *f, ctx("2.0", D)));
            }
            history(&lib, "cs2")
        };
        let h = two([597.0, 597.5, 598.0]);
        assert_eq!((h.boundaries[0].step, h.regression), (Step::WithinVariation, None));
        assert!(h.boundaries[0].explain.contains("under 1% is too small"), "{}", h.boundaries[0].explain);
        assert!(!h.boundaries[0].explain.contains("overlap"), "they don't");
        let h = two([590.0, 590.5, 591.0]);
        assert_eq!((h.boundaries[0].step, h.regression), (Step::Slower, Some(0)));
    }

    /// Three runs captured before a driver update but imported after it carry
    /// the new driver's snapshot: they never join the runs made on it.
    #[test]
    fn a_setup_read_after_a_change_or_hours_later_is_not_the_runs_own() {
        let t = 1_000_000;
        let mut lib: Vec<SessionMeta> =
            (0..6).map(|i| run(i, "CS2", t + i as u64 * 60, 300.0, ctx("2.0", D))).collect();
        for (i, m) in lib.iter_mut().enumerate() {
            m.captured_at = Some(m.imported_at);
            if i < 3 {
                m.imported_at = t + 200;
                m.context.as_mut().unwrap().recorded_at = t + 200;
            }
        }
        let update = HistoryItem {
            timestamp: t + 150,
            restored_at: None,
            name: "Graphics driver changed".into(),
            original: "1.0".into(),
            new_value: "2.0".into(),
            since: None,
            note: None,
        };
        assert_eq!(history(&own_setups(&lib, &[]), "cs2").periods.len(), 1, "nothing changed: one setup");
        let h = history(&own_setups(&lib, &[update]), "cs2");
        assert_eq!(h.periods.len(), 4);
        assert!(h.periods[..3].iter().all(|p| p.context.is_none()));
        assert_eq!((h.boundaries[2].step, h.periods[3].runs.len()), (Step::SetupUnknown, 3));
        // Imported a day later: the snapshot says nothing about the run.
        lib[0].context.as_mut().unwrap().recorded_at = t + 86_400;
        assert!(own_setups(&lib, &[])[0].context.is_none());
        assert!(lib[0].context.is_some(), "the saved session keeps it");
    }

    #[test]
    fn runs_from_before_power_was_recorded_are_the_same_setup() {
        let on = |s: &str| RunContext { power_source: Some(s.into()), ..ctx("1.0", D).unwrap() };
        let old = RunContext { power_source: None, ..ctx("1.0", D).unwrap() };
        assert!(same_setup(&old, &on("Plugged in")) && same_setup(&on("Battery"), &old));
        assert!(!same_setup(&on("Battery"), &on("Plugged in")));
        // One that doesn't say never joins battery and plugged-in runs together.
        let lib: Vec<SessionMeta> = [old, on("Battery"), on("Plugged in")]
            .into_iter()
            .enumerate()
            .map(|(i, c)| run(i as u8, "CS2", 100 + i as u64 * 1000, 300.0, Some(c)))
            .collect();
        assert_eq!(history(&lib, "cs2").periods.len(), 2);
    }

    #[test]
    fn same_setup_ignores_record_time_and_recovery_is_reported() {
        let lib: Vec<SessionMeta> =
            (0..4).map(|i| run(i, "CS2", 100 + i as u64 * 1000, 300.0, ctx("1.0", D))).collect();
        let h = history(&lib, "cs2");
        assert_eq!(h.periods.len(), 1);
        assert!(h.boundaries.is_empty());
        // Slower then back to faster: the latest comparable step is faster: no regression.
        let mut lib = Vec::new();
        for (p, (drv, f)) in [("1", 300.0), ("2", 250.0), ("3", 300.0)].iter().enumerate() {
            for i in 0..3u8 {
                lib.push(run(p as u8 * 10 + i, "CS2", (p * 100 + i as usize) as u64, f + i as f64, ctx(drv, D)));
            }
        }
        let h = history(&lib, "cs2");
        assert_eq!((h.boundaries[0].step, h.boundaries[1].step), (Step::Slower, Step::Faster));
        assert_eq!(h.regression, None);
    }
}
