//! Import of EXISTING hardware sensor logs, so system-wide telemetry can be
//! shown next to an imported benchmark run. Offline only: Warden reads files
//! the user already recorded. It installs no driver and polls no sensor.
//!
//! Everything here is pure parsing from bytes; [`read_file`] is the only I/O.
//!
//! # Supported formats (FORMAT_VERSION 1)
//!
//! **HWiNFO sensor log (CSV)**, required.
//! - Header row starts with `Date`,`Time`, followed by one column per sensor
//!   named like `CPU (Tctl/Tdie) [°C]` (unit in brackets). Rows look like
//!   `31.1.2020,13:6:2.286,36.8,...`: day-first dotted dates, unpadded time
//!   fields with milliseconds (Splunk community thread on HWiNFO CSVs,
//!   <https://community.splunk.com/t5/Getting-Data-In/Monitor-csv-file-from-HWInfo/m-p/501503>).
//! - Encoding is ANSI (Windows-1252 on Western systems), not UTF-8; viewers
//!   read it as Windows-1252, so `°` is byte 0xB0
//!   (<https://hwinfo.com/forum/threads/logviewer-for-hwinfo-is-available.802/page-10>).
//!   UTF-8 (with or without BOM) is accepted too.
//! - Newer HWiNFO versions offer RFC 3339 / ISO 8601 date options
//!   (<https://hwinfo.com/forum/threads/logviewer-for-hwinfo-is-available.802/page-7>),
//!   so `Y-m-d`, `d.m.Y` and `m/d/Y` dates are read. A slash date whose order
//!   cannot be proven from the rows is reported as ambiguous, never guessed.
//! - The CSV item separator is configurable (custom delimiter since v5.33);
//!   with a comma decimal locale it clashes with the default comma delimiter,
//!   and HWiNFO staff advise a dot decimal separator
//!   (<https://www.hwinfo.com/forum/threads/log-outputs-useless-csv-files-if-region-defaults-to-comma-as-decimal-separator.7858>).
//!   Warden sniffs `,` or `;`; with `;` a decimal comma is accepted. A comma
//!   log whose rows are wider than the header is rejected with that advice.
//! - At the end of the file HWiNFO writes the header again (a footer that also
//!   lists sensors that appeared later) and a row of sensor-group names
//!   (<https://www.hwinfo.com/forum/threads/randomly-missing-sensor-headers-during-logging.9615>).
//!   Parsing stops at the repeated header; the group row names each column's
//!   group. A log cut off by a crash may lack both and end in a partial line.
//! - Flag sensors log `Yes`/`No` (read as 1.0/0.0; from the task brief, not
//!   yet confirmed against a real log).
//!
//! **CapFrameX capture file (JSON), `Runs[].SensorData2`.** Structure read
//! from the CapFrameX source (MIT): `SessionRun.SensorData2` is a dictionary
//! from a sensor identifier to `{ Name, Type, StableIdentifier, Values[] }`,
//! plus the entries `MeasureTime` (seconds since sensor logging started) and
//! `BetweenMeasureTime`. Values are index-aligned with `MeasureTime`; slots
//! without a reading are NaN, which Newtonsoft writes as the string `"NaN"`.
//! The file is written as UTF-8 with BOM.
//! <https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data.Session/Classes/SessionSensorData2.cs>,
//! <https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data.Session/Classes/SessionRun.cs>,
//! <https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Sensor/SessionSensorDataLive.cs>,
//! <https://github.com/CXWorld/CapFrameX/blob/master/source/CapFrameX.Data/RecordManager.cs>.
//! Channel classification mirrors CapFrameX's own selectors in
//! `SessionSensorData2` (e.g. `CPU Package` + `Temperature`).
//!
//! # Deferred
//! - CapFrameX legacy `SensorData` (v1 arrays): superseded by `SensorData2`.
//! - MSI Afterburner `.hml` (RivaTuner hardware monitoring log): no public
//!   specification found; only third-party viewers read it. Needs real sample
//!   files before a parser can be trusted.
//!
//! See `docs/research/sensor-logs.md` for the full notes.

// UI wiring comes next; until then most of this API is only used by tests.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::util::count;

/// Version of the [`SensorLog`] layout.
pub const FORMAT_VERSION: u32 = 1;
/// Largest file [`read_file`] accepts.
pub const MAX_FILE_BYTES: u64 = 256 * 1024 * 1024;
/// Most sensor columns in one log.
pub const MAX_COLUMNS: usize = 2000;
/// Most samples (rows) in one log.
pub const MAX_ROWS: usize = 2_000_000;
/// Most stored values (rows x columns), about 256 MB of `Option<f64>`.
pub const MAX_CELLS: usize = 16_000_000;
/// Fewer samples than this in a window is flagged as low quality.
pub const MIN_SAMPLES: usize = 10;
/// An interval longer than this many median intervals is a gap.
pub const GAP_FACTOR: f64 = 3.0;
/// A window covered less than this is flagged.
pub const MIN_COVERAGE: f64 = 0.9;

/// Size limits applied while parsing (tests use small ones).
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_columns: usize,
    pub max_rows: usize,
    pub max_cells: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { max_bytes: MAX_FILE_BYTES, max_columns: MAX_COLUMNS, max_rows: MAX_ROWS, max_cells: MAX_CELLS }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensorFormat {
    HwinfoCsv,
    CapFrameXJson,
}

/// Well-known system-wide channels. Matching is conservative: anything not
/// recognised for certain is `Other`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum ChannelKind {
    CpuTemp,
    GpuTemp,
    GpuHotspot,
    CpuUsage,
    GpuUsage,
    /// Effective / average core clock.
    CpuClock,
    GpuClock,
    /// Package power.
    CpuPower,
    GpuPower,
    GpuMemUsed,
    RamUsed,
    /// Yes/No throttling or limit indicator.
    ThrottleFlag,
    Other,
}

impl ChannelKind {
    /// Kinds summarised with min/avg/max/p95, in display order.
    pub const MEASURED: [ChannelKind; 11] = [
        ChannelKind::CpuTemp,
        ChannelKind::GpuTemp,
        ChannelKind::GpuHotspot,
        ChannelKind::CpuUsage,
        ChannelKind::GpuUsage,
        ChannelKind::CpuClock,
        ChannelKind::GpuClock,
        ChannelKind::CpuPower,
        ChannelKind::GpuPower,
        ChannelKind::GpuMemUsed,
        ChannelKind::RamUsed,
    ];

    /// Kinds read from a graphics card.
    pub const GPU: [ChannelKind; 6] = [
        ChannelKind::GpuTemp,
        ChannelKind::GpuHotspot,
        ChannelKind::GpuUsage,
        ChannelKind::GpuClock,
        ChannelKind::GpuPower,
        ChannelKind::GpuMemUsed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            ChannelKind::CpuTemp => "CPU temperature",
            ChannelKind::GpuTemp => "GPU temperature",
            ChannelKind::GpuHotspot => "GPU hotspot",
            ChannelKind::CpuUsage => "CPU usage",
            ChannelKind::GpuUsage => "GPU usage",
            ChannelKind::CpuClock => "CPU clock",
            ChannelKind::GpuClock => "GPU clock",
            ChannelKind::CpuPower => "CPU power",
            ChannelKind::GpuPower => "GPU power",
            ChannelKind::GpuMemUsed => "GPU memory used",
            ChannelKind::RamUsed => "RAM used",
            ChannelKind::ThrottleFlag => "Throttling",
            ChannelKind::Other => "Other",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Channel {
    pub name: String,
    pub unit: Option<String>,
    pub kind: ChannelKind,
    /// Sensor group (HWiNFO trailer row) or sensor identifier (CapFrameX).
    pub group: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DateOrder {
    DayMonthYear,
    MonthDayYear,
    YearMonthDay,
}

/// What [`Sample::t`] counts from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TimeBase {
    /// Local wall-clock time as seconds since 1970-01-01 00:00, treating local
    /// time as if it were UTC (no time zone is known).
    LocalClock,
    /// Seconds since the first sample or the start of logging (no absolute
    /// date: CapFrameX, or an HWiNFO log whose date order is ambiguous, see
    /// [`SensorLog::starts`]).
    SinceStart,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Seconds, see [`SensorLog::time_base`]; fractional part holds ms.
    pub t: f64,
    /// One entry per column; `None` = no reading.
    pub values: Vec<Option<f64>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SensorLog {
    pub version: u32,
    pub source: SensorFormat,
    pub time_base: TimeBase,
    /// Date order used for HWiNFO dates; `None` when ambiguous or not
    /// applicable (CapFrameX has no dates).
    pub date_order: Option<DateOrder>,
    /// When the date order is ambiguous: the first sample's local clock time
    /// read as day/month and as month/day. The run it is attached to decides.
    #[serde(default)]
    pub starts: Vec<f64>,
    pub columns: Vec<Channel>,
    pub samples: Vec<Sample>,
    /// Rows that could not be read (bad date/time, wrong field count, ...).
    pub skipped_rows: usize,
    pub notes: Vec<String>,
}

impl SensorLog {
    /// The best column of `kind`: by [`PREFERRED`] name, then file order. With
    /// `gpu` (see [`device`]), graphics readings come from that card only.
    pub fn channel(&self, kind: ChannelKind, gpu: Option<&str>) -> Option<usize> {
        let gpu = gpu.filter(|_| ChannelKind::GPU.contains(&kind));
        self.columns
            .iter()
            .enumerate()
            .filter(|(_, c)| c.kind == kind && (gpu.is_none() || device(c) == gpu))
            .min_by_key(|(i, c)| (preference(&c.name), *i))
            .map(|(i, _)| i)
    }

    /// Time of the first and last sample.
    pub fn span(&self) -> Option<(f64, f64)> {
        Some((self.samples.first()?.t, self.samples.last()?.t))
    }
}

/// The device a column belongs to: `GPU [#0]` from HWiNFO's group names,
/// `/gpu-nvidia/0` from CapFrameX's identifiers.
fn device(c: &Channel) -> Option<&str> {
    let g = c.group.as_deref()?;
    let end = if g.starts_with('/') { g.match_indices('/').nth(2).map(|m| m.0) } else { g.find(']').map(|i| i + 1) };
    Some(&g[..end.unwrap_or(g.len())])
}

/// The graphics card doing the work in these samples (highest average load,
/// then power, then file order), when the log has more than one.
fn busiest_gpu<'a>(log: &'a SensorLog, window: &[&Sample]) -> Option<&'a str> {
    let mut gpus: Vec<&str> = Vec::new();
    for d in log.columns.iter().filter(|c| ChannelKind::GPU.contains(&c.kind)).filter_map(device) {
        if !gpus.contains(&d) {
            gpus.push(d);
        }
    }
    if gpus.len() < 2 {
        return None;
    }
    let avg = |gpu: &str, kind: ChannelKind| {
        let col = log.channel(kind, Some(gpu))?;
        let vals: Vec<f64> = window.iter().filter_map(|s| s.values.get(col).copied().flatten()).collect();
        (!vals.is_empty()).then(|| vals.iter().sum::<f64>() / vals.len() as f64)
    };
    let work = |gpu: &str| (avg(gpu, ChannelKind::GpuUsage), avg(gpu, ChannelKind::GpuPower));
    gpus.into_iter().reduce(|best, g| if work(g) > work(best) { g } else { best })
}

// ---------------------------------------------------------------------------
// Entry points
// ---------------------------------------------------------------------------

/// Read and parse a sensor log from disk (the only I/O in this module).
pub fn read_file(path: &Path) -> Result<SensorLog, String> {
    let limits = Limits::default();
    let meta = std::fs::metadata(path).map_err(|e| format!("Cannot open {}: {e}", path.display()))?;
    if meta.len() > limits.max_bytes {
        return Err(too_big(meta.len(), limits.max_bytes));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("Cannot read {}: {e}", path.display()))?;
    parse_bytes_with(&bytes, &limits)
}

/// Detect the format and parse with default limits.
#[cfg(test)]
pub fn parse_bytes(bytes: &[u8]) -> Result<SensorLog, String> {
    parse_bytes_with(bytes, &Limits::default())
}

pub fn parse_bytes_with(bytes: &[u8], limits: &Limits) -> Result<SensorLog, String> {
    if bytes.len() as u64 > limits.max_bytes {
        return Err(too_big(bytes.len() as u64, limits.max_bytes));
    }
    let text = decode_text(bytes);
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return Err("The file is empty.".into());
    }
    if trimmed.starts_with('{') {
        parse_capframex_json_with(&text, None, limits)
    } else {
        parse_hwinfo_csv_with(&text, limits)
    }
}

