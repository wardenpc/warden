//! Frame-time metrics (plan section 2.A, full text in docs/benchmark-metrics.md).
//!
//! Pure functions over one series of valid frame intervals (ms, capture order).
//! Values may be stored as f32 but every calculation is done in f64; nothing is
//! rounded here (rounding happens only for display).

use std::cmp::Ordering;

use super::model::{Avail, MeasurementKind, Metrics, Spikes, MIN_FRAMES, MIN_TAIL_FRAMES, SPIKE_FACTOR};

/// Histogram bin width (ms).
pub const HIST_BIN_MS: f64 = 0.5;
/// Safety cap on the number of regular histogram bins (10,000 ms / 0.5 ms + 1).
const HIST_MAX_BINS: usize = 20_001;

/// A frame-time sample: f32 (stored) or f64 (freshly parsed). Lets the same
/// code compute metrics from both, which the f32 precision test relies on.
pub trait Sample: Copy + Send + Sync {
    fn ms(self) -> f64;
    fn total_order(&self, other: &Self) -> Ordering;
}

impl Sample for f32 {
    #[inline]
    fn ms(self) -> f64 {
        self as f64
    }
    #[inline]
    fn total_order(&self, other: &Self) -> Ordering {
        self.total_cmp(other)
    }
}

impl Sample for f64 {
    #[inline]
    fn ms(self) -> f64 {
        self
    }
    #[inline]
    fn total_order(&self, other: &Self) -> Ordering {
        self.total_cmp(other)
    }
}

/// Nearest-rank percentile rank: r = ⌈(p/100) · n⌉ clamped to [1, n].
/// `per_mille` is p × 10 (50 % → 500, 99 % → 990, 99.9 % → 999) so the
/// ceiling is computed exactly in integers (99.9/100 · 10,000 in floating
/// point is 9,990.000000000002, whose ceiling would be off by one).
pub fn percentile_rank(per_mille: u64, n: usize) -> usize {
    if n == 0 {
        return 0;
    }
    let r = (per_mille as u128 * n as u128).div_ceil(1000) as usize;
    r.clamp(1, n)
}

/// Nearest-rank percentile of ascending-sorted samples (ms). `sorted` must not be empty.
pub fn percentile<T: Sample>(sorted: &[T], per_mille: u64) -> f64 {
    sorted[percentile_rank(per_mille, sorted.len()) - 1].ms()
}

/// Number of frames in a slowest-tail slice: k = ⌈tail · n⌉, with the tail
/// given in per mille (1 % → 10, 0.1 % → 1).
pub fn tail_len(tail_per_mille: u64, n: usize) -> usize {
    (tail_per_mille as u128 * n as u128).div_ceil(1000) as usize
}

/// Fewest frames for a low-FPS metric over a tail of `tail_per_mille`
/// (MIN_TAIL_FRAMES frames in the tail): 1 % → 1,000, 0.1 % → 10,000.
pub fn min_frames_for_tail(tail_per_mille: u64) -> usize {
    (MIN_TAIL_FRAMES as u64 * 1000 / tail_per_mille) as usize
}

/// Mean (ms) of the k largest values of ascending-sorted samples.
pub fn slowest_mean<T: Sample>(sorted: &[T], k: usize) -> f64 {
    let k = k.clamp(1, sorted.len());
    let tail = &sorted[sorted.len() - k..];
    tail.iter().map(|v| v.ms()).sum::<f64>() / k as f64
}

/// "10,000"-style integer formatting used in messages.
pub fn fmt_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn needs(min: usize, n: usize) -> String {
    format!("needs ≥ {} frames, has {}", fmt_count(min as u64), fmt_count(n as u64))
}

/// Distribution of frame times: fixed 0.5 ms bins from 0 up to the bin that
/// contains the P99.9 value, plus one overflow bin for everything at or above
/// `overflow_from_ms`.
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub bin_ms: f64,
    /// `counts[i]` = frames with i·bin ≤ t < (i+1)·bin.
    pub counts: Vec<u64>,
    pub overflow: u64,
    pub overflow_from_ms: f64,
}

