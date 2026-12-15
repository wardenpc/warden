//! Shared benchmark types (used across the benchmark modules; change with care).
//! Definitions follow docs/design/v0.4-features.md section 2.A and docs/benchmark-metrics.md.

use serde::{Deserialize, Serialize};

use crate::ident::Uuid;

// ---------------------------------------------------------------------------
// Limits and rule constants (provisional limits; final values are set after
// the large-import measurements, see plan 2.A "Large imports")
// ---------------------------------------------------------------------------

/// Largest file accepted for import (provisional).
pub const MAX_FILE_BYTES: u64 = 512 * 1024 * 1024;
/// Most valid frames accepted per series (provisional).
pub const MAX_FRAMES_PER_SERIES: usize = 5_000_000;
/// Most applications (application, process id and swap chain groups) in one
/// file (audit I1: each costs memory, a real capture has a handful).
pub const MAX_GROUPS: usize = 1_000;
/// Longest header line accepted (audit I1).
pub const MAX_HEADER_BYTES: u64 = 64 * 1024;
/// Longest application label kept; longer ones are shortened (audit I1).
pub const MAX_LABEL_CHARS: usize = 260;
/// A frame time above this (ms) is invalid.
pub const MAX_FRAME_MS: f64 = 10_000.0;
/// Import fails when more than this fraction of the primary series is invalid.
pub const MAX_INVALID_FRACTION: f64 = 0.05;
/// Fewest valid frames for any metric.
pub const MIN_FRAMES: usize = 2;
/// Each low-FPS metric needs at least this many frames in its tail, so 1%
/// metrics need n >= 1,000 and 0.1% metrics need n >= 10,000.
pub const MIN_TAIL_FRAMES: usize = 10;
/// Warden-defined frame-time spike: t >= SPIKE_FACTOR x median.
pub const SPIKE_FACTOR: f64 = 2.5;

// ---------------------------------------------------------------------------
// Measurement semantics
// ---------------------------------------------------------------------------

/// What a frame-time series measures. Series of different kinds are never
/// compared or mixed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum MeasurementKind {
    /// `MsBetweenPresents`: time between the application's Present() calls.
    PresentInterval,
    /// `MsBetweenDisplayChange`: time between changes visible on screen.
    DisplayInterval,
    /// PresentMon 2.x `FrameTime`; kept separate until real exports prove it
    /// equals `PresentInterval`.
    PmFrameTime,
}

impl MeasurementKind {
    pub const ALL: [MeasurementKind; 3] =
        [MeasurementKind::PresentInterval, MeasurementKind::DisplayInterval, MeasurementKind::PmFrameTime];

    /// Short label shown next to every metric.
    pub fn label(self) -> &'static str {
        match self {
            MeasurementKind::PresentInterval => "present interval",
            MeasurementKind::DisplayInterval => "display interval",
            MeasurementKind::PmFrameTime => "PresentMon frame time",
        }
    }

    /// Source column in the CSV.
    #[allow(dead_code)] // compare/report name the source column
    pub fn column(self) -> &'static str {
        match self {
            MeasurementKind::PresentInterval => "MsBetweenPresents",
            MeasurementKind::DisplayInterval => "MsBetweenDisplayChange",
            MeasurementKind::PmFrameTime => "FrameTime",
        }
    }

    /// Default series to show: present interval first.
    pub fn preference(self) -> u8 {
        match self {
            MeasurementKind::PresentInterval => 0,
            MeasurementKind::PmFrameTime => 1,
            MeasurementKind::DisplayInterval => 2,
        }
    }
}

/// Which tool/format produced the file (identified from column names).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SourceFormat {
    PresentMon1,
    PresentMon2,
    CapFrameX,
}

impl SourceFormat {
    pub fn label(self) -> &'static str {
        match self {
            SourceFormat::PresentMon1 => "PresentMon 1.x CSV",
            SourceFormat::PresentMon2 => "PresentMon 2.x CSV",
            SourceFormat::CapFrameX => "CapFrameX CSV",
        }
    }
}

/// Why a cell was rejected (counted per series; never interpolated).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InvalidCounts {
    pub non_numeric: u64,
    /// NaN or infinite.
    pub non_finite: u64,
    /// Zero or negative.
    pub non_positive: u64,
    /// Above MAX_FRAME_MS.
    pub too_large: u64,
}

impl InvalidCounts {
    pub fn total(&self) -> u64 {
        self.non_numeric + self.non_finite + self.non_positive + self.too_large
    }
}

/// Dropped frames, only from explicit indicators in the file. A missing or
/// `NA` display time alone is never treated as a dropped frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Dropped {
    /// The file has no explicit per-frame drop indicator.
    #[default]
    NotReported,
    /// Count of frames the file explicitly marks as dropped (e.g. `Dropped=1`).
    Reported(u64),
}

/// One measured series of frame intervals (ms), in capture order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Series {
    pub kind: Option<MeasurementKind>,
    /// Valid intervals in ms, f32 (precision bound documented in
    /// benchmark-metrics.md); all maths is done in f64.
    pub frames: Vec<f32>,
    pub invalid: InvalidCounts,
    /// Rows with no value for this measurement (`NA`, empty, missing). Not
    /// invalid and not dropped.
    pub unavailable: u64,
}