fn too_big(len: u64, max: u64) -> String {
    format!("The file is too large ({} MB; at most {} MB is read).", len / (1024 * 1024), max / (1024 * 1024))
}

// ---------------------------------------------------------------------------
// Text decoding
// ---------------------------------------------------------------------------

/// Windows-1252 code points for bytes 0x80..=0x9F (undefined bytes map to the
/// C1 control of the same value, as Windows does).
const CP1252_HIGH: [u16; 32] = [
    0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x008D,
    0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A,
    0x0153, 0x009D, 0x017E, 0x0178,
];

/// UTF-8 (BOM stripped), UTF-16 with BOM, else Windows-1252.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(rest).into_owned();
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        let units: Vec<u16> = rest.as_chunks::<2>().0.iter().map(|c| u16::from_be_bytes(*c)).collect();
        return String::from_utf16_lossy(&units);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_owned(),
        Err(_) => bytes
            .iter()
            .map(|&b| match b {
                0x80..=0x9F => char::from_u32(CP1252_HIGH[(b - 0x80) as usize] as u32).unwrap_or('\u{FFFD}'),
                _ => b as char,
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// HWiNFO CSV
// ---------------------------------------------------------------------------

/// `;` when the first line has more semicolons than commas outside quotes.
pub fn sniff_delimiter(first_line: &str) -> u8 {
    let (mut commas, mut semis, mut quoted) = (0, 0, false);
    for c in first_line.chars() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => commas += 1,
            ';' if !quoted => semis += 1,
            _ => {}
        }
    }
    if semis > commas {
        b';'
    } else {
        b','
    }
}

/// Split `Name [unit]` into name and unit.
pub fn split_header(raw: &str) -> (String, Option<String>) {
    let s = raw.trim();
    if s.ends_with(']') {
        if let Some(open) = s.rfind('[') {
            let unit = s[open + 1..s.len() - 1].trim();
            let name = s[..open].trim();
            if !name.is_empty() {
                return (name.to_string(), (!unit.is_empty()).then(|| unit.to_string()));
            }
        }
    }
    (s.to_string(), None)
}

fn unit_is(unit: Option<&str>, options: &[&str]) -> bool {
    unit.is_some_and(|u| options.iter().any(|o| u.eq_ignore_ascii_case(o)))
}

/// When a log has several columns for one reading, the first name here wins
/// (lowercase). Checked on a real HWiNFO log (Ryzen + Radeon, 2026-12-13):
/// - CPU clock: the nominal clock. The effective clock counts idle time, so a
///   lightly threaded game showed 2.3 GHz on a CPU running at 5.4 GHz, which
///   reads like throttling when it isn't.
/// - GPU power: board power (TBP), the figure the vendor's software shows, not
///   graphics-only power (TGP).
pub const PREFERRED: [&str; 7] = [
    "core clocks (avg)",
    "average effective clock",
    "core effective clocks (avg)",
    "total board power (tbp)",
    "gpu board power",
    "gpu power",
    "total graphics power (tgp)",
];

fn preference(name: &str) -> usize {
    let n = name.trim().to_ascii_lowercase();
    PREFERRED.iter().position(|p| *p == n).unwrap_or(PREFERRED.len())
}

/// Classify an HWiNFO column (name without unit). Exact, case-insensitive
/// names plus a unit check; unknown names are `Other`.
pub fn classify_hwinfo(name: &str, unit: Option<&str>) -> ChannelKind {
    let n = name.trim().to_ascii_lowercase();
    let is = |list: &[&str]| list.contains(&n.as_str());
    // NVIDIA cards also report "Performance Limit" flags for normal running
    // (voltage at its rated maximum, low load): only heat and power count.
    let limit = n.contains("performance limit") && (n.contains("thermal") || n.contains("power"));
    if n.contains("thermal throttling") || n.contains("power limit exceeded") || limit {
        return ChannelKind::ThrottleFlag;
    }
    let temp = unit_is(unit, &["°C"]);
    let pct = unit_is(unit, &["%"]);
    let mhz = unit_is(unit, &["MHz"]);
    let watt = unit_is(unit, &["W"]);
    let mem = unit_is(unit, &["MB", "GB"]);
    if temp && is(&["cpu (tctl/tdie)", "cpu package", "cpu (tdie)", "cpu die (average)"]) {
        ChannelKind::CpuTemp
    } else if temp && is(&["gpu hot spot temperature", "gpu hotspot temperature", "gpu hot spot", "gpu hotspot"]) {
        ChannelKind::GpuHotspot
    } else if temp && is(&["gpu temperature"]) {
        ChannelKind::GpuTemp
    } else if pct && is(&["total cpu usage", "total cpu utility"]) {
        ChannelKind::CpuUsage
    } else if pct && is(&["gpu core load", "gpu utilization", "gpu load"]) {
        ChannelKind::GpuUsage
    } else if mhz && is(&["average effective clock", "core effective clocks (avg)", "core clocks (avg)"]) {
        ChannelKind::CpuClock
    } else if mhz && is(&["gpu clock"]) {
        ChannelKind::GpuClock
    } else if watt && is(&["cpu package power"]) {
        ChannelKind::CpuPower
    } else if watt && is(&["gpu power", "total board power (tbp)", "gpu board power", "total graphics power (tgp)"]) {
        ChannelKind::GpuPower
    } else if mem && is(&["gpu memory allocated", "gpu d3d memory dedicated", "gpu memory used"]) {
        ChannelKind::GpuMemUsed
    } else if mem && is(&["physical memory used"]) {
        ChannelKind::RamUsed
    } else {
        ChannelKind::Other
    }
}

/// Date fields as written: separator style and the three numbers in order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DateStyle {
    Iso,
    Dotted,
    Slashed,
    Dashed,
}

fn parse_date_parts(s: &str) -> Option<(DateStyle, [u32; 3])> {
    let s = s.trim();
    let sep = s.chars().find(|c| !c.is_ascii_digit())?;
    let parts: Vec<&str> = s.split(sep).collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || p.len() > 4 || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let n = [parts[0].parse().ok()?, parts[1].parse().ok()?, parts[2].parse().ok()?];
    let style = if parts[0].len() == 4 {
        DateStyle::Iso
    } else {
        match sep {
            '.' => DateStyle::Dotted,
            '/' => DateStyle::Slashed,
            '-' => DateStyle::Dashed,
            _ => return None,
        }
    };
    Some((style, n))
}

/// Seconds since 1970 for the date numbers read in `order`, if valid.
fn date_seconds(n: [u32; 3], order: DateOrder) -> Option<f64> {
    let (y, m, d) = match order {
        DateOrder::YearMonthDay => (n[0], n[1], n[2]),
        DateOrder::DayMonthYear => (n[2], n[1], n[0]),
        DateOrder::MonthDayYear => (n[2], n[0], n[1]),
    };
    let y = if y < 100 { 2000 + y as i64 } else { y as i64 };
    if !(1..=12).contains(&m) || d == 0 || d > crate::civil::days_in_month(y, m) {
        return None;
    }
    Some(crate::civil::to_days(y, m, d) as f64 * 86_400.0)
}

/// `H:M[:S[.fff]]` with optional AM/PM, `.` or `,` before the fraction.
fn parse_time(s: &str) -> Option<f64> {
    let s = s.trim();
    let lower = s.to_ascii_lowercase();
    let (core, ampm) = if let Some(c) = lower.strip_suffix("am") {
        (c.trim_end(), Some(false))
    } else if let Some(c) = lower.strip_suffix("pm") {
        (c.trim_end(), Some(true))
    } else {
        (lower.as_str(), None)
    };
    let parts: Vec<&str> = core.split(':').collect();
    if !(2..=3).contains(&parts.len()) {
        return None;
    }
    let digits = |p: &str| !p.is_empty() && p.len() <= 2 && p.bytes().all(|b| b.is_ascii_digit());
    if !digits(parts[0]) || !digits(parts[1]) {
        return None;
    }
    let mut h: u32 = parts[0].parse().ok()?;
    let m: u32 = parts[1].parse().ok()?;
    let sec: f64 = match parts.get(2) {
        Some(p) => {
            let p = p.replace(',', ".");
            let (whole, frac) = p.split_once('.').unwrap_or((&p, ""));
            if !digits(whole) || !frac.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            p.parse().ok()?
        }
        None => 0.0,
    };
    if let Some(pm) = ampm {
        if !(1..=12).contains(&h) {
            return None;
        }
        h = match (h, pm) {
            (12, false) => 0,
            (12, true) => 12,
            (h, true) => h + 12,
            (h, false) => h,
        };
    }
    if h > 23 || m > 59 || !(0.0..61.0).contains(&sec) {
        return None;
    }
    Some(h as f64 * 3600.0 + m as f64 * 60.0 + sec)
}

/// A sensor value: number (decimal comma allowed with `;` logs), Yes/No.
fn parse_value(s: &str, decimal_comma: bool) -> Option<f64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    if s.eq_ignore_ascii_case("yes") {
        return Some(1.0);
    }
    if s.eq_ignore_ascii_case("no") {
        return Some(0.0);
    }
    let finite = |v: f64| v.is_finite().then_some(v);
    let plain = |t: &str| t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E'));
    if plain(s) {
        if let Ok(v) = s.parse::<f64>() {
            return finite(v);
        }
    }
    if decimal_comma && s.matches(',').count() == 1 {
        let t = s.replace('.', "").replace(',', ".");
        if plain(&t) {
            return t.parse::<f64>().ok().and_then(finite);
        }
    }
    None
}

