//! Periodic hitch detector (0.8; research C11.1). Pure.
//!
//! Takes the Warden-defined frame-time spikes of one series (frames at or
//! above 2.5 x the median, see `metrics::spikes`) and asks whether they come at
//! a regular spacing. Spikes every 1 s, 5 s or 60 s point to something on a
//! timer (a monitoring tool polling sensors, an RGB utility, a scheduled task)
//! rather than to the game's own work. It is a pattern, never proof: the
//! wording says so, and nothing here names a program (Warden can't see which
//! program ran, by design).
//!
//! Method:
//! 1. Spike frames closer than `MERGE_S` to the previous one join the same
//!    hitch (one stall often spans a few frames).
//! 2. With at least `MIN_EVENTS` hitches, the gaps between hitch starts are
//!    compared with their median gap P. A gap "fits" when it is within
//!    max(`TOL_ABS_S`, `TOL_REL` x P) of 1, 2 or 3 x P (a missed beat).
//! 3. Periodic when at least `MIN_FIT` of the gaps fit and at least
//!    `MIN_SINGLE` of them are a single period. P below `MIN_PERIOD_S` is
//!    not judged (that is frame pacing, not a timer).
//!
//! The thresholds are Warden's own (no published standard exists); the tests
//! show that randomly spaced spikes don't pass them.

/// Spikes closer than this (s) belong to one hitch.
pub const MERGE_S: f64 = 0.1;
/// Fewest hitches before a pattern is looked for.
pub const MIN_EVENTS: usize = 6;
/// Shortest period judged (s).
pub const MIN_PERIOD_S: f64 = 0.25;
/// Gap tolerance: absolute (s) and relative to the period.
pub const TOL_ABS_S: f64 = 0.05;
pub const TOL_REL: f64 = 0.08;
/// Share of gaps that must fit a multiple of the period.
pub const MIN_FIT: f64 = 0.8;
/// Gaps of exactly one period needed.
pub const MIN_SINGLE: usize = 4;

#[derive(Clone, Debug, PartialEq)]
pub enum HitchPattern {
    /// Fewer than `MIN_EVENTS` hitches.
    TooFew {
        events: usize,
    },
    /// Hitches closer together than `MIN_PERIOD_S` on average.
    TooDense {
        events: usize,
    },
    /// No regular spacing.
    Irregular {
        events: usize,
    },
    Periodic(Periodic),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Periodic {
    /// Mean period of the fitting gaps (s).
    pub period_s: f64,
    pub events: usize,
    /// Gaps that fit a multiple of the period, out of `gaps`.
    pub fitting: usize,
    pub gaps: usize,
}

/// End time (s, running sum of frame times) of each spike frame.
pub fn spike_end_times(frames: &[f32], spike_indices: &[usize]) -> Vec<f64> {
    let mut out = Vec::with_capacity(spike_indices.len());
    let mut acc = 0.0f64;
    let mut next = spike_indices.iter().peekable();
    for (i, v) in frames.iter().enumerate() {
        acc += *v as f64;
        while next.peek() == Some(&&i) {
            out.push(acc / 1000.0);
            next.next();
        }
    }
    out
}

/// Start times of hitches (spikes merged within `MERGE_S`). Input ascending.
fn events(spike_times: &[f64]) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    let mut last = f64::NEG_INFINITY;
    for &t in spike_times {
        if t - last > MERGE_S {
            out.push(t);
        }
        last = t;
    }
    out
}

fn median(v: &[f64]) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let n = s.len();
    if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

