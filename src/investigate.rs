//! Investigation sessions (v0.6, phase 3): a user-started, time-limited
//! recording of system-wide counters at 1 Hz, and the analysis of it.
//!
//! Everything sampled is system-wide, through PDH counters that need no admin:
//! processor utility, frequency and performance limit, DPC and interrupt time,
//! available and committed memory, hard faults, disk latency and queue, and
//! dedicated GPU memory per adapter. Nothing identifies programs: the GPU
//! engine utilisation counters are deliberately not used, because Windows
//! records them per process (each instance names a process id).
//!
//! The analysis is pure, so every rule is tested with fixture samples.
//! Investigations judge only what they saw: a quiet session can't show a
//! limit that only appears under load, and the report says so.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::findings::{Area, Confidence, Finding, Origin, Severity};

/// One sample. None = the counter wasn't available.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sample {
    /// Seconds since the start.
    pub t: u32,
    /// Processor utility (can exceed 100 when boosting; capped at 100 here).
    pub cpu: Option<f32>,
    /// Lower of "% of Maximum Frequency" and "% Performance Limit": 100 = nothing held it back.
    pub cpu_cap: Option<f32>,
    pub freq_mhz: Option<f32>,
    pub dpc: Option<f32>,
    pub interrupt: Option<f32>,
    pub avail_mb: Option<f32>,
    pub commit_pct: Option<f32>,
    /// Pages read from disk per second (hard faults that went to the pagefile or files).
    pub pages_in: Option<f32>,
    pub disk_ms: Option<f32>,
    pub disk_queue: Option<f32>,
    /// Highest dedicated GPU memory use across adapters, MB.
    pub gpu_mb: Option<f32>,
}

/// What the analysis needs to know about the PC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub ram_mb: Option<f32>,
    /// Video memory of the only discrete graphics card, MB. None with several or unknown.
    pub vram_mb: Option<f32>,
    /// The active power plan's maximum processor state, percent.
    pub plan_max_state: Option<u32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// Unix seconds at the start.
    pub started: u64,
    /// Requested length, seconds.
    pub planned_s: u32,
    pub stopped_early: bool,
    pub context: Context,
    pub samples: Vec<Sample>,
}

impl Report {
    pub fn duration_s(&self) -> u32 {
        self.samples.last().map_or(0, |s| s.t + 1)
    }
}

// ---------------------------------------------------------------------------
// Analysis
// ---------------------------------------------------------------------------

/// Total seconds and longest run of consecutive seconds where `cond` held.
fn spans(samples: &[Sample], cond: impl Fn(&Sample) -> bool) -> (u32, u32) {
    let (mut total, mut run, mut longest) = (0, 0, 0);
    for s in samples {
        if cond(s) {
            total += 1;
            run += 1;
            longest = longest.max(run);
        } else {
            run = 0;
        }
    }
    (total, longest)
}

fn avg(v: impl Iterator<Item = f32>) -> Option<f32> {
    let (mut sum, mut n) = (0.0, 0);
    for x in v {
        sum += x;
        n += 1;
    }
    (n > 0).then(|| sum / n as f32)
}

fn max(v: impl Iterator<Item = f32>) -> Option<f32> {
    v.fold(None, |m: Option<f32>, x| Some(m.map_or(x, |m| m.max(x))))
}

fn secs(n: u32) -> String {
    if n >= 120 {
        format!("{} min", (n + 30) / 60)
    } else {
        format!("{n} s")
    }
}

fn base(key: &str, area: Area, title: &str, severity: Severity) -> Finding {
    Finding {
        key: format!("inv:{key}"),
        origin: Origin::Investigation,
        area,
        title: title.into(),
        severity,
        confidence: None,
        found: String::new(),
        evidence: Vec::new(),
        why: String::new(),
        todo: None,
        fix: None,
        link: None,
        tradeoffs: None,
        reversibility: None,
        validation: None,
    }
}

const MEASURED: &str = "Measured during the investigation; it can differ in other conditions.";
const RERUN: &str = "Run another investigation doing the same thing and compare.";

/// Busy: processor utility at or above this.
const BUSY: f32 = 50.0;
/// Held back: capacity below this while busy.
const HELD: f32 = 90.0;