fn is_date_time_header(fields: &[String]) -> bool {
    fields.len() >= 2 && fields[0].eq_ignore_ascii_case("date") && fields[1].eq_ignore_ascii_case("time")
}

struct RawRow {
    date: [u32; 3],
    secs_of_day: f64,
    values: Vec<Option<f64>>,
}

#[cfg(test)]
pub fn parse_hwinfo_csv(text: &str) -> Result<SensorLog, String> {
    parse_hwinfo_csv_with(text, &Limits::default())
}

pub fn parse_hwinfo_csv_with(text: &str, limits: &Limits) -> Result<SensorLog, String> {
    let text = text.trim_start_matches('\u{feff}');
    if text.trim().is_empty() {
        return Err("The file is empty.".into());
    }
    let first_line = text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
    let delim = sniff_delimiter(first_line);
    let decimal_comma = delim == b';';
    let mut notes = Vec::new();
    if decimal_comma {
        notes.push("Semicolon-separated log; decimal commas accepted.".to_string());
    }

    let mut rdr =
        csv::ReaderBuilder::new().has_headers(false).flexible(true).delimiter(delim).from_reader(text.as_bytes());
    let mut records = rdr.records();
    let to_fields = |r: &csv::StringRecord| r.iter().map(|f| f.trim().to_string()).collect::<Vec<String>>();

    let mut header = loop {
        match records.next() {
            None => return Err("The file is empty.".into()),
            Some(Err(e)) => return Err(format!("The header row cannot be read: {e}")),
            Some(Ok(r)) => {
                let f = to_fields(&r);
                if f.iter().any(|s| !s.is_empty()) {
                    break f;
                }
            }
        }
    };
    while header.len() > 2 && header.last().is_some_and(|s| s.is_empty()) {
        header.pop();
    }
    if header.len() > limits.max_columns + 2 {
        return Err(format!(
            "The log has {} sensor columns; at most {} are read.",
            header.len() - 2,
            limits.max_columns
        ));
    }
    if header.len() < 3 {
        return Err("Not an HWiNFO sensor log: expected Date, Time and at least one sensor column.".into());
    }
    let header_named = is_date_time_header(&header);

    let mut rows: Vec<RawRow> = Vec::new();
    let mut skipped = 0usize;
    let mut cells = 0usize;
    let mut trailer: Option<Vec<String>> = None;
    let mut groups: Option<Vec<String>> = None;
    let mut after_trailer = 0usize;
    let mut first_style: Option<DateStyle> = None;
    let mut style_mismatch = 0usize;

    while let Some(rec) = records.next() {
        let fields = match rec {
            Ok(r) => to_fields(&r),
            Err(_) => {
                skipped += 1;
                continue;
            }
        };
        if fields.iter().all(|s| s.is_empty()) {
            continue;
        }
        if is_date_time_header(&fields) {
            let mut t = fields;
            while t.len() > 2 && t.last().is_some_and(|s| s.is_empty()) {
                t.pop();
            }
            trailer = Some(t);
            if let Some(Ok(g)) = records.next() {
                groups = Some(to_fields(&g));
            }
            for r in records.by_ref() {
                if r.map(|r| r.iter().any(|f| !f.trim().is_empty())).unwrap_or(true) {
                    after_trailer += 1;
                }
            }
            break;
        }
        if fields.len() < 3 {
            skipped += 1;
            continue;
        }
        let Some((style, date)) = parse_date_parts(&fields[0]) else {
            skipped += 1;
            continue;
        };
        let Some(secs_of_day) = parse_time(&fields[1]) else {
            skipped += 1;
            continue;
        };
        match first_style {
            None => first_style = Some(style),
            Some(s) if s != style => {
                style_mismatch += 1;
                skipped += 1;
                continue;
            }
            _ => {}
        }
        let values: Vec<Option<f64>> = fields[2..].iter().map(|v| parse_value(v, decimal_comma)).collect();
        cells += values.len();
        if rows.len() >= limits.max_rows {
            return Err(format!("The log has more than {} rows.", limits.max_rows));
        }
        if cells > limits.max_cells {
            return Err(format!("The log is too large ({} values; at most {}).", cells, limits.max_cells));
        }
        rows.push(RawRow { date, secs_of_day, values });
    }

    // Columns: the trailer header lists sensors that appeared later, so it is
    // used when it extends the top header.
    let mut col_header = &header;
    if let Some(t) = &trailer {
        if t.len() > header.len() && t[..header.len()] == header[..] {
            if t.len() > limits.max_columns + 2 {
                return Err(format!(
                    "The log has {} sensor columns; at most {} are read.",
                    t.len() - 2,
                    limits.max_columns
                ));
            }
            let n = count(t.len() - header.len(), "sensor appears", "sensors appear");
            notes.push(format!("{n} only in the trailing header."));
            col_header = t;
        } else if t[..] != header[..] {
            notes.push("The trailing header differs from the first one; the first one is used.".into());
        }
    } else {
        notes.push("No trailing header row (the log may have been cut off).".into());
    }
    let ncols = col_header.len() - 2;
    let mut columns: Vec<Channel> = col_header[2..]
        .iter()
        .map(|h| {
            let (name, unit) = split_header(h);
            let kind = classify_hwinfo(&name, unit.as_deref());
            Channel { name, unit, kind, group: None }
        })
        .collect();
    if let Some(g) = groups {
        if g.len() >= 2 {
            for (c, name) in columns.iter_mut().zip(g[2..].iter()) {
                if !name.is_empty() {
                    c.group = Some(name.clone());
                }
            }
        }
    }
    if after_trailer > 0 {
        notes.push(format!("Ignored {} after the trailing header.", count(after_trailer, "row", "rows")));
    }
    if style_mismatch > 0 {
        notes.push(format!("Skipped {} with a different date format.", count(style_mismatch, "row", "rows")));
    }

    // Short rows are padded to the header's width below: the limit applies to
    // that size too, or a small file could ask for a huge table.
    if rows.len().saturating_mul(ncols) > limits.max_cells {
        return Err(format!(
            "The log is too large ({} rows of {ncols} sensors; at most {} values).",
            rows.len(),
            limits.max_cells
        ));
    }

    // Row width: extra non-empty fields mean the row does not fit the header.
    let mut too_wide = 0usize;
    rows.retain_mut(|r| {
        if r.values.len() > ncols {
            if r.values[ncols..].iter().any(|v| v.is_some()) {
                too_wide += 1;
                return false;
            }
            r.values.truncate(ncols);
        }
        r.values.resize(ncols, None);
        true
    });
    skipped += too_wide;
    if rows.is_empty() {
        if too_wide > 0 && delim == b',' {
            return Err("Every row has more fields than the header. The log probably uses a comma decimal \
                 separator together with a comma delimiter; set HWiNFO's decimal separator to a dot."
                .into());
        }
        if !header_named {
            return Err("Not an HWiNFO sensor log: the first columns must be Date and Time.".into());
        }
        return Err("The log has a header but no readable sensor rows.".into());
    }
    if too_wide > 0 {
        notes.push(format!("Skipped {} with more fields than the header.", count(too_wide, "row", "rows")));
    }
    if !header_named {
        notes.push("The header does not start with Date,Time; accepted because the rows carry dates.".into());
    }

    let style = first_style.unwrap_or(DateStyle::Iso);
    let Resolved { date_order, time_base, starts, times } = resolve_times(&rows, style, &mut notes)?;
    let mut samples = Vec::with_capacity(rows.len());
    for (row, t) in rows.into_iter().zip(times) {
        match t {
            Some(t) => samples.push(Sample { t, values: row.values }),
            None => skipped += 1,
        }
    }
    if samples.is_empty() {
        return Err("No row has a valid date.".into());
    }
    let backwards = samples.windows(2).filter(|w| w[1].t < w[0].t).count();
    if backwards > 0 {
        let n = count(backwards, "time", "times");
        notes.push(format!("Time goes backwards {n} (clock change?); samples were sorted."));
        samples.sort_by(|a, b| a.t.total_cmp(&b.t));
    }
    if skipped > 0 {
        notes.push(format!("Skipped {} that couldn't be read.", count(skipped, "row", "rows")));
    }
    note_duplicates(&columns, &mut notes);
    Ok(SensorLog {
        version: FORMAT_VERSION,
        source: SensorFormat::HwinfoCsv,
        time_base,
        date_order,
        starts,
        columns,
        samples,
        skipped_rows: skipped,
        notes,
    })
}

struct Resolved {
    date_order: Option<DateOrder>,
    time_base: TimeBase,
    /// See [`SensorLog::starts`].
    starts: Vec<f64>,
    times: Vec<Option<f64>>,
}

/// Choose the date order from the rows themselves; never guess.
fn resolve_times(rows: &[RawRow], style: DateStyle, notes: &mut Vec<String>) -> Result<Resolved, String> {
    let timeline = |order: DateOrder| -> Vec<Option<f64>> {
        rows.iter().map(|r| Some(date_seconds(r.date, order)? + r.secs_of_day)).collect()
    };
    let pick = |order, times| {
        Ok(Resolved { date_order: Some(order), time_base: TimeBase::LocalClock, starts: Vec::new(), times })
    };
    if style == DateStyle::Iso {
        return pick(DateOrder::YearMonthDay, timeline(DateOrder::YearMonthDay));
    }
    let dmy = timeline(DateOrder::DayMonthYear);
    let mdy = timeline(DateOrder::MonthDayYear);
    let valid = |t: &[Option<f64>]| t.iter().filter(|v| v.is_some()).count();
    let (vd, vm) = (valid(&dmy), valid(&mdy));
    let n = rows.len();
    match (vd == n, vm == n) {
        (true, false) => pick(DateOrder::DayMonthYear, dmy),
        (false, true) => pick(DateOrder::MonthDayYear, mdy),
        (false, false) => {
            if vd > vm {
                notes.push("Some dates are invalid as day/month and were skipped.".into());
                pick(DateOrder::DayMonthYear, dmy)
            } else if vm > vd {
                notes.push("Some dates are invalid as month/day and were skipped.".into());
                pick(DateOrder::MonthDayYear, mdy)
            } else {
                Err("The dates are inconsistent: they fit neither day/month nor month/day order.".into())
            }
        }
        (true, true) => {
            let flat = |t: &[Option<f64>]| t.iter().map(|v| v.unwrap_or(0.0)).collect::<Vec<f64>>();
            let (d, m) = (flat(&dmy), flat(&mdy));
            let same_relative = d.iter().zip(&m).all(|(a, b)| ((a - d[0]) - (b - m[0])).abs() < 1e-6);
            let ordered = |t: &[f64]| t.windows(2).all(|w| w[1] >= w[0] - 3600.0);
            if same_relative {
                if style == DateStyle::Dotted {
                    notes.push("Dotted dates read as day.month.year (the convention for dotted dates).".into());
                    return pick(DateOrder::DayMonthYear, dmy);
                }
                notes.push(
                    "Date order is ambiguous (day/month or month/day); times are relative to the first sample.".into(),
                );
                let t0 = d[0];
                return Ok(Resolved {
                    date_order: None,
                    time_base: TimeBase::SinceStart,
                    starts: vec![t0, m[0]],
                    times: d.iter().map(|t| Some(t - t0)).collect(),
                });
            }
            // A log running past midnight: the wrong order turns one day into a month.
            let continuous = |t: &[f64]| t.windows(2).all(|w| w[1] - w[0] < 86_400.0);
            match (ordered(&d) && continuous(&d), ordered(&m) && continuous(&m)) {
                (true, false) if ordered(&m) => {
                    notes.push("Day/month order chosen: month/day would leave a long gap in the log.".into());
                    return pick(DateOrder::DayMonthYear, dmy);
                }
                (false, true) if ordered(&d) => {
                    notes.push("Month/day order chosen: day/month would leave a long gap in the log.".into());
                    return pick(DateOrder::MonthDayYear, mdy);
                }
                _ => {}
            }
            match (ordered(&d), ordered(&m)) {
                (true, false) => {
                    notes.push("Day/month order chosen: only it keeps the samples in time order.".into());
                    pick(DateOrder::DayMonthYear, dmy)
                }
                (false, true) => {
                    notes.push("Month/day order chosen: only it keeps the samples in time order.".into());
                    pick(DateOrder::MonthDayYear, mdy)
                }
                _ => Err("The date order (day/month or month/day) cannot be determined from this log.".into()),
            }
        }
    }
}