/// Metrics plus histogram for one series (one sort serves both).
#[derive(Clone, Debug, PartialEq)]
pub struct Analysis {
    pub metrics: Metrics,
    pub histogram: Histogram,
}

/// Full analysis of one series. Fails (with the reason) when fewer than
/// MIN_FRAMES valid frames exist.
pub fn analyze<T: Sample>(frames: &[T], kind: Option<MeasurementKind>) -> Result<Analysis, String> {
    let n = frames.len();
    if n < MIN_FRAMES {
        return Err(format!("needs at least {MIN_FRAMES} valid frames, has {n}"));
    }
    let mut sorted = frames.to_vec();
    sorted.sort_unstable_by(|a, b| a.total_order(b));
    let metrics = metrics_sorted(frames, &sorted, kind);
    let histogram = histogram_sorted(&sorted);
    Ok(Analysis { metrics, histogram })
}

/// Metrics only.
#[cfg(test)]
pub fn compute<T: Sample>(frames: &[T], kind: Option<MeasurementKind>) -> Result<Metrics, String> {
    analyze(frames, kind).map(|a| a.metrics)
}

/// Metrics from the capture-order samples and the same samples sorted
/// ascending. Requires `frames.len() >= MIN_FRAMES`.
pub fn metrics_sorted<T: Sample>(frames: &[T], sorted: &[T], kind: Option<MeasurementKind>) -> Metrics {
    let n = frames.len();
    debug_assert!(n >= MIN_FRAMES && sorted.len() == n);
    let sum: f64 = frames.iter().map(|v| v.ms()).sum();
    let avg_ms = sum / n as f64;
    let avg_fps = n as f64 / (sum / 1000.0);
    let median_ms = percentile(sorted, 500);

    let var = frames
        .iter()
        .map(|v| {
            let d = v.ms() - avg_ms;
            d * d
        })
        .sum::<f64>()
        / n as f64;
    let mean_abs_delta_ms = frames.windows(2).map(|w| (w[1].ms() - w[0].ms()).abs()).sum::<f64>() / (n - 1) as f64;

    // Low-FPS metrics: 1 % (tail 10 ‰) and 0.1 % (tail 1 ‰).
    let low = |pct_pm: u64, tail_pm: u64| -> (Avail<f64>, Avail<f64>, Avail<f64>) {
        let min = min_frames_for_tail(tail_pm);
        if n < min {
            let why = needs(min, n);
            return (Avail::Unavailable(why.clone()), Avail::Unavailable(why.clone()), Avail::Unavailable(why));
        }
        let p = percentile(sorted, pct_pm);
        let slow = slowest_mean(sorted, tail_len(tail_pm, n));
        (Avail::Value(p), Avail::Value(1000.0 / p), Avail::Value(1000.0 / slow))
    };
    let (p99_ms, p99_fps, slowest_1pct_avg_fps) = low(990, 10);
    let (p999_ms, p999_fps, slowest_01pct_avg_fps) = low(999, 1);

    let duration_s = sum / 1000.0;
    let spikes = spikes(frames, median_ms, duration_s);

    Metrics {
        kind,
        frames: n,
        duration_s,
        avg_fps,
        avg_ms,
        median_ms,
        p99_ms,
        p999_ms,
        p99_fps,
        p999_fps,
        slowest_1pct_avg_fps,
        slowest_01pct_avg_fps,
        std_dev_ms: var.sqrt(),
        mean_abs_delta_ms,
        spikes,
    }
}

