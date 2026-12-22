//! Wi-Fi scan-spike detector: pure correlation (0.9.0, network plan "Should").
//!
//! While the latency monitor runs on a Wi-Fi link, Windows reports each Wi-Fi
//! scan it finishes (`net_scanwatch`). Some Wi-Fi adapters stop passing
//! traffic for a moment while they scan other channels, which shows up as a
//! lag spike roughly every minute. This module counts lag spikes and how many
//! of them lined up with a scan, and decides whether there is enough data to
//! say so. No Windows calls here: everything is unit-tested on fake timelines.
//!
//! - A spike is a reply slower than `max(2 x median, median + 20 ms)`, the
//!   median taken over the recent replies before it. Back-to-back slow
//!   replies are one spike (one scan can delay two or three pings).
//! - Windows reports a scan when it ends, and the delay happens while the
//!   adapter is off-channel, so a spike "came right after a scan" when it
//!   started from `SCAN_BEFORE` before the scan report to `SCAN_AFTER` after.
//! - Spikes line up with scans by chance too. The verdict compares the share
//!   of spikes near a scan with the share of the run that lies near a scan.

use std::collections::VecDeque;
use std::time::Duration;

/// Replies the median is taken over (30 s at one ping every 0.5 s).
const BASELINE_LEN: usize = 60;
/// Replies needed before any spike is judged.
const MIN_BASELINE: usize = 10;
/// A spike is at least this many ms above the median...
const SPIKE_ABOVE_MS: f64 = 20.0;
/// ...and at least this many times the median.
const SPIKE_FACTOR: f64 = 2.0;
/// A spike this long before a scan report still counts (the scan was running).
pub const SCAN_BEFORE: Duration = Duration::from_secs(5);
/// A spike this long after a scan report still counts.
pub const SCAN_AFTER: Duration = Duration::from_secs(2);
/// Spikes needed before Warden says anything about scans.
pub const MIN_SPIKES: usize = 5;
/// Spikes near a scan needed for the "linked" verdict.
pub const MIN_NEAR: usize = 3;
/// A longer wait than this between two pings is time nothing was measured (the
/// PC slept, or the address couldn't be looked up).
const MAX_GAP: Duration = Duration::from_secs(10);
/// Memory bound for long runs (hours of monitoring stay far below this).
const MAX_EVENTS: usize = 20_000;

/// Spikes and scans of one latency-monitor run. Times are offsets from the
/// start of the run.
#[derive(Clone, Debug, Default)]
pub struct SpikeTracker {
    recent: VecDeque<f64>,
    in_spike: bool,
    spikes: Vec<Duration>,
    scans: Vec<Duration>,
    first: Option<Duration>,
    last: Option<Duration>,
    /// Time inside gaps longer than `MAX_GAP`.
    unmeasured: Duration,
}

/// What the run shows so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Fewer than `MIN_SPIKES` spikes, or no scan seen yet.
    NotEnough,
    /// Clearly more spikes near a scan than chance would give.
    Linked,
    /// More spikes near a scan than chance would give, but not most of them, or
    /// too few to tell.
    Partly,
    /// Spikes near scans about as often as chance would give.
    NotLinked,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Summary {
    /// Lag spikes (M).
    pub spikes: usize,
    /// Of those, the ones near a Wi-Fi scan (N).
    pub near_scan: usize,
    /// Wi-Fi scans Windows reported during the run.
    pub scans: usize,
    /// Share (0..1) of the measured time that lies near a scan: what chance would give.
    pub chance: f64,
    pub verdict: Verdict,
}

impl SpikeTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// One ping sent at `t` (None = no reply). Lost pings are not spikes and
    /// do not end one.
    pub fn add_sample(&mut self, t: Duration, rtt_ms: Option<f64>) {
        self.first.get_or_insert(t);
        let gap = t.saturating_sub(self.last.unwrap_or(t));
        if gap > MAX_GAP {
            self.unmeasured += gap;
        }
        self.last = Some(t);
        let Some(v) = rtt_ms else { return };
        let spike = self.recent.len() >= MIN_BASELINE && v > threshold(median(&self.recent));
        if spike && !self.in_spike && self.spikes.len() < MAX_EVENTS {
            self.spikes.push(t);
        }
        self.in_spike = spike;
        if self.recent.len() >= BASELINE_LEN {
            self.recent.pop_front();
        }
        self.recent.push_back(v);
    }

    /// Windows reported a finished (or failed) Wi-Fi scan at `t`.
    pub fn add_scan(&mut self, t: Duration) {
        if self.scans.len() < MAX_EVENTS {
            self.scans.push(t);
        }
    }

    pub fn summary(&self) -> Summary {
        let mut scans = self.scans.clone();
        scans.sort();
        let near_scan = self.spikes.iter().filter(|&&s| near_any(s, &scans)).count();
        let chance = match (self.first, self.last) {
            (Some(a), Some(b)) if b > a + self.unmeasured => {
                (covered(&scans, a, b).as_secs_f64() / (b - a - self.unmeasured).as_secs_f64()).min(1.0)
            }
            _ => 0.0,
        };
        let spikes = self.spikes.len();
        let verdict = if spikes < MIN_SPIKES || scans.is_empty() {
            Verdict::NotEnough
        } else {
            let share = near_scan as f64 / spikes as f64;
            if near_scan >= MIN_NEAR && share >= 0.5 && share >= 2.0 * chance {
                Verdict::Linked
            } else if near_scan > 0 && share >= 2.0 * chance {
                Verdict::Partly
            } else {
                Verdict::NotLinked
            }
        };
        Summary { spikes, near_scan, scans: scans.len(), chance, verdict }
    }
}