fn note_duplicates(columns: &[Channel], notes: &mut Vec<String>) {
    let mut unnamed_gpus = false;
    for kind in ChannelKind::MEASURED {
        let matches: Vec<&Channel> = columns.iter().filter(|c| c.kind == kind).collect();
        if ChannelKind::GPU.contains(&kind) && matches.len() > 1 {
            // Two graphics cards: the summary picks one and says which.
            if matches.iter().any(|c| device(c) != device(matches[0])) {
                continue;
            }
            unnamed_gpus |= matches
                .iter()
                .enumerate()
                .any(|(i, c)| c.group.is_none() && matches[..i].iter().any(|x| x.name.eq_ignore_ascii_case(&c.name)));
        }
        // The same choice as [`SensorLog::channel`].
        let used = matches.iter().enumerate().min_by_key(|(i, c)| (preference(&c.name), *i)).map(|(_, c)| c);
        if let (true, Some(used)) = (matches.len() > 1, used) {
            notes.push(format!("{} columns match {}; summaries use \"{}\".", matches.len(), kind.label(), used.name));
        }
    }
    if unnamed_gpus {
        notes.push(
            "This log has readings from more than one graphics card but doesn't name them, so the GPU figures may not \
             be from the card your game used."
                .into(),
        );
    }
}

// ---------------------------------------------------------------------------
// CapFrameX JSON (Runs[].SensorData2)
// ---------------------------------------------------------------------------

#[derive(Deserialize)]
struct CfxFile {
    #[serde(rename = "Runs", default)]
    runs: Vec<CfxRun>,
}

#[derive(Deserialize)]
struct CfxRun {
    #[serde(rename = "SensorData2", default)]
    sensor_data2: Option<BTreeMap<String, CfxEntry>>,
    #[serde(rename = "SensorData", default)]
    sensor_data: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
struct CfxEntry {
    #[serde(rename = "Name", default)]
    name: Option<String>,
    #[serde(rename = "Type", default)]
    kind: Option<String>,
    #[serde(rename = "Values", default)]
    values: Vec<Option<CfxValue>>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum CfxValue {
    Num(f64),
    Text(String),
}

impl CfxValue {
    fn get(&self) -> Option<f64> {
        match self {
            CfxValue::Num(v) => v.is_finite().then_some(*v),
            CfxValue::Text(s) => s.trim().parse::<f64>().ok().filter(|v| v.is_finite()),
        }
    }
}

/// Unit implied by a CapFrameX (LibreHardwareMonitor) sensor type.
fn cfx_unit(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "Temperature" => "°C",
        "Load" => "%",
        "Clock" => "MHz",
        "Power" => "W",
        "Voltage" => "V",
        "Data" => "GB",
        "SmallData" => "MB",
        "Fan" => "RPM",
        _ => return None,
    })
}

/// Classify a CapFrameX sensor, following CapFrameX's own selectors.
pub fn classify_capframex(name: &str, kind: &str) -> ChannelKind {
    let has = |s: &str| name.contains(s);
    match kind {
        "Temperature" if has("CPU Package") || has("Core (Tctl/Tdie)") => ChannelKind::CpuTemp,
        "Temperature" if has("GPU Hot Spot") || has("GPU Hotspot") => ChannelKind::GpuHotspot,
        "Temperature" if has("GPU Core") => ChannelKind::GpuTemp,
        "Load" if has("CPU Total") => ChannelKind::CpuUsage,
        "Load" if has("GPU Core") => ChannelKind::GpuUsage,
        "Clock" if has("GPU Core") => ChannelKind::GpuClock,
        "Clock" if name.starts_with("CPU") && (has("Average") || has("Effective")) => ChannelKind::CpuClock,
        "Power" if has("CPU Package") => ChannelKind::CpuPower,
        "Power" if (has("GPU Power") || has("GPU Total") || has("GPU TBP")) && !has("Sim") => ChannelKind::GpuPower,
        "Data" | "SmallData" if has("Dedicated") && !has("Game") => ChannelKind::GpuMemUsed,
        "Data" if name == "Used Memory" || name == "Memory Used" || name == "RAM Used" => ChannelKind::RamUsed,
        _ => ChannelKind::Other,
    }
}

/// Parse `Runs[run].SensorData2`; `None` = first run that has sensor data.
#[cfg(test)]
pub fn parse_capframex_json(text: &str, run: Option<usize>) -> Result<SensorLog, String> {
    parse_capframex_json_with(text, run, &Limits::default())
}

pub fn parse_capframex_json_with(text: &str, run: Option<usize>, limits: &Limits) -> Result<SensorLog, String> {
    let text = text.trim_start_matches('\u{feff}');
    let file: CfxFile =
        serde_json::from_str(text).map_err(|e| format!("Not a readable CapFrameX capture file: {e}"))?;
    if file.runs.is_empty() {
        return Err("The CapFrameX file has no runs.".into());
    }
    let has_data = |r: &CfxRun| r.sensor_data2.as_ref().is_some_and(|d| d.len() > 2);
    let index = match run {
        Some(i) if i >= file.runs.len() => {
            return Err(format!("Run {} does not exist (the file has {}).", i + 1, file.runs.len()))
        }
        Some(i) => i,
        None => match file.runs.iter().position(has_data) {
            Some(i) => i,
            None if file.runs.iter().any(|r| r.sensor_data.is_some()) => {
                return Err("This CapFrameX file only has the older SensorData format, which is not read yet.".into())
            }
            None => return Err("The CapFrameX file has no sensor data (SensorData2).".into()),
        },
    };
    let total_runs = file.runs.len();
    let mut data = file.runs.into_iter().nth(index).and_then(|r| r.sensor_data2).unwrap_or_default();
    let measure = data.remove("MeasureTime").ok_or("The CapFrameX run has no sensor data (MeasureTime missing).")?;
    data.remove("BetweenMeasureTime");
    if data.len() > limits.max_columns {
        return Err(format!("The run has {} sensors; at most {} are read.", data.len(), limits.max_columns));
    }
    let n = measure.values.len();
    if n > limits.max_rows {
        return Err(format!("The run has more than {} sensor samples.", limits.max_rows));
    }
    if n.saturating_mul(data.len()) > limits.max_cells {
        return Err(format!("The run is too large (at most {} values).", limits.max_cells));
    }

    let mut notes = Vec::new();
    if total_runs > 1 {
        notes.push(format!("The file has {total_runs} runs; sensor data of run {} is shown.", index + 1));
    }
    notes.push("Times are seconds since CapFrameX started sensor logging.".into());
    let mut columns = Vec::with_capacity(data.len());
    let mut series = Vec::with_capacity(data.len());
    let mut misaligned = 0usize;
    for (id, entry) in data {
        let name = entry.name.unwrap_or_else(|| id.clone());
        let kind = entry.kind.unwrap_or_default();
        if entry.values.len() != n {
            misaligned += 1;
        }
        columns.push(Channel {
            kind: classify_capframex(&name, &kind),
            unit: cfx_unit(&kind).map(str::to_string),
            name,
            group: Some(id),
        });
        series.push(entry.values);
    }
    if misaligned > 0 {
        let n = count(misaligned, "sensor has", "sensors have");
        notes.push(format!("{n} a different number of values than MeasureTime."));
    }
    let mut samples = Vec::with_capacity(n);
    let mut skipped = 0usize;
    for (i, t) in measure.values.iter().enumerate() {
        match t.as_ref().and_then(CfxValue::get) {
            Some(t) => samples.push(Sample {
                t,
                values: series.iter().map(|s| s.get(i).and_then(|v| v.as_ref()).and_then(CfxValue::get)).collect(),
            }),
            None => skipped += 1,
        }
    }
    if samples.is_empty() {
        return Err("The CapFrameX run has no sensor samples.".into());
    }
    if samples.windows(2).any(|w| w[1].t < w[0].t) {
        notes.push("MeasureTime goes backwards; samples were sorted.".into());
        samples.sort_by(|a, b| a.t.total_cmp(&b.t));
    }
    if skipped > 0 {
        notes.push(format!("Skipped {} without a valid time.", count(skipped, "sample", "samples")));
    }
    note_duplicates(&columns, &mut notes);
    Ok(SensorLog {
        version: FORMAT_VERSION,
        source: SensorFormat::CapFrameXJson,
        time_base: TimeBase::SinceStart,
        date_order: None,
        starts: Vec::new(),
        columns,
        samples,
        skipped_rows: skipped,
        notes,
    })
}