/// Per-series summary stored in the index (so the list never loads frames).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SeriesInfo {
    pub kind: Option<MeasurementKind>,
    pub frames: u64,
    pub invalid: InvalidCounts,
    pub unavailable: u64,
    /// Σ frame times, seconds.
    pub duration_s: f64,
}

/// Everything known about a session except its frames. Stored in index.json
/// and in each frame file's header (the index is a rebuildable cache).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionMeta {
    /// Session metadata format version.
    #[serde(default)]
    pub version: u32,
    pub id: Uuid,
    /// User-editable.
    #[serde(default)]
    pub title: String,
    /// User-editable game name (never detected).
    #[serde(default)]
    pub game: String,
    #[serde(default)]
    pub notes: String,
    /// Application (process name) as written in the file, if any.
    #[serde(default)]
    pub application: Option<String>,
    pub format: SourceFormat,
    /// Tool version if the file states it.
    #[serde(default)]
    pub tool_version: Option<String>,
    /// Original file name (no directories).
    #[serde(default)]
    pub file_name: String,
    pub file_size: u64,
    /// Lowercase hex SHA-256 of the file bytes (duplicate detection).
    pub file_sha256: String,
    /// Unix seconds.
    pub imported_at: u64,
    /// Capture start (Unix seconds) if the file has absolute timestamps.
    #[serde(default)]
    pub captured_at: Option<u64>,
    #[serde(default)]
    pub dropped: Dropped,
    pub series: Vec<SeriesInfo>,
    /// The PC's setup when the run was imported (absent in older sessions).
    #[serde(default)]
    pub context: Option<crate::bench::context::RunContext>,
}

/// A loaded session.
#[derive(Clone, Debug, PartialEq)]
pub struct Session {
    pub meta: SessionMeta,
    pub series: Vec<Series>,
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

/// A metric value, or why it can't be computed. Never a silent zero.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Avail<T> {
    Value(T),
    /// e.g. "needs ≥ 10,000 frames, has 3,600".
    Unavailable(String),
}

impl<T: Copy> Avail<T> {
    #[allow(dead_code)] // compare/report read metric values
    pub fn value(&self) -> Option<T> {
        match self {
            Avail::Value(v) => Some(*v),
            Avail::Unavailable(_) => None,
        }
    }
}

/// Warden-defined frame-time spikes (heuristic, not a stutter metric).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spikes {
    pub threshold_ms: f64,
    /// Indices into the series' frames (capture order).
    pub indices: Vec<usize>,
    pub per_minute: f64,
}

/// Metrics for one series. Low-FPS metrics are two separately named pairs;
/// nothing is labelled just "1% low".
#[derive(Clone, Debug, PartialEq)]
pub struct Metrics {
    pub kind: Option<MeasurementKind>,
    pub frames: usize,
    pub duration_s: f64,
    /// n / (Σt / 1000).
    pub avg_fps: f64,
    pub avg_ms: f64,
    pub median_ms: f64,
    /// Nearest-rank percentile frame times.
    pub p99_ms: Avail<f64>,
    pub p999_ms: Avail<f64>,
    /// "P99 FPS" = 1000 / P99.
    pub p99_fps: Avail<f64>,
    /// "P99.9 FPS" = 1000 / P99.9.
    pub p999_fps: Avail<f64>,
    /// "Slowest 1% avg FPS" = 1000 / mean of the ⌈1% n⌉ largest frame times.
    pub slowest_1pct_avg_fps: Avail<f64>,
    /// "Slowest 0.1% avg FPS".
    pub slowest_01pct_avg_fps: Avail<f64>,
    pub std_dev_ms: f64,
    /// Σ|tᵢ − tᵢ₋₁| / (n − 1).
    pub mean_abs_delta_ms: f64,
    pub spikes: Spikes,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tail_minimums_match_the_plan() {
        // 1% metrics need n >= 1,000; 0.1% need n >= 10,000.
        assert_eq!((MIN_TAIL_FRAMES as f64 / 0.01).round() as usize, 1_000);
        assert_eq!((MIN_TAIL_FRAMES as f64 / 0.001).round() as usize, 10_000);
    }

    #[test]
    fn kinds_have_distinct_labels_and_columns() {
        let labels: std::collections::HashSet<_> = MeasurementKind::ALL.iter().map(|k| k.label()).collect();
        let cols: std::collections::HashSet<_> = MeasurementKind::ALL.iter().map(|k| k.column()).collect();
        assert_eq!(labels.len(), 3);
        assert_eq!(cols.len(), 3);
        let mut by_pref = MeasurementKind::ALL;
        by_pref.sort_by_key(|k| k.preference());
        assert_eq!(by_pref[0], MeasurementKind::PresentInterval);
    }

    #[test]
    fn dropped_defaults_to_not_reported() {
        assert_eq!(Dropped::default(), Dropped::NotReported);
        let m: Dropped = serde_json::from_str("\"NotReported\"").unwrap();
        assert_eq!(m, Dropped::NotReported);
    }
}