/// Warden-defined frame-time spikes: frames with t ≥ SPIKE_FACTOR × median.
pub fn spikes<T: Sample>(frames: &[T], median_ms: f64, duration_s: f64) -> Spikes {
    let threshold_ms = SPIKE_FACTOR * median_ms;
    let indices: Vec<usize> =
        frames.iter().enumerate().filter(|(_, v)| v.ms() >= threshold_ms).map(|(i, _)| i).collect();
    let per_minute = if duration_s > 0.0 { indices.len() as f64 / (duration_s / 60.0) } else { 0.0 };
    Spikes { threshold_ms, indices, per_minute }
}

/// Histogram of ascending-sorted samples (see [`Histogram`]).
pub fn histogram_sorted<T: Sample>(sorted: &[T]) -> Histogram {
    if sorted.is_empty() {
        return Histogram { bin_ms: HIST_BIN_MS, counts: Vec::new(), overflow: 0, overflow_from_ms: 0.0 };
    }
    let upper = percentile(sorted, 999);
    let bins = (((upper / HIST_BIN_MS).floor() as usize) + 1).min(HIST_MAX_BINS);
    let mut counts = vec![0u64; bins];
    let mut overflow = 0u64;
    for v in sorted {
        let b = (v.ms() / HIST_BIN_MS).floor();
        if b >= 0.0 && (b as usize) < bins {
            counts[b as usize] += 1;
        } else {
            overflow += 1;
        }
    }
    Histogram { bin_ms: HIST_BIN_MS, counts, overflow, overflow_from_ms: bins as f64 * HIST_BIN_MS }
}

// ---------------------------------------------------------------------------
// Graph decimation (min/max per pixel column)
// ---------------------------------------------------------------------------

/// Frames per level-0 block of the min/max pyramid.
pub const GRAPH_BLOCK: usize = 64;

/// Precomputed index for drawing a frame-time graph of millions of frames:
/// block start times (running sum of intervals, f64 seconds; absolute times
/// are never stored as f32) and a min/max pyramid. Memory is about n / 4
/// bytes plus n / 8 bytes of start times.
#[derive(Clone, Debug, Default)]
pub struct GraphIndex {
    n: usize,
    /// Time (s) at the start of each GRAPH_BLOCK block, plus the total at the end.
    block_start_s: Vec<f64>,
    /// levels[k][j] = (min, max) of frames in block j of size GRAPH_BLOCK·2^k.
    levels: Vec<Vec<(f32, f32)>>,
}