// ---------------------------------------------------------------------------
// Summaries
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct KindStats {
    pub kind: ChannelKind,
    pub column: usize,
    pub name: String,
    pub unit: Option<String>,
    /// Readings in the window.
    pub count: usize,
    pub min: f64,
    pub avg: f64,
    pub max: f64,
    pub p95: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ThrottleStats {
    /// Throttle/limit channels in the log.
    pub channels: usize,
    /// Samples with at least one throttle reading.
    pub samples_checked: usize,
    /// Samples where any throttle channel was set.
    pub samples_flagged: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Gap {
    pub start: f64,
    pub end: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Quality {
    /// No samples in the window.
    EmptyWindow,
    TooFewSamples {
        samples: usize,
    },
    IrregularInterval,
    Gaps {
        count: usize,
        longest_s: f64,
    },
    WindowNotCovered {
        coverage: f64,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub from: f64,
    pub to: f64,
    /// Samples inside the window.
    pub samples: usize,
    /// Median sample interval over the whole log.
    pub median_interval_s: Option<f64>,
    /// Fraction (0..=1) of the window covered by samples, gaps excluded.
    pub coverage: f64,
    pub gaps: Vec<Gap>,
    /// Kinds with readings, in [`ChannelKind::MEASURED`] order.
    pub channels: Vec<KindStats>,
    /// Kinds the log has no column for.
    pub missing: Vec<ChannelKind>,
    /// Kinds that have a column but no reading in the window.
    pub no_data: Vec<ChannelKind>,
    /// `None` when the log has no throttle channel (not "never throttled").
    pub throttle: Option<ThrottleStats>,
    pub quality: Vec<Quality>,
    pub notes: Vec<String>,
}

/// Statistics over samples with `from <= t <= to` (defaults: the whole log).
pub fn summarize(log: &SensorLog, from: Option<f64>, to: Option<f64>) -> Summary {
    let mut notes = Vec::new();
    let (first, last) = log.span().unwrap_or((0.0, 0.0));
    let (mut from, mut to) = (from.unwrap_or(first), to.unwrap_or(last));
    if from > to {
        std::mem::swap(&mut from, &mut to);
        notes.push("The window start was after its end; they were swapped.".into());
    }
    let window: Vec<&Sample> = log.samples.iter().filter(|s| s.t >= from && s.t <= to).collect();

    let intervals: Vec<f64> =
        log.samples.windows(2).map(|w| w[1].t - w[0].t).filter(|d| *d > 0.0 && d.is_finite()).collect();
    let median_interval_s = crate::util::median(&intervals);

    // Coverage and gaps.
    let span = to - from;
    let mut gaps = Vec::new();
    let coverage = match (window.first(), window.last(), median_interval_s) {
        (None, _, _) | (_, None, _) => {
            if span > 0.0 {
                gaps.push(Gap { start: from, end: to });
            }
            0.0
        }
        (Some(a), Some(b), m) => {
            if span <= 0.0 {
                1.0
            } else {
                let thr = m.map(|m| m * GAP_FACTOR).unwrap_or(0.0);
                let mut covered = 0.0;
                let mut add = |start: f64, end: f64, gaps: &mut Vec<Gap>| {
                    let d = end - start;
                    if d <= thr {
                        covered += d;
                    } else {
                        gaps.push(Gap { start, end });
                    }
                };
                add(from, a.t, &mut gaps);
                for w in window.windows(2) {
                    add(w[0].t, w[1].t, &mut gaps);
                }
                add(b.t, to, &mut gaps);
                (covered / span).clamp(0.0, 1.0)
            }
        }
    };

    let gpu = busiest_gpu(log, &window);
    if let Some(g) = gpu {
        // HWiNFO's group names carry the card's name after the number.
        let name = log.columns.iter().find(|c| device(c) == Some(g)).and_then(|c| c.group.as_deref());
        let name = name.filter(|n| !n.starts_with('/')).unwrap_or(g);
        notes.push(format!(
            "This log has more than one graphics card. The GPU figures are from the busiest one: {name}."
        ));
    }

    // Per-kind statistics.
    let mut channels = Vec::new();
    let mut missing = Vec::new();
    let mut no_data = Vec::new();
    for kind in ChannelKind::MEASURED {
        let Some(col) = log.channel(kind, gpu) else {
            missing.push(kind);
            continue;
        };
        let mut vals: Vec<f64> = window.iter().filter_map(|s| s.values.get(col).copied().flatten()).collect();
        if vals.is_empty() {
            no_data.push(kind);
            continue;
        }
        vals.sort_by(f64::total_cmp);
        let count = vals.len();
        let rank = ((0.95 * count as f64).ceil() as usize).clamp(1, count) - 1;
        let c = &log.columns[col];
        channels.push(KindStats {
            kind,
            column: col,
            name: c.name.clone(),
            unit: c.unit.clone(),
            count,
            min: vals[0],
            avg: vals.iter().sum::<f64>() / count as f64,
            max: vals[count - 1],
            p95: vals[rank],
        });
    }

    // Throttle flags.
    let flag_cols: Vec<usize> =
        log.columns.iter().enumerate().filter(|(_, c)| c.kind == ChannelKind::ThrottleFlag).map(|(i, _)| i).collect();
    let throttle = (!flag_cols.is_empty()).then(|| {
        let mut checked = 0;
        let mut flagged = 0;
        for s in &window {
            let readings: Vec<f64> = flag_cols.iter().filter_map(|&c| s.values.get(c).copied().flatten()).collect();
            if !readings.is_empty() {
                checked += 1;
                if readings.iter().any(|v| *v > 0.5) {
                    flagged += 1;
                }
            }
        }
        ThrottleStats { channels: flag_cols.len(), samples_checked: checked, samples_flagged: flagged }
    });

    // Quality.
    let mut quality = Vec::new();
    if window.is_empty() {
        quality.push(Quality::EmptyWindow);
    } else if window.len() < MIN_SAMPLES {
        quality.push(Quality::TooFewSamples { samples: window.len() });
    }
    if let Some(m) = median_interval_s {
        let steps: Vec<f64> = window.windows(2).map(|w| w[1].t - w[0].t).filter(|d| *d <= m * GAP_FACTOR).collect();
        if steps.len() >= 3 {
            let off = steps.iter().filter(|d| (*d - m).abs() > 0.5 * m).count();
            if off as f64 > 0.1 * steps.len() as f64 {
                quality.push(Quality::IrregularInterval);
            }
        }
    }
    if !gaps.is_empty() {
        let longest_s = gaps.iter().map(|g| g.end - g.start).fold(0.0, f64::max);
        quality.push(Quality::Gaps { count: gaps.len(), longest_s });
    }
    if !window.is_empty() && coverage < MIN_COVERAGE {
        quality.push(Quality::WindowNotCovered { coverage });
    }

    Summary {
        from,
        to,
        samples: window.len(),
        median_interval_s,
        coverage,
        gaps,
        channels,
        missing,
        no_data,
        throttle,
        quality,
        notes,
    }
}

// ---------------------------------------------------------------------------
// Tests (synthetic fixtures only)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = "\"Date\",\"Time\",\"CPU (Tctl/Tdie) [°C]\",\"GPU Temperature [°C]\",\"Total CPU Usage [%]\",\
\"IA: Thermal Throttling [Yes/No]\",\"Core 0 VID [V]\",";
    const GROUPS: &str =
        "\"\",\"\",\"CPU [#0]: SYNTHETIC CPU\",\"GPU [#0]: SYNTHETIC GPU\",\"CPU [#0]: SYNTHETIC CPU\",\
\"CPU [#0]: SYNTHETIC CPU\",\"CPU [#0]: SYNTHETIC CPU\",";

    /// HWiNFO-like log: `n` rows one second apart starting 13.12.2026 14:03:21.123.
    fn hwinfo(n: usize) -> String {
        let mut s = format!("{HEADER}\r\n");
        for i in 0..n {
            let sec = 21 + i;
            let throttle = if i % 4 == 0 { "Yes" } else { "No" };
            s += &format!(
                "13.12.2026,14:{}:{}.123,{}.5,{},{},{throttle},1.1,\r\n",
                3 + sec / 60,
                sec % 60,
                50 + i,
                60 + i,
                10 * (i % 10)
            );
        }
        s += &format!("{HEADER}\r\n{GROUPS}\r\n");
        s
    }

    fn approx(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    /// Layout of a real HWiNFO log (2026-12-13): nominal and effective clocks,
    /// TGP and TBP, seconds not zero-padded, a repeated header row and a row of
    /// sensor group names at the end, Yes/No flags.
    #[test]
    fn real_hwinfo_layout() {
        let csv = "Date,Time,\"Core Clocks (avg) [MHz]\",\"Average Effective Clock [MHz]\",\"Total Graphics Power (TGP) [W]\",\"Total Board Power (TBP) [W]\",\"Thermal Throttling (HTC) [Yes/No]\",\"Drive Warning [Yes/No]\",\n\
                   13.12.2026,5:34:58.426,5375.0,4210.5,180.0,240.0,No,Yes,\n\
                   13.12.2026,5:35:0.426,5375.0,4300.5,190.0,250.0,No,Yes,\n\
                   13.12.2026,5:35:2.427,5375.0,4400.5,200.0,260.0,No,Yes,\n\
                   Date,Time,\"Core Clocks (avg) [MHz]\",\"Average Effective Clock [MHz]\",\"Total Graphics Power (TGP) [W]\",\"Total Board Power (TBP) [W]\",\"Thermal Throttling (HTC) [Yes/No]\",\"Drive Warning [Yes/No]\",\n\
                   ,,CPU [#0]: AMD Ryzen 7 9800X3D,CPU [#0]: AMD Ryzen 7 9800X3D,GPU [#0]: AMD Radeon RX 9070 XT,GPU [#0]: AMD Radeon RX 9070 XT,CPU [#0]: AMD Ryzen 7 9800X3D,S.M.A.R.T.: Drive,\n";
        let log = parse_hwinfo_csv(csv).unwrap();
        assert_eq!(log.samples.len(), 3);
        let (a, b) = log.span().unwrap();
        assert!((b - a - 4.001).abs() < 1e-6, "5:34:58.426 to 5:35:2.427: {}", b - a);
        let s = summarize(&log, None, None);
        let get = |k| s.channels.iter().find(|c| c.kind == k).unwrap();
        assert_eq!(get(ChannelKind::CpuClock).name, "Core Clocks (avg)", "nominal, not effective");
        assert_eq!(get(ChannelKind::GpuPower).name, "Total Board Power (TBP)");
        assert_eq!(get(ChannelKind::GpuPower).max, 260.0);
        // Only thermal throttling counts; a drive warning is not throttling.
        let th = s.throttle.unwrap();
        assert_eq!((th.channels, th.samples_checked, th.samples_flagged), (1, 3, 0));
    }

    /// A real log named by WARDEN_SENSOR_LOG (read-only, never kept): what Warden reads from it.
    #[test]
    #[ignore]
    fn reads_a_real_log() {
        let Ok(p) = std::env::var("WARDEN_SENSOR_LOG") else { return };
        let log = read_file(std::path::Path::new(&p)).unwrap();
        let (a, b) = log.span().unwrap();
        println!("{:?} {:?}, {} columns, span {a}..{b} ({:.0} s)", log.source, log.time_base, log.columns.len(), b - a);
        for c in log.columns.iter().filter(|c| c.kind != ChannelKind::Other) {
            println!("  {:?}: {}", c.kind, c.name);
        }
        let s = summarize(&log, None, None);
        println!("{s:#?}");
        println!("notes: {:?}", log.notes);
        // WARDEN_RUN_START (UTC seconds) and WARDEN_RUN_LEN: attach as the UI would.
        if let (Ok(st), Ok(len)) = (std::env::var("WARDEN_RUN_START"), std::env::var("WARDEN_RUN_LEN")) {
            let run = super::super::sensor_link::RunWindow { start: st.parse().unwrap(), len_s: len.parse().unwrap() };
            let offset = -5 * 3600; // a fixed test zone (UTC−5)
            let a = super::super::sensor_link::attach_from(&log, "log", Some(run), offset, false, 0).unwrap();
            println!("ATTACHED {:?}: {} samples", a.scope, a.summary.samples);
            for c in &a.summary.channels {
                println!(
                    "  {:<16} {:>8.1} {:>8.1} {:>8.1} {:>8.1}  ({})",
                    c.kind.label(),
                    c.min,
                    c.avg,
                    c.p95,
                    c.max,
                    c.name
                );
            }
            println!("  throttle {:?}, quality {:?}", a.summary.throttle, a.summary.quality);
        }
    }

    #[test]
    fn decode_variants() {
        let cases: &[(&[u8], &str)] = &[
            (b"abc", "abc"),
            (&[0xEF, 0xBB, 0xBF, b'a'], "a"),
            (&[b'5', b'0', b' ', 0xB0, b'C'], "50 °C"),
            ("50 °C".as_bytes(), "50 °C"),
            (&[0x80, 0x96, 0xE9], "€–é"),
            (&[0xFF, 0xFE, b'h', 0, b'i', 0], "hi"),
            (&[0xFE, 0xFF, 0, b'h', 0, b'i'], "hi"),
        ];
        for (bytes, want) in cases {
            assert_eq!(decode_text(bytes), *want, "{bytes:?}");
        }
    }

    #[test]
    fn delimiter_sniffing() {
        for (line, want) in [
            ("Date,Time,A", b','),
            ("Date;Time;A", b';'),
            ("\"Date\";\"Time\";\"A, B [x]\"", b';'),
            ("\"a;b;c\",x,y", b','),
            ("", b','),
        ] {
            assert_eq!(sniff_delimiter(line), want, "{line}");
        }
    }

    #[test]
    fn header_splitting() {
        for (raw, name, unit) in [
            ("CPU (Tctl/Tdie) [°C]", "CPU (Tctl/Tdie)", Some("°C")),
            ("  GPU Clock [MHz] ", "GPU Clock", Some("MHz")),
            ("IA: Thermal Throttling [Yes/No]", "IA: Thermal Throttling", Some("Yes/No")),
            ("No unit", "No unit", None),
            ("Empty unit []", "Empty unit", None),
            ("[only]", "[only]", None),
        ] {
            assert_eq!(split_header(raw), (name.to_string(), unit.map(str::to_string)), "{raw}");
        }
    }

    #[test]
    fn hwinfo_classification() {
        use ChannelKind::*;
        let cases = [
            ("CPU (Tctl/Tdie)", Some("°C"), CpuTemp),
            ("CPU Package", Some("°C"), CpuTemp),
            ("CPU Package", Some("W"), Other),
            ("CPU Package Power", Some("W"), CpuPower),
            ("GPU Temperature", Some("°C"), GpuTemp),
            ("GPU Temperature", Some("°F"), Other),
            ("GPU Hot Spot Temperature", Some("°C"), GpuHotspot),
            ("Total CPU Usage", Some("%"), CpuUsage),
            ("GPU Core Load", Some("%"), GpuUsage),
            ("Average Effective Clock", Some("MHz"), CpuClock),
            ("Core 0 Clock", Some("MHz"), Other),
            ("GPU Clock", Some("MHz"), GpuClock),
            ("GPU Power", Some("W"), GpuPower),
            ("Total Board Power (TBP)", Some("W"), GpuPower),
            ("GPU Memory Allocated", Some("MB"), GpuMemUsed),
            ("Physical Memory Used", Some("MB"), RamUsed),
            ("Physical Memory Available", Some("MB"), Other),
            ("IA: Thermal Throttling", Some("Yes/No"), ThrottleFlag),
            ("Package/Ring Power Limit Exceeded", Some("Yes/No"), ThrottleFlag),
            ("Performance Limit - Power", Some("Yes/No"), ThrottleFlag),
            ("Performance Limit - Thermal", Some("Yes/No"), ThrottleFlag),
            ("Performance Limit - Reliability Voltage", Some("Yes/No"), Other),
            ("Performance Limit - Max Operating Voltage", Some("Yes/No"), Other),
            ("Performance Limit - Utilization", Some("Yes/No"), Other),
            ("Core 0 T0 Usage", Some("%"), Other),
            ("Drive Temperature", Some("°C"), Other),
            ("", None, Other),
        ];
        for (name, unit, want) in cases {
            assert_eq!(classify_hwinfo(name, unit), want, "{name} {unit:?}");
        }
    }

    #[test]
    fn capframex_classification() {
        use ChannelKind::*;
        let cases = [
            ("CPU Package", "Temperature", CpuTemp),
            ("CPU Package", "Power", CpuPower),
            ("CPU Total", "Load", CpuUsage),
            ("CPU Max", "Clock", Other),
            ("GPU Core", "Temperature", GpuTemp),
            ("GPU Hot Spot", "Temperature", GpuHotspot),
            ("GPU Core", "Load", GpuUsage),
            ("GPU Core", "Clock", GpuClock),
            ("GPU Power", "Power", GpuPower),
            ("GPU TBP Sim", "Power", Other),
            ("GPU Memory Dedicated", "SmallData", GpuMemUsed),
            ("GPU Memory Dedicated Game", "SmallData", Other),
            ("Used Memory", "Data", RamUsed),
            ("RAM Game Used", "Data", Other),
            ("GPU Power Limit", "Factor", Other),
        ];
        for (name, kind, want) in cases {
            assert_eq!(classify_capframex(name, kind), want, "{name} {kind}");
        }
    }

    #[test]
    fn date_parts_and_times() {
        assert_eq!(parse_date_parts("13.12.2026"), Some((DateStyle::Dotted, [13, 12, 2026])));
        assert_eq!(parse_date_parts("3/4/2026"), Some((DateStyle::Slashed, [3, 4, 2026])));
        assert_eq!(parse_date_parts("2026-12-13"), Some((DateStyle::Iso, [2026, 12, 13])));
        assert_eq!(parse_date_parts("13-12-2026"), Some((DateStyle::Dashed, [13, 12, 2026])));
        for bad in ["", "2026", "1.2", "a.b.c", "1.2.3.4", "12:00:00", "1..2026", "1.2.20266"] {
            assert_eq!(parse_date_parts(bad), None, "{bad}");
        }
        assert_eq!(date_seconds([1, 1, 1970], DateOrder::DayMonthYear), Some(0.0));
        assert_eq!(date_seconds([29, 2, 2024], DateOrder::DayMonthYear), Some(19_782.0 * 86_400.0));
        assert_eq!(date_seconds([29, 2, 2026], DateOrder::DayMonthYear), None);
        assert_eq!(date_seconds([13, 12, 2026], DateOrder::MonthDayYear), None);
        let times = [
            ("14:03:21.123", Some(50_601.123)),
            ("13:6:2.286", Some(47_162.286)),
            ("0:00:00", Some(0.0)),
            ("14:03", Some(50_580.0)),
            ("14:03:21,5", Some(50_601.5)),
            ("2:03:21 PM", Some(50_601.0)),
            ("12:00:00 AM", Some(0.0)),
            ("24:00:00", None),
            ("13:00:00 PM", None),
            ("14:60:00", None),
            ("x", None),
            ("1:2:3:4", None),
            ("14:03:2a", None),
        ];
        for (s, want) in times {
            match (parse_time(s), want) {
                (Some(a), Some(b)) => assert!(approx(a, b), "{s}: {a}"),
                (a, b) => assert_eq!(a, b, "{s}"),
            }
        }
    }

    #[test]
    fn values() {
        let cases = [
            ("42", false, Some(42.0)),
            ("-1.5", false, Some(-1.5)),
            ("Yes", false, Some(1.0)),
            ("no", false, Some(0.0)),
            ("", false, None),
            ("N/A", false, None),
            ("NaN", false, None),
            ("inf", false, None),
            ("36,8", false, None),
            ("36,8", true, Some(36.8)),
            ("1.234,5", true, Some(1234.5)),
            ("1,2,3", true, None),
        ];
        for (s, comma, want) in cases {
            assert_eq!(parse_value(s, comma), want, "{s} {comma}");
        }
    }

    #[test]
    fn hwinfo_comma_log() {
        let log = parse_bytes(hwinfo(12).as_bytes()).unwrap();
        assert_eq!(log.version, FORMAT_VERSION);
        assert_eq!(log.source, SensorFormat::HwinfoCsv);
        assert_eq!(log.time_base, TimeBase::LocalClock);
        assert_eq!(log.date_order, Some(DateOrder::DayMonthYear));
        assert_eq!(log.columns.len(), 5, "trailing empty column dropped");
        assert_eq!(log.samples.len(), 12);
        assert_eq!(log.skipped_rows, 0);
        let kinds: Vec<_> = log.columns.iter().map(|c| c.kind).collect();
        use ChannelKind::*;
        assert_eq!(kinds, [CpuTemp, GpuTemp, CpuUsage, ThrottleFlag, Other]);
        assert_eq!(log.columns[0].unit.as_deref(), Some("°C"));
        assert_eq!(log.columns[1].group.as_deref(), Some("GPU [#0]: SYNTHETIC GPU"));
        let day = crate::civil::to_days(2026, 12, 13) as f64 * 86_400.0;
        assert!(approx(log.samples[0].t, day + 14.0 * 3600.0 + 3.0 * 60.0 + 21.123));
        assert!(approx(log.samples[11].t - log.samples[0].t, 11.0));
        assert_eq!(log.samples[0].values, vec![Some(50.5), Some(60.0), Some(0.0), Some(1.0), Some(1.1)]);
        assert_eq!(log.samples[1].values[3], Some(0.0));
    }

    #[test]
    fn hwinfo_semicolon_decimal_comma() {
        let text = "Date;Time;CPU Package [°C];GPU Power [W]\n\
                    01.02.2026;9:00:00,000;45,5;1.234,5\n\
                    01.02.2026;9:00:01,000;46,0;200\n\
                    Date;Time;CPU Package [°C];GPU Power [W]\n";
        let log = parse_hwinfo_csv(text).unwrap();
        assert_eq!(log.samples.len(), 2);
        assert_eq!(log.samples[0].values, vec![Some(45.5), Some(1234.5)]);
        assert_eq!(log.columns[1].kind, ChannelKind::GpuPower);
        assert!(log.notes.iter().any(|n| n.contains("Semicolon")));
    }

    #[test]
    fn hwinfo_windows_1252_and_bom() {
        // ANSI: the degree sign is the single byte 0xB0.
        let mut ansi = b"Date,Time,CPU Package [".to_vec();
        ansi.push(0xB0);
        ansi.extend_from_slice(b"C]\r\n13.12.2026,10:00:00.000,40\r\n13.12.2026,10:00:01.000,41\r\n");
        let log = parse_bytes(&ansi).unwrap();
        assert_eq!(log.columns[0].unit.as_deref(), Some("°C"));
        assert_eq!(log.columns[0].kind, ChannelKind::CpuTemp);
        assert!(log.notes.iter().any(|n| n.contains("No trailing header")));

        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(hwinfo(3).as_bytes());
        let log = parse_bytes(&bom).unwrap();
        assert_eq!(log.samples.len(), 3);
        assert_eq!(log.columns[0].kind, ChannelKind::CpuTemp);
    }

    #[test]
    fn hwinfo_trailer_extends_columns_and_stops() {
        let text = "Date,Time,CPU Package [°C],\n\
                    13.12.2026,10:00:00.000,40,\n\
                    13.12.2026,10:00:01.000,41,7,\n\
                    Date,Time,CPU Package [°C],GPU Clock [MHz],\n\
                    ,,CPU [#0],GPU [#0],\n\
                    13.12.2026,10:00:02.000,99,99,\n";
        let log = parse_hwinfo_csv(text).unwrap();
        assert_eq!(log.columns.len(), 2);
        assert_eq!(log.columns[1].kind, ChannelKind::GpuClock);
        assert_eq!(log.samples.len(), 2);
        assert_eq!(log.samples[0].values, vec![Some(40.0), None]);
        assert_eq!(log.samples[1].values, vec![Some(41.0), Some(7.0)]);
        assert!(log.notes.iter().any(|n| n.contains("after the trailing header")));
    }

    #[test]
    fn hwinfo_malformed_rows_are_counted() {
        let text = "Date,Time,CPU Package [°C]\n\
                    13.12.2026,10:00:00.000,40\n\
                    garbage\n\
                    32.12.2026,10:00:01.000,41\n\
                    13.12.2026,25:00:00,41\n\
                    13.12.2026,10:00:02.000,42,17\n\
                    \"unterminated,10:00:03,1\n";
        let log = parse_hwinfo_csv(text).unwrap();
        assert_eq!(log.samples.len(), 1);
        assert!(log.skipped_rows >= 4, "{}", log.skipped_rows);
        assert!(log.notes.iter().any(|n| n.contains("skipped")));
    }

    #[test]
    fn hwinfo_date_orders() {
        let rows = |dates: &[(&str, &str)]| {
            let mut s = String::from("Date,Time,X [W]\n");
            for (d, t) in dates {
                s += &format!("{d},{t},1\n");
            }
            s
        };
        // Single-day slash log: either order gives the same timeline -> ambiguous.
        let log = parse_hwinfo_csv(&rows(&[("03/04/2026", "10:00:00"), ("03/04/2026", "10:00:02")])).unwrap();
        assert_eq!(log.date_order, None);
        assert_eq!(log.time_base, TimeBase::SinceStart);
        assert_eq!(log.samples[0].t, 0.0);
        assert!(approx(log.samples[1].t, 2.0));
        assert!(log.notes.iter().any(|n| n.contains("ambiguous")));

        // Evidence in any row decides for all rows.
        let log = parse_hwinfo_csv(&rows(&[("03/04/2026", "23:59:59"), ("13/04/2026", "0:00:00")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::DayMonthYear));
        let log = parse_hwinfo_csv(&rows(&[("12/31/2026", "23:59:59"), ("01/01/2027", "0:00:00")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::MonthDayYear));
        assert!(approx(log.samples[1].t - log.samples[0].t, 1.0));

        // Both valid but only month/day keeps time moving forward.
        let log = parse_hwinfo_csv(&rows(&[("01/02/2026", "23:59:59"), ("02/01/2026", "0:00:00")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::MonthDayYear));

        // Both valid, both forward, different timelines: refuse to guess.
        let err = parse_hwinfo_csv(&rows(&[("03/04/2026", "10:00:00"), ("04/04/2026", "10:00:00")])).unwrap_err();
        assert!(err.contains("cannot be determined"), "{err}");

        // Running past midnight: only one order keeps the log continuous.
        let log = parse_hwinfo_csv(&rows(&[("12/05/2026", "23:59:59"), ("12/06/2026", "0:00:01")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::MonthDayYear));
        assert!(approx(log.samples[1].t - log.samples[0].t, 2.0));
        let log = parse_hwinfo_csv(&rows(&[("05/12/2026", "23:59:59"), ("06/12/2026", "0:00:01")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::DayMonthYear));

        // Dotted single-day: day-first by convention, noted.
        let log = parse_hwinfo_csv(&rows(&[("03.04.2026", "10:00:00"), ("03.04.2026", "10:00:01")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::DayMonthYear));
        assert_eq!(log.time_base, TimeBase::LocalClock);

        // ISO dates.
        let log = parse_hwinfo_csv(&rows(&[("2026-04-03", "10:00:00"), ("2026-04-03", "10:00:01")])).unwrap();
        assert_eq!(log.date_order, Some(DateOrder::YearMonthDay));

        // Mixed styles: rows in the second style are skipped.
        let log = parse_hwinfo_csv(&rows(&[("2026-04-03", "10:00:00"), ("03.04.2026", "10:00:01")])).unwrap();
        assert_eq!(log.samples.len(), 1);
        assert_eq!(log.skipped_rows, 1);
    }

    /// Integrated graphics listed first: every GPU figure comes from the card
    /// that did the work, and the summary names it.
    #[test]
    fn two_graphics_cards_are_never_mixed() {
        let csv = "Date,Time,GPU Clock [MHz],GPU Temperature [°C],GPU Core Load [%],GPU Clock [MHz],GPU Core Load [%],GPU Power [W]\n\
                   13.12.2026,10:00:00,600,45,3,2700,97,300\n\
                   13.12.2026,10:00:01,600,45,5,2800,99,310\n";
        let trailer = "Date,Time,GPU Clock [MHz],GPU Temperature [°C],GPU Core Load [%],GPU Clock [MHz],GPU Core Load [%],GPU Power [W]\n\
                       ,,GPU [#0]: Integrated,GPU [#0]: Integrated,GPU [#0]: Integrated,GPU [#1]: Fast Card,GPU [#1]: Fast Card,GPU [#1]: Fast Card\n";
        let log = parse_hwinfo_csv(&format!("{csv}{trailer}")).unwrap();
        let s = summarize(&log, None, None);
        let avg = |k| s.channels.iter().find(|c| c.kind == k).map(|c| c.avg);
        assert_eq!(avg(ChannelKind::GpuClock), Some(2750.0));
        assert_eq!(avg(ChannelKind::GpuUsage), Some(98.0));
        assert_eq!(avg(ChannelKind::GpuPower), Some(305.0));
        assert_eq!(avg(ChannelKind::GpuTemp), None, "only the other card has one");
        assert!(s.missing.contains(&ChannelKind::GpuTemp));
        assert!(s.notes.iter().any(|n| n.ends_with("GPU [#1]: Fast Card.")), "{:?}", s.notes);
        assert!(!log.notes.iter().any(|n| n.contains("columns match")), "{:?}", log.notes);

        // Cut off before the group names: said, not guessed.
        let log = parse_hwinfo_csv(csv).unwrap();
        assert!(log.notes.iter().any(|n| n.contains("more than one graphics card")), "{:?}", log.notes);
    }

    #[test]
    fn errors_are_clear() {
        let many: String = (0..2001).map(|i| format!(",S{i} [W]")).collect();
        let cases: Vec<(Vec<u8>, &str)> = vec![
            (vec![], "empty"),
            (b"   \r\n\r\n".to_vec(), "empty"),
            (HEADER.as_bytes().to_vec(), "no readable sensor rows"),
            (format!("{HEADER}\n{HEADER}\n{GROUPS}\n").into_bytes(), "no readable sensor rows"),
            (b"Name,Value,Other\nfoo,1,2\n".to_vec(), "Date and Time"),
            (b"Date,Time\n13.12.2026,10:00:00\n".to_vec(), "at least one sensor"),
            (format!("Date,Time{many}\n").into_bytes(), "at most 2000"),
            (b"Date,Time,A [W]\n13.12.2026,10:00:00,36,8\n".to_vec(), "comma decimal"),
            (b"{\"Runs\": [}".to_vec(), "CapFrameX"),
            (b"{\"Info\": {}}".to_vec(), "no runs"),
        ];
        for (bytes, want) in cases {
            let err = parse_bytes(&bytes).unwrap_err();
            assert!(err.contains(want), "{:?}: {err}", String::from_utf8_lossy(&bytes));
        }
        let err = read_file(Path::new("definitely/not/here.csv")).unwrap_err();
        assert!(err.contains("Cannot open"));
    }

    #[test]
    fn limits_are_enforced() {
        let tiny = Limits { max_bytes: 100, ..Limits::default() };
        assert!(parse_bytes_with(hwinfo(10).as_bytes(), &tiny).unwrap_err().contains("too large"));
        let rows = Limits { max_rows: 5, ..Limits::default() };
        assert!(parse_bytes_with(hwinfo(10).as_bytes(), &rows).unwrap_err().contains("more than 5 rows"));
        let cells = Limits { max_cells: 20, ..Limits::default() };
        assert!(parse_bytes_with(hwinfo(10).as_bytes(), &cells).unwrap_err().contains("too large"));
        // Rows shorter than the header count at the header's width.
        let mut short = String::from("Date,Time,A [W],B [W],C [W],D [W],E [W],F [W]\n");
        for s in 0..12 {
            short += &format!("1.12.2026,10:00:{s:02}.000,1.0\n");
        }
        let err = parse_bytes_with(short.as_bytes(), &cells).unwrap_err();
        assert!(err.contains("12 rows of 6 sensors"), "{err}");
        let cols = Limits { max_columns: 2, ..Limits::default() };
        assert!(parse_bytes_with(hwinfo(10).as_bytes(), &cols).unwrap_err().contains("at most 2"));
        assert!(parse_capframex_json_with(&cfx_json(), None, &cols).unwrap_err().contains("at most 2"));
    }

    #[test]
    fn garbage_never_panics() {
        let inputs: Vec<Vec<u8>> = vec![
            vec![0xFF; 64],
            vec![0xFF, 0xFE, 0x00],
            b"\"".to_vec(),
            b"Date,Time,\"".to_vec(),
            b"Date;Time;A\n;;\n;\n".to_vec(),
            b"Date,Time,A\n1/2/3,1:2,x\n".to_vec(),
            b"{".to_vec(),
            b"{\"Runs\":[{\"SensorData2\":{\"MeasureTime\":{\"Values\":[\"x\",null]}}}]}".to_vec(),
            b"{\"Runs\":[{\"SensorData2\":5}]}".to_vec(),
            (0u8..=255).collect(),
        ];
        for b in inputs {
            let _ = parse_bytes(&b);
        }
    }

    fn cfx_json() -> String {
        r#"{"Hash":"x","Info":{"ProcessName":"game.exe"},"Runs":[
            {"CaptureData":{"MsBetweenPresents":[16.6,16.7]},"SensorData2":null},
            {"CaptureData":{"MsBetweenPresents":[16.6]},
             "SensorData2":{
               "MeasureTime":{"Name":"MeasureTime","Type":"Time","Values":[0.0,0.25,0.5,"NaN"]},
               "BetweenMeasureTime":{"Name":"BetweenMeasureTime","Type":"Time","Values":[0.0,0.25,0.25,0.25]},
               "/amdcpu/0/temperature/2":{"Name":"CPU Package","Type":"Temperature","StableIdentifier":"s","Values":[55.0,"NaN",57.0,58.0]},
               "/gpu-nvidia/0/load/0":{"Name":"GPU Core","Type":"Load","Values":[90.0,95.0,null]},
               "/ram/data/0":{"Name":"Used Memory","Type":"Data","Values":[12.5,12.6,12.7,12.8]}
             }}]}"#
            .to_string()
    }

    #[test]
    fn capframex_sensor_data2() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(cfx_json().as_bytes());
        let log = parse_bytes(&bytes).unwrap();
        assert_eq!(log.source, SensorFormat::CapFrameXJson);
        assert_eq!(log.time_base, TimeBase::SinceStart);
        assert_eq!(log.date_order, None);
        assert_eq!(log.columns.len(), 3);
        assert_eq!(log.samples.len(), 3, "NaN MeasureTime skipped");
        assert_eq!(log.skipped_rows, 1);
        let cpu = log.channel(ChannelKind::CpuTemp, None).unwrap();
        let gpu = log.channel(ChannelKind::GpuUsage, None).unwrap();
        let ram = log.channel(ChannelKind::RamUsed, None).unwrap();
        assert_eq!(log.columns[cpu].unit.as_deref(), Some("°C"));
        assert_eq!(log.columns[ram].unit.as_deref(), Some("GB"));
        assert_eq!(log.columns[cpu].group.as_deref(), Some("/amdcpu/0/temperature/2"));
        assert_eq!(log.samples[1].values[cpu], None, "\"NaN\" is no reading");
        assert_eq!(log.samples[2].values[gpu], None, "null is no reading");
        assert!(approx(log.samples[2].t, 0.5));
        assert!(log.notes.iter().any(|n| n.contains("run 2")));
        assert!(log.notes.iter().any(|n| n.contains("different number of values")));

        let err = parse_capframex_json(&cfx_json(), Some(0)).unwrap_err();
        assert!(err.contains("MeasureTime"), "{err}");
        assert!(parse_capframex_json(&cfx_json(), Some(5)).unwrap_err().contains("does not exist"));
        let old = r#"{"Runs":[{"SensorData":{"MeasureTime":[0.0]}}]}"#;
        assert!(parse_capframex_json(old, None).unwrap_err().contains("older SensorData"));
        let none = r#"{"Runs":[{"CaptureData":{}}]}"#;
        assert!(parse_capframex_json(none, None).unwrap_err().contains("no sensor data"));
    }

    #[test]
    fn serde_round_trip() {
        let log = parse_bytes(hwinfo(3).as_bytes()).unwrap();
        let json = serde_json::to_string(&log).unwrap();
        assert_eq!(serde_json::from_str::<SensorLog>(&json).unwrap(), log);
        let sum = summarize(&log, None, None);
        let json = serde_json::to_string(&sum).unwrap();
        assert_eq!(serde_json::from_str::<Summary>(&json).unwrap(), sum);
    }

    /// Log with one column per given kind name and samples at `times`.
    fn synthetic(times: &[f64], cols: &[(&str, &str)], value: impl Fn(usize, usize) -> Option<f64>) -> SensorLog {
        SensorLog {
            version: FORMAT_VERSION,
            source: SensorFormat::HwinfoCsv,
            time_base: TimeBase::SinceStart,
            date_order: None,
            starts: vec![],
            columns: cols
                .iter()
                .map(|(n, u)| Channel {
                    name: n.to_string(),
                    unit: Some(u.to_string()),
                    kind: classify_hwinfo(n, Some(u)),
                    group: None,
                })
                .collect(),
            samples: times
                .iter()
                .enumerate()
                .map(|(i, &t)| Sample { t, values: (0..cols.len()).map(|c| value(i, c)).collect() })
                .collect(),
            skipped_rows: 0,
            notes: vec![],
        }
    }

    #[test]
    fn summary_full_window() {
        let log = parse_bytes(hwinfo(20).as_bytes()).unwrap();
        let s = summarize(&log, None, None);
        assert_eq!(s.samples, 20);
        assert!(approx(s.median_interval_s.unwrap(), 1.0));
        assert!(approx(s.coverage, 1.0));
        assert!(s.gaps.is_empty());
        assert!(s.quality.is_empty(), "{:?}", s.quality);
        let cpu = s.channels.iter().find(|c| c.kind == ChannelKind::CpuTemp).unwrap();
        assert_eq!((cpu.count, cpu.min, cpu.max), (20, 50.5, 69.5));
        assert!(approx(cpu.avg, 60.0));
        assert_eq!(cpu.p95, 68.5, "nearest rank: 19th of 20");
        // Missing channels are listed, never reported as zero.
        assert!(s.missing.contains(&ChannelKind::GpuPower));
        assert!(s.missing.contains(&ChannelKind::RamUsed));
        assert!(!s.channels.iter().any(|c| c.kind == ChannelKind::GpuPower));
        let th = s.throttle.unwrap();
        assert_eq!((th.channels, th.samples_checked, th.samples_flagged), (1, 20, 5));
    }

    #[test]
    fn summary_partial_window_and_gaps() {
        let times: Vec<f64> = (0..20).map(|i| i as f64).chain((40..60).map(|i| i as f64)).collect();
        let log = synthetic(&times, &[("GPU Power", "W"), ("CPU Package Power", "W")], |i, c| {
            (c == 0 || i < 5).then_some(100.0 + i as f64)
        });
        // Interior gap 19..40.
        let s = summarize(&log, None, None);
        assert_eq!(s.gaps, vec![Gap { start: 19.0, end: 40.0 }]);
        assert!(approx(s.coverage, 38.0 / 59.0));
        assert!(s.quality.iter().any(|q| matches!(q, Quality::Gaps { count: 1, .. })));
        assert!(s.quality.iter().any(|q| matches!(q, Quality::WindowNotCovered { .. })));
        assert!(s.throttle.is_none(), "no throttle channel => unknown, not zero");

        // Window extends past the end of the log: half covered.
        let s = summarize(&log, Some(50.0), Some(68.0));
        assert_eq!(s.samples, 10);
        assert!(approx(s.coverage, 9.0 / 18.0), "{}", s.coverage);
        assert_eq!(s.gaps, vec![Gap { start: 59.0, end: 68.0 }]);
        // CPU power has a column but no readings in this window.
        assert_eq!(s.no_data, vec![ChannelKind::CpuPower]);
        assert!(!s.missing.contains(&ChannelKind::CpuPower));

        // Window with no samples at all.
        let s = summarize(&log, Some(25.0), Some(30.0));
        assert_eq!(s.samples, 0);
        assert_eq!(s.coverage, 0.0);
        assert!(s.quality.contains(&Quality::EmptyWindow));
        assert!(s.channels.is_empty());

        // Reversed window is swapped and noted.
        let s = summarize(&log, Some(10.0), Some(5.0));
        assert_eq!((s.from, s.to, s.samples), (5.0, 10.0, 6));
        assert!(!s.notes.is_empty());
        assert!(s.quality.contains(&Quality::TooFewSamples { samples: 6 }));
    }

    #[test]
    fn summary_irregular_and_empty_log() {
        let times: Vec<f64> = (0..30).map(|i| i as f64 + if i % 2 == 0 { 0.0 } else { 0.7 }).collect();
        let log = synthetic(&times, &[("GPU Clock", "MHz")], |_, _| Some(1800.0));
        let s = summarize(&log, None, None);
        assert!(s.quality.contains(&Quality::IrregularInterval), "{:?}", s.quality);

        let empty = synthetic(&[], &[("GPU Clock", "MHz")], |_, _| None);
        let s = summarize(&empty, None, None);
        assert_eq!(s.samples, 0);
        assert_eq!(s.median_interval_s, None);
        assert!(s.quality.contains(&Quality::EmptyWindow));
        assert_eq!(s.no_data, vec![ChannelKind::GpuClock]);
    }
}

/// Property tests (security review before 1.0): any sensor log a user
/// attaches gives a result or an error, never a panic.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn cell() -> impl Strategy<Value = String> {
        prop_oneof![
            3 => (0.0f64..200.0).prop_map(|v| format!("{v:.3}")),
            1 => prop_oneof![Just("Yes"), Just("No"), Just(""), Just("13.12.2026"), Just("2026-12-13"),
                             Just("14:03:21.123"), Just("99:99:99"), Just("1,5"), Just("\""), Just("°C")]
                .prop_map(String::from),
            1 => proptest::string::string_regex("[ -~]{0,8}").unwrap(),
        ]
    }

    /// An HWiNFO-like log: Date,Time header then rows with random cells.
    fn hwinfo() -> impl Strategy<Value = String> {
        (
            proptest::collection::vec("[A-Za-z ]{1,8} \\[(°C|%|MHz|W|V|Yes/No)\\]", 0..6),
            prop_oneof![Just(","), Just(";")],
            proptest::collection::vec(proptest::collection::vec(cell(), 0..9), 0..30),
        )
            .prop_map(|(names, sep, rows)| {
                let mut s = format!("Date{sep}Time");
                for n in names {
                    s += &format!("{sep}\"{n}\"");
                }
                for row in rows {
                    s += "\r\n";
                    s += &row.join(sep);
                }
                s
            })
    }

    /// CapFrameX JSON with random sensor entries.
    fn capframex() -> impl Strategy<Value = String> {
        let value = prop_oneof![
            any::<f64>().prop_map(|v| serde_json::json!(v)),
            "[ -~]{0,6}".prop_map(|s| serde_json::json!(s)),
            Just(serde_json::Value::Null),
            proptest::collection::vec(any::<i32>(), 0..5).prop_map(|v| serde_json::json!(v)),
        ];
        let entry = ("[A-Za-z ]{0,8}", "[A-Za-z]{0,6}", proptest::collection::vec(value, 0..8))
            .prop_map(|(name, kind, values)| serde_json::json!({"Name": name, "Type": kind, "Values": values}));
        (proptest::collection::vec(entry, 0..5), proptest::collection::vec(any::<f64>(), 0..8)).prop_map(
            |(entries, time)| {
                let mut data = serde_json::Map::new();
                for (i, e) in entries.into_iter().enumerate() {
                    data.insert(format!("s{i}"), e);
                }
                data.insert("MeasureTime".into(), serde_json::json!({"Values": time}));
                serde_json::json!({"Runs": [{"SensorData2": data}]}).to_string()
            },
        )
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        #[test]
        fn random_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..1024)) {
            let _ = parse_bytes(&bytes);
        }

        #[test]
        fn damaged_hwinfo_logs_never_panic(text in hwinfo()) {
            let _ = parse_hwinfo_csv(&text);
            let _ = parse_bytes(text.as_bytes());
        }

        #[test]
        fn damaged_capframex_files_never_panic(text in capframex(), run in proptest::option::of(0usize..3)) {
            let _ = parse_capframex_json(&text, run);
            let _ = parse_bytes(text.as_bytes());
        }

        #[test]
        fn any_text_never_panics(text in "(?s).{0,300}") {
            let _ = parse_hwinfo_csv(&text);
            let _ = parse_capframex_json(&text, None);
            let _ = split_header(&text);
            let _ = classify_hwinfo(&text, Some(&text));
        }
    }
}