/// Pure: the pattern of one series' spikes (end times in seconds, ascending).
pub fn detect(spike_times: &[f64]) -> HitchPattern {
    let ev = events(spike_times);
    let n = ev.len();
    if n < MIN_EVENTS {
        return HitchPattern::TooFew { events: n };
    }
    let gaps: Vec<f64> = ev.windows(2).map(|w| w[1] - w[0]).collect();
    let p = median(&gaps);
    if p < MIN_PERIOD_S {
        return HitchPattern::TooDense { events: n };
    }
    let tol = TOL_ABS_S.max(TOL_REL * p);
    let (mut fitting, mut single, mut sum_gap, mut sum_k) = (0usize, 0usize, 0.0, 0.0);
    for &g in &gaps {
        let k = (g / p).round();
        if (1.0..=3.0).contains(&k) && (g - k * p).abs() <= tol {
            fitting += 1;
            sum_gap += g;
            sum_k += k;
            if k == 1.0 {
                single += 1;
            }
        }
    }
    if (fitting as f64) < MIN_FIT * gaps.len() as f64 || single < MIN_SINGLE {
        return HitchPattern::Irregular { events: n };
    }
    HitchPattern::Periodic(Periodic { period_s: sum_gap / sum_k, events: n, fitting, gaps: gaps.len() })
}

/// "1.0 s", "5.0 s", "1 min 0 s".
pub fn period_text(s: f64) -> String {
    if s >= 60.0 {
        let total = s.round() as u64;
        format!("{} min {} s", total / 60, total % 60)
    } else {
        format!("{s:.1} s")
    }
}