fn median(v: &VecDeque<f64>) -> f64 {
    let mut s: Vec<f64> = v.iter().copied().collect();
    s.sort_by(|a, b| a.total_cmp(b));
    let n = s.len();
    if n == 0 {
        0.0
    } else if n % 2 == 1 {
        s[n / 2]
    } else {
        (s[n / 2 - 1] + s[n / 2]) / 2.0
    }
}

/// Slowest reply that is not a spike, for a given median.
pub fn threshold(median_ms: f64) -> f64 {
    (SPIKE_FACTOR * median_ms).max(median_ms + SPIKE_ABOVE_MS)
}

/// The spike at `s` lies within a scan's window. `scans` is sorted.
fn near_any(s: Duration, scans: &[Duration]) -> bool {
    // First scan reported at or after s - SCAN_AFTER; the spike is near it if
    // that report is no later than s + SCAN_BEFORE.
    let from = s.saturating_sub(SCAN_AFTER);
    let i = scans.partition_point(|&c| c < from);
    scans.get(i).is_some_and(|&c| c <= s + SCAN_BEFORE)
}

/// Time between `a` and `b` that lies inside a scan window. `scans` is sorted.
fn covered(scans: &[Duration], a: Duration, b: Duration) -> Duration {
    let mut total = Duration::ZERO;
    let mut end = a; // everything before `end` is already counted
    for &c in scans {
        let lo = c.saturating_sub(SCAN_BEFORE).max(end);
        let hi = (c + SCAN_AFTER).min(b);
        if hi > lo {
            total += hi - lo;
            end = hi;
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }

    /// `secs` of pings every 0.5 s at `base` ms, with `spike_ms` replies at
    /// the given sample times (ms) and scan reports at `scans` (ms).
    fn run(secs: u64, base: f64, spikes: &[u64], spike_ms: f64, scans: &[u64]) -> Summary {
        let mut tr = SpikeTracker::new();
        let mut sc = scans.to_vec();
        sc.sort();
        let mut next = 0;
        for i in 0..secs * 2 {
            let t = i * 500;
            while next < sc.len() && sc[next] <= t {
                tr.add_scan(ms(sc[next]));
                next += 1;
            }
            let v = if spikes.contains(&t) { spike_ms } else { base };
            tr.add_sample(ms(t), Some(v));
        }
        tr.summary()
    }

    #[test]
    fn threshold_is_double_or_plus_twenty() {
        assert_eq!(threshold(5.0), 25.0); // +20 wins on a fast link
        assert_eq!(threshold(20.0), 40.0); // equal
        assert_eq!(threshold(40.0), 80.0); // x2 wins on a slow link
    }

    #[test]
    fn spikes_every_minute_after_scans_are_linked() {
        // Scan reports at 61 s, 121 s, ...; the spike happens a second before
        // each report, while the adapter is scanning.
        let scans: Vec<u64> = (1..=6).map(|k| k * 60_000 + 1_000).collect();
        let spikes: Vec<u64> = (1..=6).map(|k| k * 60_000).collect();
        let s = run(400, 12.0, &spikes, 150.0, &scans);
        assert_eq!((s.spikes, s.near_scan, s.scans), (6, 6, 6));
        assert!(s.chance > 0.05 && s.chance < 0.15, "{}", s.chance);
        assert_eq!(s.verdict, Verdict::Linked);
    }

    #[test]
    fn spikes_away_from_scans_are_not_linked() {
        let scans: Vec<u64> = (1..=6).map(|k| k * 60_000).collect();
        let spikes: Vec<u64> = (1..=6).map(|k| k * 60_000 + 30_000).collect();
        let s = run(400, 12.0, &spikes, 150.0, &scans);
        assert_eq!((s.spikes, s.near_scan), (6, 0));
        assert_eq!(s.verdict, Verdict::NotLinked);
    }

    #[test]
    fn more_than_chance_but_not_most_is_said_as_that() {
        // One scan a minute covers about 12% of the run; 4 of 10 spikes is 40%.
        let scans: Vec<u64> = (1..=10).map(|k| k * 60_000).collect();
        let mut spikes: Vec<u64> = (1..=4).map(|k| k * 60_000 - 1_000).collect();
        spikes.extend((4..10).map(|k| k * 60_000 + 30_000));
        let s = run(620, 12.0, &spikes, 150.0, &scans);
        assert_eq!((s.spikes, s.near_scan), (10, 4));
        assert!(s.chance < 0.15, "{}", s.chance);
        assert_eq!(s.verdict, Verdict::Partly);
    }

    #[test]
    fn too_few_spikes_or_no_scans_says_nothing() {
        let scans = [60_000, 120_000];
        let s = run(200, 12.0, &[59_500, 119_500], 150.0, &scans);
        assert_eq!((s.spikes, s.near_scan), (2, 2));
        assert_eq!(s.verdict, Verdict::NotEnough);
        // Plenty of spikes but Windows never reported a scan.
        let spikes: Vec<u64> = (1..=8).map(|k| k * 20_000).collect();
        let s = run(200, 12.0, &spikes, 150.0, &[]);
        assert_eq!((s.spikes, s.scans), (8, 0));
        assert_eq!(s.verdict, Verdict::NotEnough);
    }

    #[test]
    fn back_to_back_slow_replies_are_one_spike() {
        let mut tr = SpikeTracker::new();
        for i in 0..20 {
            tr.add_sample(ms(i * 500), Some(10.0));
        }
        // Three slow replies, a lost ping in the middle, then normal again.
        tr.add_sample(ms(10_000), Some(200.0));
        tr.add_sample(ms(10_500), None);
        tr.add_sample(ms(11_000), Some(180.0));
        tr.add_sample(ms(11_500), Some(10.0));
        tr.add_sample(ms(12_000), Some(90.0));
        assert_eq!(tr.summary().spikes, 2);
    }

    #[test]
    fn small_bumps_are_not_spikes() {
        // 12 ms median: 30 ms is above 2x but not 20 ms above; 33 ms is both.
        let mut tr = SpikeTracker::new();
        for i in 0..20 {
            tr.add_sample(ms(i * 500), Some(12.0));
        }
        tr.add_sample(ms(10_000), Some(30.0));
        tr.add_sample(ms(10_500), Some(12.0));
        assert_eq!(tr.summary().spikes, 0);
        tr.add_sample(ms(11_000), Some(33.0));
        assert_eq!(tr.summary().spikes, 1);
    }

    #[test]
    fn no_judgement_before_a_baseline() {
        let mut tr = SpikeTracker::new();
        tr.add_sample(ms(0), Some(200.0));
        for i in 1..9 {
            tr.add_sample(ms(i * 500), Some(10.0));
        }
        tr.add_sample(ms(4_500), Some(200.0));
        assert_eq!(tr.summary().spikes, 0);
    }

    #[test]
    fn scan_window_edges() {
        let scans = [ms(60_000)];
        assert!(near_any(ms(55_000), &scans)); // 5 s before the report
        assert!(!near_any(ms(54_999), &scans));
        assert!(near_any(ms(62_000), &scans)); // 2 s after
        assert!(!near_any(ms(62_001), &scans));
        assert!(!near_any(ms(1_000), &[]));
        // Overlapping windows are not counted twice, and are cut at the run's ends.
        assert_eq!(covered(&[ms(10_000), ms(12_000)], ms(0), ms(100_000)), ms(9_000));
        assert_eq!(covered(&[ms(2_000)], ms(0), ms(100_000)), ms(4_000));
        assert_eq!(covered(&[ms(99_000)], ms(0), ms(100_000)), ms(6_000));
    }

    #[test]
    fn frequent_scans_raise_the_bar() {
        // Scans every 10 s cover 70% of the run: even if every spike is near
        // one, that is what chance gives, so it is not called a link.
        let scans: Vec<u64> = (1..=30).map(|k| k * 10_000).collect();
        let spikes: Vec<u64> = (1..=8).map(|k| k * 35_000).collect();
        let s = run(310, 12.0, &spikes, 150.0, &scans);
        assert!(s.chance > 0.6, "{}", s.chance);
        assert_eq!(s.verdict, Verdict::NotLinked);
    }

    /// Hours asleep in the middle of a run have no pings and no scans: they
    /// must not make the scans look rare.
    #[test]
    fn time_asleep_does_not_lower_the_chance() {
        let mut tr = SpikeTracker::new();
        for start in [0, 8 * 3_600_000] {
            for i in 0..310 {
                let t = i * 500;
                if t % 10_000 == 0 {
                    tr.add_scan(ms(start + t));
                }
                tr.add_sample(ms(start + t), Some(if t > 0 && t % 35_000 == 0 { 150.0 } else { 12.0 }));
            }
        }
        let s = tr.summary();
        assert_eq!((s.spikes, s.near_scan), (8, 8));
        assert!(s.chance > 0.6 && s.chance <= 1.0, "{}", s.chance);
        assert_eq!(s.verdict, Verdict::NotLinked);
    }

    #[test]
    fn half_the_spikes_near_scans_on_a_jittery_link() {
        // 4 of 8 spikes near the minute scans: half, well above the ~12% chance.
        let scans: Vec<u64> = (1..=4).map(|k| k * 60_000).collect();
        let mut spikes: Vec<u64> = (1..=4).map(|k| k * 60_000 - 1_000).collect();
        spikes.extend((0..4).map(|k| k * 60_000 + 30_000));
        let s = run(260, 30.0, &spikes, 300.0, &scans);
        assert_eq!((s.spikes, s.near_scan), (8, 4));
        assert_eq!(s.verdict, Verdict::Linked);
    }
}