impl GraphIndex {
    pub fn new(frames: &[f32]) -> GraphIndex {
        let n = frames.len();
        let blocks = n.div_ceil(GRAPH_BLOCK);
        let mut block_start_s = Vec::with_capacity(blocks + 1);
        let mut level0 = Vec::with_capacity(blocks);
        let mut acc_ms = 0.0f64;
        for chunk in frames.chunks(GRAPH_BLOCK) {
            block_start_s.push(acc_ms / 1000.0);
            let mut lo = f32::INFINITY;
            let mut hi = f32::NEG_INFINITY;
            for &v in chunk {
                acc_ms += v as f64;
                lo = lo.min(v);
                hi = hi.max(v);
            }
            level0.push((lo, hi));
        }
        block_start_s.push(acc_ms / 1000.0);
        let mut levels = vec![level0];
        while levels.last().map(|l| l.len() > 1).unwrap_or(false) {
            let prev = levels.last().unwrap();
            let next: Vec<(f32, f32)> = prev
                .chunks(2)
                .map(|c| c.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |a, b| (a.0.min(b.0), a.1.max(b.1))))
                .collect();
            levels.push(next);
        }
        GraphIndex { n, block_start_s, levels }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.n
    }

    /// Total duration (s) = Σ intervals.
    pub fn total_s(&self) -> f64 {
        self.block_start_s.last().copied().unwrap_or(0.0)
    }

    /// Time (s) at which frame `i` ends (running sum through frame i).
    #[cfg(test)]
    pub fn time_of(&self, frames: &[f32], i: usize) -> f64 {
        let b = i / GRAPH_BLOCK;
        let start = b * GRAPH_BLOCK;
        let partial: f64 = frames[start..=i].iter().map(|v| *v as f64).sum();
        self.block_start_s[b] + partial / 1000.0
    }

    /// Index of the frame whose end time is closest at or after `t` (s).
    #[cfg(test)]
    pub fn frame_at(&self, frames: &[f32], t: f64) -> usize {
        if self.n == 0 {
            return 0;
        }
        let blocks = self.block_start_s.len() - 1;
        let b = self.block_start_s[..blocks].partition_point(|s| *s <= t).saturating_sub(1);
        let mut acc = self.block_start_s[b] * 1000.0;
        let end = ((b + 1) * GRAPH_BLOCK).min(self.n);
        for (i, v) in frames.iter().enumerate().take(end).skip(b * GRAPH_BLOCK) {
            acc += *v as f64;
            if acc / 1000.0 >= t {
                return i;
            }
        }
        end - 1
    }

    /// Points (x = seconds at frame end, y = ms) for the visible time range
    /// [x0, x1], decimated to about two points per pixel column (min and max
    /// of each column), so drawing cost does not grow with the frame count.
    pub fn points(&self, frames: &[f32], x0: f64, x1: f64, columns: usize) -> Vec<[f64; 2]> {
        if self.n == 0 || frames.len() != self.n {
            return Vec::new();
        }
        let columns = columns.max(1);
        let blocks = self.block_start_s.len() - 1;
        let starts = &self.block_start_s[..blocks];
        let (x0, x1) = if x0.is_finite() && x1.is_finite() && x1 > x0 { (x0, x1) } else { (0.0, self.total_s()) };
        let b0 = starts.partition_point(|s| *s <= x0).saturating_sub(1);
        let b1 = starts.partition_point(|s| *s <= x1).max(b0 + 1);
        let i0 = b0 * GRAPH_BLOCK;
        let i1 = (b1 * GRAPH_BLOCK).min(self.n);
        let m = i1 - i0;
        let target = 2 * columns;
        let mut out = Vec::with_capacity(target.min(m) + 4);

        if m <= target {
            let mut acc = self.block_start_s[b0] * 1000.0;
            for v in &frames[i0..i1] {
                acc += *v as f64;
                out.push([acc / 1000.0, *v as f64]);
            }
            return out;
        }

        let per_bucket = m.div_ceil(columns);
        // Largest pyramid level whose block fits in one bucket.
        let mut level = None;
        let mut size = GRAPH_BLOCK;
        for k in 0..self.levels.len() {
            if size <= per_bucket {
                level = Some(k);
            }
            size *= 2;
        }

        match level {
            None => {
                // Buckets smaller than one block: scan raw frames (≤ 64 · columns).
                let mut acc = self.block_start_s[b0] * 1000.0;
                let mut i = i0;
                while i < i1 {
                    let end = (i + per_bucket).min(i1);
                    let x = (acc + frames[i] as f64) / 1000.0;
                    let mut lo = f32::INFINITY;
                    let mut hi = f32::NEG_INFINITY;
                    for v in &frames[i..end] {
                        acc += *v as f64;
                        lo = lo.min(*v);
                        hi = hi.max(*v);
                    }
                    out.push([x, lo as f64]);
                    out.push([x, hi as f64]);
                    i = end;
                }
            }
            Some(k) => {
                let lvl = &self.levels[k];
                let bsize = GRAPH_BLOCK << k;
                let j0 = i0 / bsize;
                let j1 = i1.div_ceil(bsize).min(lvl.len());
                // At most `columns` buckets.
                let group = (j1 - j0).div_ceil(columns).max(1);
                let mut j = j0;
                while j < j1 {
                    let end = (j + group).min(j1);
                    let (lo, hi) = lvl[j..end]
                        .iter()
                        .fold((f32::INFINITY, f32::NEG_INFINITY), |a, b| (a.0.min(b.0), a.1.max(b.1)));
                    // Block starts are multiples of GRAPH_BLOCK, so the f64 start time exists.
                    let x = self.block_start_s[(j * bsize) / GRAPH_BLOCK];
                    out.push([x, lo as f64]);
                    out.push([x, hi as f64]);
                    j = end;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn val(a: &Avail<f64>) -> f64 {
        a.value().expect("value")
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-9 * b.abs().max(1.0)
    }

    #[test]
    fn nearest_rank_is_exact() {
        // r = ceil(p/100 * n)
        assert_eq!(percentile_rank(500, 1), 1);
        assert_eq!(percentile_rank(500, 2), 1);
        assert_eq!(percentile_rank(500, 3), 2);
        assert_eq!(percentile_rank(500, 10), 5);
        assert_eq!(percentile_rank(500, 11), 6);
        assert_eq!(percentile_rank(990, 100), 99);
        assert_eq!(percentile_rank(990, 101), 100);
        assert_eq!(percentile_rank(990, 1000), 990);
        assert_eq!(percentile_rank(990, 1001), 991);
        assert_eq!(percentile_rank(999, 1000), 999);
        assert_eq!(percentile_rank(999, 10_000), 9_990);
        assert_eq!(percentile_rank(999, 10_001), 9_991);
        assert_eq!(percentile_rank(999, 3), 3);
        assert_eq!(percentile_rank(0, 5), 1, "clamped to 1");
        assert_eq!(percentile_rank(1000, 5), 5);
        assert_eq!(percentile_rank(500, 0), 0);
        // The floating-point version would be off by one here.
        assert_eq!((99.9f64 / 100.0 * 10_000.0).ceil() as usize, 9_991);
    }

    #[test]
    fn percentile_values_on_known_data() {
        let sorted: Vec<f64> = (1..=1000).map(|i| i as f64).collect();
        assert_eq!(percentile(&sorted, 500), 500.0);
        assert_eq!(percentile(&sorted, 990), 990.0);
        assert_eq!(percentile(&sorted, 999), 999.0);
        let small = [1.0f64, 2.0, 3.0, 4.0];
        assert_eq!(percentile(&small, 500), 2.0);
        assert_eq!(percentile(&small, 990), 4.0);
    }

    #[test]
    fn slowest_k_slices() {
        assert_eq!(tail_len(10, 1000), 10);
        assert_eq!(tail_len(10, 1001), 11);
        assert_eq!(tail_len(10, 3600), 36);
        assert_eq!(tail_len(1, 10_000), 10);
        assert_eq!(tail_len(1, 10_001), 11);
        assert_eq!(min_frames_for_tail(10), 1_000);
        assert_eq!(min_frames_for_tail(1), 10_000);
        let sorted: Vec<f64> = (1..=10).map(|i| i as f64).collect();
        assert_eq!(slowest_mean(&sorted, 1), 10.0);
        assert_eq!(slowest_mean(&sorted, 3), 9.0);
        assert_eq!(slowest_mean(&sorted, 10), 5.5);
    }

    #[test]
    fn constant_60_fps() {
        let frames = vec![1000.0f64 / 60.0; 3600];
        let m = compute(&frames, Some(MeasurementKind::PresentInterval)).unwrap();
        assert_eq!(m.frames, 3600);
        assert!(close(m.avg_fps, 60.0));
        assert!(close(m.avg_ms, 1000.0 / 60.0));
        assert!(close(m.median_ms, 1000.0 / 60.0));
        assert!(close(m.duration_s, 60.0));
        assert!(close(val(&m.p99_fps), 60.0));
        assert!(close(val(&m.slowest_1pct_avg_fps), 60.0));
        assert_eq!(m.p999_fps, Avail::Unavailable("needs ≥ 10,000 frames, has 3,600".into()));
        assert_eq!(m.slowest_01pct_avg_fps, Avail::Unavailable("needs ≥ 10,000 frames, has 3,600".into()));
        assert!(m.std_dev_ms.abs() < 1e-9);
        assert!(m.mean_abs_delta_ms.abs() < 1e-12);
        assert!(m.spikes.indices.is_empty());
        assert!(close(m.spikes.threshold_ms, 2.5 * 1000.0 / 60.0));
    }

    #[test]
    fn alternating_10_20() {
        let frames: Vec<f64> = (0..2000).map(|i| if i % 2 == 0 { 10.0 } else { 20.0 }).collect();
        let m = compute(&frames, None).unwrap();
        // Mean 15 ms -> 66.67 FPS (not the mean of per-frame FPS, 75).
        assert!(close(m.avg_ms, 15.0));
        assert!(close(m.avg_fps, 1000.0 / 15.0));
        assert_eq!(m.median_ms, 10.0, "rank 1000 of 2000 is the last 10 ms value");
        assert_eq!(val(&m.p99_ms), 20.0);
        assert!(close(val(&m.p99_fps), 50.0));
        assert!(close(val(&m.slowest_1pct_avg_fps), 50.0));
        assert!(close(m.std_dev_ms, 5.0));
        assert!(close(m.mean_abs_delta_ms, 10.0));
        // 20 < 2.5 * 10: no spikes.
        assert!(m.spikes.indices.is_empty());
    }

    #[test]
    fn single_spike() {
        let mut frames = vec![10.0f64; 1000];
        frames[500] = 100.0;
        let m = compute(&frames, None).unwrap();
        assert_eq!(m.median_ms, 10.0);
        assert_eq!(m.spikes.threshold_ms, 25.0);
        assert_eq!(m.spikes.indices, vec![500]);
        let dur = (999.0 * 10.0 + 100.0) / 1000.0;
        assert!(close(m.duration_s, dur));
        assert!(close(m.spikes.per_minute, 1.0 / (dur / 60.0)));
        // P99 = rank 990 = 10 ms; slowest 1 % = 10 frames: one 100 + nine 10.
        assert_eq!(val(&m.p99_ms), 10.0);
        assert!(close(val(&m.slowest_1pct_avg_fps), 1000.0 / 19.0));
        assert!(close(m.mean_abs_delta_ms, 180.0 / 999.0));
        // Exactly at the threshold counts as a spike.
        let mut f2 = vec![10.0f64; 100];
        f2[3] = 25.0;
        assert_eq!(compute(&f2, None).unwrap().spikes.indices, vec![3]);
    }

    #[test]
    fn minimum_sample_boundaries() {
        let check = |n: usize, one: bool, tenth: bool| {
            let frames = vec![16.0f32; n];
            let m = compute(&frames, None).unwrap();
            assert_eq!(m.p99_fps.value().is_some(), one, "n={n}");
            assert_eq!(m.p99_ms.value().is_some(), one, "n={n}");
            assert_eq!(m.slowest_1pct_avg_fps.value().is_some(), one, "n={n}");
            assert_eq!(m.p999_fps.value().is_some(), tenth, "n={n}");
            assert_eq!(m.p999_ms.value().is_some(), tenth, "n={n}");
            assert_eq!(m.slowest_01pct_avg_fps.value().is_some(), tenth, "n={n}");
            m
        };
        let m = check(999, false, false);
        assert_eq!(m.p99_fps, Avail::Unavailable("needs ≥ 1,000 frames, has 999".into()));
        check(1000, true, false);
        let m = check(9999, true, false);
        assert_eq!(m.p999_fps, Avail::Unavailable("needs ≥ 10,000 frames, has 9,999".into()));
        check(10_000, true, true);
    }

    #[test]
    fn slowest_slices_on_ramp() {
        // 10,000 frames 1..=10000 ms/1000 (0.001 .. 10 ms).
        let frames: Vec<f64> = (1..=10_000).map(|i| i as f64 / 1000.0).collect();
        let m = compute(&frames, None).unwrap();
        // k = 100 largest: 9.901 .. 10.000 ms, mean 9.9505.
        assert!(close(val(&m.slowest_1pct_avg_fps), 1000.0 / 9.9505));
        // k = 10 largest: 9.991 .. 10.000, mean 9.9955.
        assert!(close(val(&m.slowest_01pct_avg_fps), 1000.0 / 9.9955));
        assert_eq!(val(&m.p99_ms), 9.9);
        assert_eq!(val(&m.p999_ms), 9.99);
        assert_eq!(m.median_ms, 5.0);
    }

    #[test]
    fn too_few_frames() {
        assert!(compute::<f32>(&[], None).is_err());
        assert_eq!(compute(&[5.0f32], None).unwrap_err(), "needs at least 2 valid frames, has 1");
        assert!(compute(&[5.0f32, 6.0], None).is_ok());
    }

    #[test]
    fn histogram_bins() {
        let mut sorted: Vec<f64> = vec![0.2, 0.7, 0.7, 1.0, 16.6, 16.7];
        sorted.sort_by(f64::total_cmp);
        let h = histogram_sorted(&sorted);
        // P99.9 of 6 values = rank 6 = 16.7 -> bins 0..=33 (34 bins, up to 17.0 ms).
        assert_eq!(h.counts.len(), 34);
        assert_eq!(h.counts[0], 1);
        assert_eq!(h.counts[1], 2);
        assert_eq!(h.counts[2], 1);
        assert_eq!(h.counts[33], 2);
        assert_eq!(h.overflow, 0);
        assert_eq!(h.overflow_from_ms, 17.0);
        // Overflow: P99.9 of 10,000 values with 5 huge ones.
        let mut v = vec![10.0f64; 9_995];
        v.extend([500.0; 5]);
        let h = histogram_sorted(&v);
        assert_eq!(h.counts.len(), 21);
        assert_eq!(h.counts[20], 9_995);
        assert_eq!(h.overflow, 5);
        assert_eq!(h.counts.iter().sum::<u64>() + h.overflow, 10_000);
    }

    #[test]
    fn counts_format() {
        assert_eq!(fmt_count(0), "0");
        assert_eq!(fmt_count(999), "999");
        assert_eq!(fmt_count(1000), "1,000");
        assert_eq!(fmt_count(3600), "3,600");
        assert_eq!(fmt_count(1_234_567), "1,234,567");
    }

    #[test]
    fn graph_index_raw_and_decimated() {
        let frames: Vec<f32> = (0..10_000).map(|i| if i == 7_777 { 200.0 } else { 10.0 }).collect();
        let g = GraphIndex::new(&frames);
        assert_eq!(g.len(), 10_000);
        assert!((g.total_s() - (9_999.0 * 10.0 + 200.0) / 1000.0).abs() < 1e-9);
        assert!((g.time_of(&frames, 0) - 0.01).abs() < 1e-12);
        assert!((g.time_of(&frames, 99) - 1.0).abs() < 1e-9);
        assert_eq!(g.frame_at(&frames, 1.0), 99);

        // Zoomed in: raw points.
        let p = g.points(&frames, 0.0, 0.5, 1000);
        assert!(p.len() <= 2000);
        assert!(p.iter().all(|q| q[1] == 10.0));
        // Whole range at 100 columns: about 2 points per column, spike kept.
        for cols in [100usize, 37, 1000, 3] {
            let p = g.points(&frames, 0.0, g.total_s(), cols);
            assert!(p.len() <= 2 * cols + 4, "cols={cols} len={}", p.len());
            assert!(p.iter().any(|q| q[1] == 200.0), "max survives decimation at {cols}");
            assert!(p.windows(2).all(|w| w[0][0] <= w[1][0]), "x is monotonic");
        }
        // Invalid range falls back to everything.
        assert!(!g.points(&frames, f64::NAN, 1.0, 50).is_empty());
        assert!(GraphIndex::new(&[]).points(&[], 0.0, 1.0, 10).is_empty());
    }
}