/// One-line summary for the session view.
pub fn summary(p: &HitchPattern) -> String {
    match p {
        HitchPattern::TooFew { events } => format!(
            "{events} hitch{} in this run: too few to look for a regular pattern (at least {MIN_EVENTS} are needed).",
            if *events == 1 { "" } else { "es" }
        ),
        HitchPattern::TooDense { events } => format!(
            "{events} hitches, mostly less than {MIN_PERIOD_S} s apart: that is uneven frame pacing rather than \
             something on a timer, so no pattern is looked for."
        ),
        HitchPattern::Irregular { events } => {
            format!("{events} hitches with no regular spacing. Nothing points to a program running on a timer.")
        }
        HitchPattern::Periodic(x) => format!(
            "Hitches about every {} ({} of {} gaps fit). A regular pattern like this often comes from a background \
             program polling hardware, such as a monitoring, sensor or RGB tool, or a timed task. Close monitoring \
             tools and capture again to check. This is a pattern, not proof.",
            period_text(x.period_s),
            x.fitting,
            x.gaps
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Deterministic pseudo-random numbers in [0, 1) (no extra dependency).
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self) -> f64 {
            self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
    }

    /// Frames at `base` ms with a `spike` ms frame every `every_s` seconds,
    /// small jitter, optional skipped beats.
    fn run(base: f32, every_s: f64, secs: f64, skip: &[usize], seed: u64) -> Vec<f32> {
        let mut rng = Lcg(seed);
        let mut frames = Vec::new();
        let (mut t, mut next, mut beat) = (0.0f64, every_s, 0usize);
        while t < secs {
            let mut f = base + (rng.next() as f32 - 0.5) * 0.6;
            if t >= next {
                if !skip.contains(&beat) {
                    f = base * 6.0;
                }
                beat += 1;
                next += every_s;
            }
            t += f as f64 / 1000.0;
            frames.push(f);
        }
        frames
    }

    fn pattern(frames: &[f32]) -> HitchPattern {
        let a = crate::bench::metrics::analyze(frames, None).unwrap();
        detect(&spike_end_times(frames, &a.metrics.spikes.indices))
    }

    #[test]
    fn a_one_second_poller_is_found() {
        let frames = run(6.9, 1.0, 60.0, &[], 1);
        match pattern(&frames) {
            HitchPattern::Periodic(p) => {
                assert!((p.period_s - 1.0).abs() < 0.02, "{p:?}");
                assert!(p.events >= 55);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn missed_beats_still_fit() {
        let frames = run(16.7, 5.0, 120.0, &[3, 9, 15], 2);
        match pattern(&frames) {
            HitchPattern::Periodic(p) => {
                assert!((p.period_s - 5.0).abs() < 0.1, "{p:?}");
                assert!(p.fitting == p.gaps, "{p:?}");
            }
            other => panic!("{other:?}"),
        }
        assert!(summary(&pattern(&frames)).contains("about every 5.0 s"));
    }

    #[test]
    fn random_spikes_are_not_periodic() {
        // Exponential gaps (a Poisson process), many seeds and rates.
        for seed in 1..40u64 {
            let mut rng = Lcg(seed);
            let mean = 0.5 + rng.next() * 5.0;
            let mut t = 0.0;
            let mut times = Vec::new();
            while times.len() < 60 {
                t += -mean * (1.0 - rng.next()).ln();
                times.push(t);
            }
            assert!(!matches!(detect(&times), HitchPattern::Periodic(_)), "seed {seed} mean {mean}");
        }
    }

    #[test]
    fn few_dense_and_clustered_spikes() {
        assert_eq!(detect(&[1.0, 2.0, 3.0]), HitchPattern::TooFew { events: 3 });
        // Six spikes in one burst are one hitch.
        assert_eq!(detect(&[1.0, 1.01, 1.03, 1.05, 1.07, 1.09]), HitchPattern::TooFew { events: 1 });
        let dense: Vec<f64> = (0..100).map(|i| i as f64 * 0.15).collect();
        assert_eq!(detect(&dense), HitchPattern::TooDense { events: 100 });
        assert_eq!(detect(&[]), HitchPattern::TooFew { events: 0 });
    }

    #[test]
    fn a_clean_run_has_no_pattern() {
        let frames: Vec<f32> = (0..20_000).map(|i| 6.9 + (i % 7) as f32 * 0.05).collect();
        assert_eq!(pattern(&frames), HitchPattern::TooFew { events: 0 });
    }

    #[test]
    fn end_times_follow_the_running_sum() {
        let t = spike_end_times(&[10.0, 20.0, 30.0, 40.0], &[1, 3]);
        assert_eq!(t, vec![0.03, 0.1]);
    }

    #[test]
    fn period_wording() {
        assert_eq!(period_text(1.04), "1.0 s");
        assert_eq!(period_text(60.2), "1 min 0 s");
        assert!(summary(&HitchPattern::TooFew { events: 1 }).starts_with("1 hitch in"));
    }

    /// A synthetic PresentMon export through the real importer.
    #[test]
    fn synthetic_export_with_a_poller() {
        use crate::bench::parse::{parse_file, ImportControl};
        let p =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bench/SYNTHETIC-periodic-hitch.csv");
        let f = parse_file(&p, &ImportControl::default()).unwrap();
        let s = &f.apps[0].series[0];
        match pattern(&s.frames) {
            HitchPattern::Periodic(x) => {
                assert!((x.period_s - 1.0).abs() < 0.03, "{x:?}");
                assert_eq!(x.events, 29);
            }
            other => panic!("{other:?}"),
        }
    }

    /// Real Genshin captures from a reference PC: no false periodic pattern on real
    /// gameplay spikes (the result is printed too).
    #[test]
    fn real_captures() {
        use crate::bench::parse::{parse_file, ImportControl};
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/bench/real");
        for name in ["REAL-presentmon-genshin-2026-12-12.csv", "REAL-capframex-genshin-2026-12-12.csv"] {
            let p = dir.join(name);
            if !p.exists() {
                println!("NOTE: {name} not present; skipped.");
                continue;
            }
            let ctl = ImportControl::default();
            let f = parse_file(&p, &ctl).unwrap();
            let app = f.apps.iter().find(|a| a.label.starts_with("GenshinImpact")).expect("Genshin in the export");
            for s in &app.series {
                let a = crate::bench::metrics::analyze(&s.frames, s.kind).unwrap();
                let pat = detect(&spike_end_times(&s.frames, &a.metrics.spikes.indices));
                println!("{name} {:?}: {} spikes -> {pat:?}", s.kind, a.metrics.spikes.indices.len());
                // Recorded result (2026-12-14): no regular spacing in either capture.
                assert!(matches!(pat, HitchPattern::Irregular { .. }), "{name}: {pat:?}");
            }
        }
    }
}
