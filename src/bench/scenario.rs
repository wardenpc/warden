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
//!   snapshot starts its own "setup unknown" period.
//! - A period boundary where the display mode changed is a different
//!   workload: its FPS isn't compared at all.
//! - Otherwise two neighbouring periods are compared only with at least
//!   [`MIN_RUNS`] runs each, and only called faster or slower when their
//!   average-FPS ranges don't overlap. Anything else is "within variation" or
//!   "not enough runs". The comparison never says the setup change caused it.

use super::context::{differences, RunContext};
use super::model::SessionMeta;
use super::trial::avg_fps;
use super::verdict::MIN_RUNS;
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
    let strip = |c: &RunContext| RunContext { recorded_at: 0, ..c.clone() };
    strip(a) == strip(b)
}

fn time(m: &SessionMeta) -> u64 {
    m.captured_at.unwrap_or(m.imported_at)
}

/// Pure: the history of one scenario.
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
            explain: "Some of these runs were imported before Warden recorded the setup, so what changed between \
                      them is unknown and they aren't compared."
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
    use crate::bench::model::{InvalidCounts, MeasurementKind, SeriesInfo, SourceFormat};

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
        let mut id = [0u8; 16];
        id[0] = n;
        SessionMeta {
            version: 1,
            id: Uuid::from_random_bytes(id),
            title: format!("run {n}"),
            game: game.into(),
            notes: String::new(),
            application: Some("cs2.exe".into()),
            format: SourceFormat::PresentMon2,
            tool_version: None,
            file_name: String::new(),
            file_size: 0,
            file_sha256: String::new(),
            imported_at: at,
            captured_at: None,
            dropped: Default::default(),
            series: vec![SeriesInfo {
                kind: Some(MeasurementKind::PresentInterval),
                frames: (fps * 60.0) as u64,
                invalid: InvalidCounts::default(),
                unavailable: 0,
                duration_s: 60.0,
            }],
            context: c.map(|mut c| {
                c.recorded_at = at;
                c
            }),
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

/// Fills a scratch data folder with synthetic runs, a test plan and two
/// network reports for on-screen checks. Ignored; writes only to the folder
/// named by `WARDEN_SEED_DIR` (never the real data folder).
#[cfg(test)]
mod seed {
    use crate::bench::context::RunContext;
    use crate::bench::model::{InvalidCounts, MeasurementKind, Series, SeriesInfo, Session, SessionMeta, SourceFormat};
    use crate::bench::{store, trial};
    use crate::ident::Uuid;

    fn session(title: &str, game: &str, at: u64, fps: f64, ctx: RunContext) -> Session {
        // Deterministic jitter around the target frame time, with a few spikes.
        let base = 1000.0 / fps;
        let frames: Vec<f32> = (0..(fps as usize * 60))
            .map(|i| {
                let wobble = ((i * 7919) % 100) as f64 / 100.0 - 0.5;
                let spike = if i % 997 == 0 { 2.5 } else { 1.0 };
                ((base + wobble * base * 0.2) * spike) as f32
            })
            .collect();
        let duration_s = frames.iter().map(|f| *f as f64).sum::<f64>() / 1000.0;
        let kind = Some(MeasurementKind::PresentInterval);
        Session {
            meta: SessionMeta {
                version: 1,
                id: Uuid::new_v4().unwrap(),
                title: title.into(),
                game: game.into(),
                notes: "Synthetic run for on-screen checks.".into(),
                application: Some("cs2.exe".into()),
                format: SourceFormat::PresentMon2,
                tool_version: None,
                file_name: format!("{title}.csv"),
                file_size: 1,
                file_sha256: format!("{:064x}", at),
                imported_at: at,
                captured_at: Some(at - 60),
                dropped: Default::default(),
                series: vec![SeriesInfo {
                    kind,
                    frames: frames.len() as u64,
                    invalid: InvalidCounts::default(),
                    unavailable: 0,
                    duration_s,
                }],
                context: Some(ctx),
            },
            series: vec![Series { kind, frames, invalid: InvalidCounts::default(), unavailable: 0 }],
        }
    }

    #[test]
    #[ignore]
    fn seed_scratch_data() {
        let Some(dir) = std::env::var_os("WARDEN_SEED_DIR").map(std::path::PathBuf::from) else {
            panic!("set WARDEN_SEED_DIR to a scratch Warden data folder");
        };
        let real = std::path::PathBuf::from(std::env::var_os("USERPROFILE").expect("USERPROFILE"))
            .join(r"AppData\Local\Warden");
        assert!(
            !dir.to_string_lossy().eq_ignore_ascii_case(&real.to_string_lossy()),
            "refusing to seed the real data folder"
        );
        let bench = store::bench_dir(&dir);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
        let ctx = |driver: &str, plan: &str| RunContext {
            recorded_at: 0,
            windows_build: Some("26200.9974".into()),
            power_plan: Some(plan.into()),
            game_mode: Some("On".into()),
            gpu_scheduling: Some("On".into()),
            game_capture: Some("Off".into()),
            memory_integrity: Some("On".into()),
            graphics_drivers: vec![format!("AMD Radeon RX 9070 XT: {driver}")],
            displays: vec!["AW2524HF 1920 × 1080 @ 500 Hz".into()],
        };
        let day = 86_400;
        let mut n = 0;
        let mut add = |title: &str, at: u64, fps: f64, c: RunContext| {
            let mut c = c;
            c.recorded_at = at;
            let s = session(title, "CS2", at, fps, c);
            store::save_session(&bench, &s, &Default::default()).unwrap();
            n += 1;
            s.meta.id
        };
        for (i, f) in [412.0, 418.0, 415.0].iter().enumerate() {
            add(
                &format!("CS2 bench week 1 #{}", i + 1),
                now - 14 * day + i as u64 * 300,
                *f,
                ctx("32.0.21013.1000", "Balanced"),
            );
        }
        for (i, f) in [396.0, 399.0, 394.0].iter().enumerate() {
            add(
                &format!("CS2 bench new driver #{}", i + 1),
                now - 7 * day + i as u64 * 300,
                *f,
                ctx("32.0.31035.1003", "Balanced"),
            );
        }
        // A test plan in progress: three "before" runs recorded today.
        let mut t = trial::Trial::new(
            "Ultimate Performance power plan",
            "CS2 workshop benchmark map, 1080p low, 60 s",
            now - 3_600,
        )
        .unwrap();
        for (i, f) in [395.0, 398.0, 397.0].iter().enumerate() {
            t.before.push(add(
                &format!("CS2 before plan #{}", i + 1),
                now - 3_000 + i as u64 * 300,
                *f,
                ctx("32.0.31035.1003", "Balanced"),
            ));
        }
        // The change, then three faster "after" runs on the new plan.
        t.change_at = Some(now - 2_000);
        for (i, f) in [407.0, 410.0, 408.0].iter().enumerate() {
            t.after.push(add(
                &format!("CS2 after plan #{}", i + 1),
                now - 1_800 + i as u64 * 300,
                *f,
                ctx("32.0.31035.1003", "Ultimate Performance"),
            ));
        }
        trial::save(&bench, &trial::Trials { list: vec![t], ..Default::default() }).unwrap();
        println!("seeded {n} runs and 1 test plan in {}", bench.display());

        // Two network reports with an adapter change between them.
        use crate::net_adapters::AdapterInfo;
        use crate::net_ping::PingStats;
        use crate::netreport::{PingInput, ReportInput, Source};
        let report = |avg: f64, adapter: &str, wifi: bool, at: u64, stamp: &str| {
            let input = ReportInput {
                generated_at: stamp.into(),
                ping: Some(PingInput {
                    target: "1.1.1.1".into(),
                    stats: PingStats {
                        last: Some(avg),
                        avg,
                        min: avg - 1.0,
                        max: avg + 6.0,
                        jitter: 0.8,
                        loss_pct: 0.0,
                        count: 120,
                    },
                    running: false,
                }),
                dns: Source::NotRun,
                trace: Source::NotRun,
                bloat: Source::NotRun,
                adapters: Source::Done(vec![AdapterInfo {
                    name: adapter.into(),
                    description: if wifi {
                        "RZ616 Wi-Fi 6E 160MHz".into()
                    } else {
                        "Realtek Gaming 2.5GbE Family Controller".into()
                    },
                    status: "Up".into(),
                    link_speed: Some(if wifi { "1.2 Gbps" } else { "2.5 Gbps" }.into()),
                    media: Some(if wifi { "Native 802.11" } else { "802.3" }.into()),
                    ipv4: vec!["192.168.1.20".into()],
                    gateways: vec!["192.168.1.1".into()],
                    dns_servers: vec!["1.1.1.1".into()],
                    is_primary: true,
                    ..Default::default()
                }]),
                conn: Source::NotRun,
            };
            let md = crate::netreport::build(&input);
            crate::net_history::snapshot(&input, md, at)
        };
        let nd = dir.join("network-reports");
        crate::net_history::save(&nd, &report(14.0, "Wi-Fi", true, now - 2 * day, "2026-12-11 20:10")).unwrap();
        crate::net_history::save(&nd, &report(6.0, "Ethernet", false, now - 600, "2026-12-13 04:50")).unwrap();
        println!("seeded 2 network reports in {}", nd.display());
    }
}