fn cpu_limit(r: &Report) -> Finding {
    let s = &r.samples;
    let (busy, _) = spans(s, |x| x.cpu.is_some_and(|c| c >= BUSY) && x.cpu_cap.is_some());
    let (held, longest) = spans(s, |x| x.cpu.is_some_and(|c| c >= BUSY) && x.cpu_cap.is_some_and(|c| c < HELD));
    if busy < 30 {
        let mut f = base("cpu_limit", Area::Processor, "Processor speed under load", Severity::Informational);
        f.found = if busy == 0 {
            "The processor wasn't busy during the investigation, so it can't tell whether anything holds it \
             back under load."
                .into()
        } else {
            format!(
                "The processor was busy for only {} during the investigation, too little to tell whether \
                 anything holds it back under load.",
                secs(busy)
            )
        };
        f.why = "Limits from power plans, power or temperature only show when the processor works hard.".into();
        f.todo = Some("Run the investigation while gaming or doing something demanding.".into());
        return f;
    }
    let lowest = s.iter().filter(|x| x.cpu.is_some_and(|c| c >= BUSY)).filter_map(|x| x.cpu_cap).fold(100.0, f32::min);
    if held * 10 < busy || held < 10 {
        let mut f = base("cpu_limit", Area::Processor, "Processor speed under load", Severity::Healthy);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("The processor ran at its full capacity while busy ({} busy).", secs(busy));
        f.why = "Nothing held the processor back during this investigation.".into();
        return f;
    }
    let mut f = base("cpu_limit", Area::Processor, "Processor held back under load", Severity::NeedsAttention);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = format!(
        "While busy, the processor ran below its full capacity for {} of {} (down to {lowest:.0}%).",
        secs(held),
        secs(busy)
    );
    f.evidence = vec![format!("Longest stretch: {}.", secs(longest))];
    if let Some(m) = r.context.plan_max_state.filter(|m| *m < 100) {
        f.evidence.push(format!("The active power plan sets the maximum processor state to {m}%."));
        f.why = "The power plan caps the processor, which lowers frame rates in processor-heavy games.".into();
        f.todo = Some(
            "Set the maximum processor state to 100% (Hardware checks in Diagnostics point to the setting).".into(),
        );
    } else {
        f.why = "With the power plan at full speed, this usually means a power or temperature limit: the cooler \
                 can't keep up, the board limits power, or a laptop is on a quiet power mode. Warden can't read \
                 temperatures without a kernel driver, so it can't say which."
            .into();
        f.todo = Some(
            "Check processor temperature under load with a monitoring tool (HWiNFO can log it, and Warden can import \
             the log next to a benchmark). Clean dust filters and check the cooler is seated and its fan runs."
                .into(),
        );
    }
    f.validation = Some(RERUN.into());
    f
}

fn driver_time(r: &Report) -> Finding {
    let s = &r.samples;
    let total = |x: &Sample| match (x.dpc, x.interrupt) {
        (Some(a), Some(b)) => Some(a + b),
        _ => None,
    };
    let values: Vec<f32> = s.iter().filter_map(total).collect();
    if values.is_empty() {
        let mut f = base("driver_time", Area::Drivers, "Time spent in drivers", Severity::UnableToVerify);
        f.found = "The DPC and interrupt counters weren't available.".into();
        f.why = "Without them Warden can't tell whether drivers interrupt the processor too much.".into();
        return f;
    }
    let (high, longest) = spans(s, |x| total(x).is_some_and(|v| v >= 5.0));
    let peak = max(values.iter().copied()).unwrap_or(0.0);
    let mean = avg(values.iter().copied()).unwrap_or(0.0);
    let ev = vec![format!("Average {mean:.1}% of processor time, peak {peak:.1}%.")];
    if high >= 10 {
        let mut f = base("driver_time", Area::Drivers, "High time spent in drivers", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!(
            "Drivers (DPC and interrupt time) used 5% or more of the processor for {} (longest {}).",
            secs(high),
            secs(longest)
        );
        f.evidence = ev;
        f.why = "Time in drivers can't be used by games, and long driver calls delay frames and input, which shows \
                 as stutter and audio crackle. Usual sources: network and Wi-Fi, audio, storage and USB drivers, \
                 and some RGB or monitoring tools. Warden measures the total only; naming the driver needs a \
                 kernel trace, which is under safety review."
            .into();
        f.todo = Some(
            "Update network, audio and chipset drivers from the maker's site, and close monitoring or RGB tools \
             to see whether it drops. LatencyMon names the driver if you want to dig in."
                .into(),
        );
        f.validation = Some(RERUN.into());
        return f;
    }
    let mut f = base("driver_time", Area::Drivers, "Time spent in drivers", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = format!("Drivers used little processor time (average {mean:.1}%).");
    f.evidence = ev;
    f.why = "Driver time stayed low, so drivers didn't hold up the processor during this investigation.".into();
    f
}

fn memory_pressure(r: &Report) -> Finding {
    let s = &r.samples;
    let floor = r.context.ram_mb.map_or(1024.0, |t| (t * 0.05).max(1024.0));
    let (low, longest) = spans(s, |x| x.avail_mb.is_some_and(|a| a < floor) || x.commit_pct.is_some_and(|c| c >= 90.0));
    let (paging, _) = spans(s, |x| x.pages_in.is_some_and(|p| p >= 1000.0));
    let min_avail = s.iter().filter_map(|x| x.avail_mb).fold(f32::MAX, f32::min);
    if s.iter().all(|x| x.avail_mb.is_none()) {
        let mut f = base("memory", Area::Memory, "Memory during the investigation", Severity::UnableToVerify);
        f.found = "The memory counters weren't available.".into();
        f.why = "Without them Warden can't tell whether memory ran short.".into();
        return f;
    }
    let mut ev = vec![format!("Lowest available memory: {:.1} GB.", min_avail / 1024.0)];
    if paging > 0 {
        ev.push(format!("Windows read heavily from disk to make up for memory for {}.", secs(paging)));
    }
    if low >= 10 {
        let mut f = base("memory", Area::Memory, "Memory ran short", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("Available memory ran low for {} (longest {}).", secs(low), secs(longest));
        f.evidence = ev;
        f.why = "When memory runs short, Windows moves data to disk and back, which causes long stutters, \
                 especially when switching between a game and other programs."
            .into();
        f.todo = Some(
            "Close browsers and other large programs before gaming. If it happens with little else open, more \
             memory would help."
                .into(),
        );
        f.validation = Some(RERUN.into());
        return f;
    }
    let mut f = base("memory", Area::Memory, "Memory during the investigation", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = "There was always enough free memory.".into();
    f.evidence = ev;
    f.why = "Memory didn't run short, so Windows didn't have to move data to disk to make room.".into();
    f
}

fn storage_stalls(r: &Report) -> Finding {
    let s = &r.samples;
    if s.iter().all(|x| x.disk_ms.is_none()) {
        let mut f = base("disk", Area::Storage, "Storage response time", Severity::UnableToVerify);
        f.found = "The disk counters weren't available.".into();
        f.why = "Without them Warden can't tell whether storage stalled.".into();
        return f;
    }
    let (slow, longest) = spans(s, |x| x.disk_ms.is_some_and(|ms| ms >= 50.0));
    let peak = max(s.iter().filter_map(|x| x.disk_ms)).unwrap_or(0.0);
    let ev = vec![format!("Slowest second: {peak:.0} ms per request on average.")];
    if slow >= 5 {
        let mut f = base("disk", Area::Storage, "Storage stalled", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("Storage took 50 ms or more per request for {} (longest {}).", secs(slow), secs(longest));
        f.evidence = ev;
        f.why = "A game waiting on storage hitches while it loads textures or areas. Hard disks under load and \
                 nearly full or failing drives are the usual causes."
            .into();
        f.todo = Some(
            "Keep games on an SSD where possible, keep some free space, and check the drive's health on Hardware. \
             Large downloads or updates running at the same time also cause this."
                .into(),
        );
        f.validation = Some(RERUN.into());
        return f;
    }
    let mut f = base("disk", Area::Storage, "Storage response time", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = "Storage responded quickly throughout.".into();
    f.evidence = ev;
    f.why = "No stalls long enough to cause hitches.".into();
    f
}

fn video_memory(r: &Report) -> Option<Finding> {
    let vram = r.context.vram_mb?;
    let s = &r.samples;
    let peak = max(s.iter().filter_map(|x| x.gpu_mb))?;
    let (full, _) = spans(s, |x| x.gpu_mb.is_some_and(|m| m >= vram * 0.95));
    let ev = vec![format!("Peak use: {:.1} of {:.1} GB.", peak / 1024.0, vram / 1024.0)];
    if full >= 10 {
        let mut f = base("vram", Area::Gaming, "Video memory full", Severity::PotentialImprovement);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("Video memory was 95% full or more for {}.", secs(full));
        f.evidence = ev;
        f.why = "When video memory is full, textures spill into system memory, which is much slower to reach and \
                 causes stutter and blurry textures. A full reading can also just mean a game caches generously, \
                 so treat it as a hint."
            .into();
        f.todo = Some("If games stutter, lower texture quality one step and compare.".into());
        f.validation = Some(RERUN.into());
        return Some(f);
    }
    let mut f = base("vram", Area::Gaming, "Video memory", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = "Video memory never filled up.".into();
    f.evidence = ev;
    f.why = "There was room to spare for textures.".into();
    Some(f)
}

/// Findings from a report, most severe first.
pub fn analyse(r: &Report) -> Vec<Finding> {
    if r.samples.len() < 30 {
        let mut f = base("short", Area::Windows, "Investigation too short", Severity::UnableToVerify);
        f.found = format!("The investigation recorded only {} seconds.", r.samples.len());
        f.why = "At least 30 seconds are needed to tell short spikes from sustained problems.".into();
        f.todo = Some("Run it for a few minutes while doing what you want to check.".into());
        return vec![f];
    }
    let mut out = vec![cpu_limit(r), driver_time(r), memory_pressure(r), storage_stalls(r)];
    out.extend(video_memory(r));
    out.sort_by_key(|f| f.severity);
    out
}

/// Plain-text summary for copying.
pub fn summary_text(r: &Report, findings: &[Finding]) -> String {
    let mut s = format!(
        "Warden investigation, {} ({}{})\n\n",
        crate::history::format_local_unix(r.started),
        secs(r.duration_s()),
        if r.stopped_early { ", stopped early" } else { "" }
    );
    for f in findings {
        s += &format!("[{}] {}\n  {}\n", f.severity.label(), f.title, f.found);
        for e in &f.evidence {
            s += &format!("  - {e}\n");
        }
    }
    s
}

// ---------------------------------------------------------------------------
// Recording (PDH)
// ---------------------------------------------------------------------------

pub const LENGTHS_MIN: [u32; 5] = [1, 5, 10, 30, 60];

struct Pdh {
    query: isize,
    counters: Vec<(&'static str, isize)>,
}

const COUNTERS: [&str; 12] = [
    r"\Processor Information(_Total)\% Processor Utility",
    r"\Processor Information(_Total)\% of Maximum Frequency",
    r"\Processor Information(_Total)\% Performance Limit",
    r"\Processor Information(_Total)\Processor Frequency",
    r"\Processor(_Total)\% DPC Time",
    r"\Processor(_Total)\% Interrupt Time",
    r"\Memory\Available MBytes",
    r"\Memory\% Committed Bytes In Use",
    r"\Memory\Pages Input/sec",
    r"\PhysicalDisk(_Total)\Avg. Disk sec/Transfer",
    r"\PhysicalDisk(_Total)\Current Disk Queue Length",
    r"\GPU Adapter Memory(*)\Dedicated Usage",
];

impl Pdh {
    fn open() -> Option<Pdh> {
        use windows_sys::Win32::System::Performance::{PdhAddEnglishCounterW, PdhCollectQueryData, PdhOpenQueryW};
        let mut query = 0isize;
        // SAFETY: out pointer to a query handle.
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let mut counters = Vec::new();
        for c in COUNTERS {
            let w: Vec<u16> = c.encode_utf16().chain([0]).collect();
            let mut h = 0isize;
            // SAFETY: valid query and counter path.
            if unsafe { PdhAddEnglishCounterW(query, w.as_ptr(), 0, &mut h) } == 0 {
                counters.push((c, h));
            }
        }
        // SAFETY: valid query; the first collection primes rate counters.
        unsafe { PdhCollectQueryData(query) };
        Some(Pdh { query, counters })
    }

    fn value(h: isize) -> Option<f32> {
        use windows_sys::Win32::System::Performance::{
            PdhGetFormattedCounterValue, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
        };
        let mut v: PDH_FMT_COUNTERVALUE = unsafe { std::mem::zeroed() };
        // SAFETY: valid counter handle and out struct.
        let st = unsafe { PdhGetFormattedCounterValue(h, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v) };
        // SAFETY: PDH_FMT_DOUBLE fills the double arm.
        (st == 0 && v.CStatus == 0).then_some(unsafe { v.Anonymous.doubleValue } as f32).filter(|x| x.is_finite())
    }

    /// Highest value across the instances of a wildcard counter.
    fn max_of_array(h: isize) -> Option<f32> {
        use windows_sys::Win32::System::Performance::{
            PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
        };
        let (mut size, mut count) = (0u32, 0u32);
        // SAFETY: size query with a null buffer.
        let st =
            unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) };
        if st as u32 != PDH_MORE_DATA || size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
        // SAFETY: buffer of `size` bytes as PDH asked.
        if unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, items) } != 0 {
            return None;
        }
        // SAFETY: PDH wrote `count` items at the start of the buffer; read unaligned to be safe.
        (0..count as usize)
            .map(|i| unsafe { std::ptr::read_unaligned(items.add(i)) })
            .filter(|it| it.FmtValue.CStatus == 0)
            .map(|it| unsafe { it.FmtValue.Anonymous.doubleValue } as f32)
            .fold(None, |m: Option<f32>, x| Some(m.map_or(x, |m| m.max(x))))
    }

    fn sample(&self, t: u32) -> Sample {
        use windows_sys::Win32::System::Performance::PdhCollectQueryData;
        // SAFETY: valid query handle.
        unsafe { PdhCollectQueryData(self.query) };
        let get = |name: &str| self.counters.iter().find(|(c, _)| c.ends_with(name)).map(|(_, h)| *h);
        let v = |name: &str| get(name).and_then(Self::value);
        let cap = match (v(r"\% of Maximum Frequency"), v(r"\% Performance Limit")) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        Sample {
            t,
            cpu: v(r"\% Processor Utility").map(|c| c.min(100.0)),
            cpu_cap: cap,
            freq_mhz: v(r"\Processor Frequency"),
            dpc: v(r"\% DPC Time"),
            interrupt: v(r"\% Interrupt Time"),
            avail_mb: v(r"\Available MBytes"),
            commit_pct: v(r"\% Committed Bytes In Use"),
            pages_in: v(r"\Pages Input/sec"),
            disk_ms: v(r"\Avg. Disk sec/Transfer").map(|s| s * 1000.0),
            disk_queue: v(r"\Current Disk Queue Length"),
            gpu_mb: get(r"\Dedicated Usage").and_then(Self::max_of_array).map(|b| b / (1024.0 * 1024.0)),
        }
    }
}

impl Drop for Pdh {
    fn drop(&mut self) {
        // SAFETY: the query came from PdhOpenQueryW.
        unsafe { windows_sys::Win32::System::Performance::PdhCloseQuery(self.query) };
    }
}

/// A running or finished recording. Cheap to clone.
#[derive(Clone, Default)]
pub struct Recorder {
    inner: Arc<Shared>,
}

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    running: AtomicBool,
    report: Mutex<Option<Report>>,
}

impl Recorder {
    /// Start recording for `minutes`. `on_sample` runs after each sample (repaint).
    pub fn start(minutes: u32, context: Context, on_sample: impl Fn() + Send + 'static) -> Recorder {
        let r = Recorder::default();
        let inner = Arc::clone(&r.inner);
        inner.running.store(true, Ordering::SeqCst);
        let planned = minutes.clamp(1, 60) * 60;
        *inner.report.lock().unwrap_or_else(|p| p.into_inner()) = Some(Report {
            started: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            planned_s: planned,
            context,
            ..Default::default()
        });
        let spawned = std::thread::Builder::new().name("warden-investigate".into()).spawn(move || {
            // Ends the run however the thread ends, a panic included (audit I2).
            struct Ended<'a>(&'a AtomicBool);
            impl Drop for Ended<'_> {
                fn drop(&mut self) {
                    self.0.store(false, Ordering::SeqCst);
                }
            }
            let _ended = Ended(&inner.running);
            let pdh = Pdh::open();
            let t0 = Instant::now();
            let mut t = 0u32;
            while t < planned && !inner.stop.load(Ordering::SeqCst) {
                // Sleep to the next whole second in short steps, so Stop is prompt.
                let next = Duration::from_secs(t as u64 + 1);
                while t0.elapsed() < next && !inner.stop.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                if inner.stop.load(Ordering::SeqCst) {
                    break;
                }
                let s = pdh.as_ref().map(|p| p.sample(t)).unwrap_or(Sample { t, ..Default::default() });
                if let Some(rep) = inner.report.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                    rep.samples.push(s);
                }
                t += 1;
                on_sample();
            }
            if let Some(rep) = inner.report.lock().unwrap_or_else(|p| p.into_inner()).as_mut() {
                rep.stopped_early = t < planned;
            }
            inner.running.store(false, Ordering::SeqCst);
            on_sample();
        });
        if spawned.is_err() {
            r.inner.running.store(false, Ordering::SeqCst);
        }
        r
    }

    pub fn stop(&self) {
        self.inner.stop.store(true, Ordering::SeqCst);
    }

    pub fn running(&self) -> bool {
        self.inner.running.load(Ordering::SeqCst)
    }

    /// A copy of the report so far.
    pub fn report(&self) -> Option<Report> {
        self.inner.report.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

// ---------------------------------------------------------------------------
// Saved reports (last few, local)
// ---------------------------------------------------------------------------

const KEEP: usize = 5;

fn path() -> Option<std::path::PathBuf> {
    Some(crate::util::data_dir().join("investigations.json"))
}

pub fn load() -> Vec<Report> {
    path().and_then(|p| std::fs::read(p).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Save a finished report, keeping the newest few.
pub fn save(r: &Report) -> Result<(), String> {
    let p = path().ok_or("no data folder")?;
    let mut all = load();
    all.retain(|x| x.started != r.started);
    all.insert(0, r.clone());
    all.truncate(KEEP);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec(&all).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(&p, &bytes).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quiet(n: u32) -> Vec<Sample> {
        (0..n)
            .map(|t| Sample {
                t,
                cpu: Some(10.0),
                cpu_cap: Some(100.0),
                freq_mhz: Some(4700.0),
                dpc: Some(0.5),
                interrupt: Some(1.0),
                avail_mb: Some(12000.0),
                commit_pct: Some(60.0),
                pages_in: Some(5.0),
                disk_ms: Some(1.0),
                disk_queue: Some(0.0),
                gpu_mb: Some(3000.0),
            })
            .collect()
    }

    fn report(samples: Vec<Sample>) -> Report {
        Report {
            started: 1_797_000_000,
            planned_s: 600,
            context: Context { ram_mb: Some(32768.0), vram_mb: Some(16304.0), plan_max_state: Some(100) },
            samples,
            ..Default::default()
        }
    }

    fn find<'a>(v: &'a [Finding], key: &str) -> &'a Finding {
        v.iter().find(|f| f.key == key).unwrap_or_else(|| panic!("{key} missing"))
    }

    #[test]
    fn quiet_session_is_healthy_but_says_it_couldnt_test_load() {
        let f = analyse(&report(quiet(300)));
        assert_eq!(find(&f, "inv:cpu_limit").severity, Severity::Informational, "too little load to judge");
        for k in ["inv:driver_time", "inv:memory", "inv:disk", "inv:vram"] {
            assert_eq!(find(&f, k).severity, Severity::Healthy, "{k}");
        }
    }

    #[test]
    fn forced_cpu_limit_is_found_and_tied_to_the_power_plan() {
        // A power plan capping the processor at 50%: busy, and held at half capacity.
        let mut s = quiet(300);
        for x in &mut s[50..250] {
            x.cpu = Some(95.0);
            x.cpu_cap = Some(50.0);
        }
        let mut r = report(s);
        r.context.plan_max_state = Some(50);
        let f = analyse(&r);
        let c = find(&f, "inv:cpu_limit");
        assert_eq!(c.severity, Severity::NeedsAttention);
        assert!(c.found.contains("down to 50%"), "{}", c.found);
        assert!(c.evidence.iter().any(|e| e.contains("maximum processor state to 50%")));
        // Same limit with the plan at 100%: the cause is described as unknown power or temperature.
        r.context.plan_max_state = Some(100);
        let c = analyse(&r).into_iter().find(|f| f.key == "inv:cpu_limit").unwrap();
        assert!(c.why.contains("can't say which"));
    }

    #[test]
    fn brief_dips_dont_count() {
        let mut s = quiet(300);
        for x in &mut s[0..200] {
            x.cpu = Some(80.0);
        }
        for x in &mut s[10..15] {
            x.cpu_cap = Some(70.0);
        }
        assert_eq!(find(&analyse(&report(s)), "inv:cpu_limit").severity, Severity::Healthy);
    }

    #[test]
    fn driver_memory_disk_and_vram_problems() {
        let mut s = quiet(300);
        for x in &mut s[100..130] {
            x.dpc = Some(4.0);
            x.interrupt = Some(3.0);
            x.avail_mb = Some(800.0);
            x.pages_in = Some(4000.0);
            x.disk_ms = Some(120.0);
            x.gpu_mb = Some(16000.0);
        }
        let f = analyse(&report(s));
        assert_eq!(find(&f, "inv:driver_time").severity, Severity::NeedsAttention);
        let m = find(&f, "inv:memory");
        assert_eq!(m.severity, Severity::NeedsAttention);
        assert!(m.evidence.iter().any(|e| e.contains("read heavily from disk")));
        assert_eq!(find(&f, "inv:disk").severity, Severity::NeedsAttention);
        assert_eq!(find(&f, "inv:vram").severity, Severity::PotentialImprovement);
        assert_eq!(f[0].severity, Severity::NeedsAttention, "most severe first");
    }

    #[test]
    fn missing_counters_are_unable_to_verify_and_short_sessions_say_so() {
        let s: Vec<Sample> = (0..60).map(|t| Sample { t, ..Default::default() }).collect();
        let f = analyse(&report(s));
        assert_eq!(find(&f, "inv:driver_time").severity, Severity::UnableToVerify);
        assert_eq!(find(&f, "inv:memory").severity, Severity::UnableToVerify);
        assert!(f.iter().all(|x| x.key != "inv:vram"), "no GPU reading, no claim");
        assert_eq!(analyse(&report(quiet(10)))[0].severity, Severity::UnableToVerify);
    }

    #[test]
    fn reports_save_and_keep_the_newest() {
        let _d = crate::util::scratch_data_dir("investigate");
        for i in 0..7 {
            let mut r = report(quiet(40));
            r.started = 1000 + i;
            save(&r).unwrap();
        }
        let all = load();
        assert_eq!(all.len(), KEEP);
        assert_eq!(all[0].started, 1006);
        assert!(summary_text(&all[0], &analyse(&all[0])).contains("Warden investigation"));
    }

    #[test]
    #[ignore = "records for 60 s; run by hand"]
    fn recording_overhead() {
        use windows_sys::Win32::Foundation::FILETIME;
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
        let cpu = || {
            let z = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
            let (mut a, mut b, mut k, mut u) = (z, z, z, z);
            // SAFETY: pseudo-handle of this process and four out structs.
            unsafe { GetProcessTimes(GetCurrentProcess(), &mut a, &mut b, &mut k, &mut u) };
            let f = |t: FILETIME| ((t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64) as f64 / 1e7;
            f(k) + f(u)
        };
        let r = Recorder::start(1, Context::default(), || {});
        std::thread::sleep(Duration::from_secs(5)); // past PDH start-up
        let c0 = cpu();
        std::thread::sleep(Duration::from_secs(50));
        let used = cpu() - c0;
        r.stop();
        println!("recording cost: {:.3}% of one core", used / 50.0 * 100.0);
        assert!(used / 50.0 < 0.005);
    }

    #[test]
    fn records_real_samples() {
        let r = Recorder::start(1, Context::default(), || {});
        std::thread::sleep(Duration::from_millis(3300));
        r.stop();
        while r.running() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let rep = r.report().unwrap();
        println!("{:#?}", rep.samples.last());
        assert!(rep.samples.len() >= 2 && rep.stopped_early);
        let s = rep.samples.last().unwrap();
        assert!(s.cpu.is_some() && s.avail_mb.is_some() && s.dpc.is_some());
    }
}
