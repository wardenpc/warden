//! Investigation sessions (v0.6, phase 3): a user-started, time-limited
//! recording of system-wide counters at 1 Hz, and the analysis of it.
//!
//! Everything sampled is system-wide, through PDH counters that need no admin:
//! processor utility, frequency and performance limit, DPC and interrupt time
//! (in total and on the busiest logical processor), available and committed memory, hard faults, disk latency and queue, and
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
    /// The logical processor that spent the most time in drivers (DPC + interrupt) this second,
    /// numbered from 0 like Task Manager's per-CPU graphs. None in reports saved before 0.9.0.
    #[serde(default)]
    pub busiest_core: Option<u16>,
    /// That processor's DPC + interrupt time, percent of that one processor.
    #[serde(default)]
    pub busiest_core_pct: Option<f32>,
}

/// What the analysis needs to know about the PC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Context {
    pub ram_mb: Option<f32>,
    /// Video memory of the only discrete graphics card, MB. None with several or unknown.
    pub vram_mb: Option<f32>,
    /// The active power plan's maximum processor state, percent (of the
    /// performance cores on a hybrid processor), while plugged in.
    pub plan_max_state: Option<u32>,
    /// The PC ran on battery when the recording started.
    #[serde(default)]
    pub on_battery: bool,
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
    Finding::new(format!("inv:{key}"), Origin::Investigation, area, title.into(), severity)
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
    if !s.iter().any(|x| x.cpu.is_some() && x.cpu_cap.is_some()) {
        let mut f = base("cpu_limit", Area::Processor, "Processor speed under load", Severity::UnableToVerify);
        f.found = "The processor speed counters weren't available.".into();
        f.why = "Without them Warden can't tell whether anything holds the processor back.".into();
        return f;
    }
    if busy < 30 {
        let mut f = base("cpu_limit", Area::Processor, "Processor speed under load", Severity::Informational);
        f.found = if busy == 0 {
            "Total processor use stayed under 50% during the investigation, so it can't tell whether anything \
             holds the processor back under load."
                .into()
        } else {
            format!(
                "Total processor use was 50% or more for only {} during the investigation, too little to tell \
                 whether anything holds the processor back under load.",
                secs(busy)
            )
        };
        f.why = "Limits from power plans, power or temperature show when the processor works hard. Many games use \
                 only some of its cores, so total use can stay under 50% in a game too."
            .into();
        f.todo = Some(
            "To check this, run the investigation during something that uses most of the processor, such as \
             exporting a video."
                .into(),
        );
        return f;
    }
    let lowest = s.iter().filter(|x| x.cpu.is_some_and(|c| c >= BUSY)).filter_map(|x| x.cpu_cap).fold(100.0, f32::min);
    if held > 0 && (held * 10 < busy || held < 10) {
        let mut f = base("cpu_limit", Area::Processor, "Processor speed under load", Severity::Informational);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!(
            "While busy, the processor ran below its full capacity for {} of {} (down to {lowest:.0}%).",
            secs(held),
            secs(busy)
        );
        f.why = "That was too little of the time to say that something holds the processor back.".into();
        return f;
    }
    if held == 0 {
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
    if r.context.on_battery {
        f.why =
            "The PC ran on battery when the recording started. Laptops limit the processor there on purpose.".into();
        f.todo = Some("Plug the charger in and record again.".into());
    } else if let Some(m) = r.context.plan_max_state.filter(|m| *m < 100) {
        f.evidence.push(format!("The active power plan sets the maximum processor state to {m}%."));
        f.why = "The power plan caps the processor, which lowers frame rates in processor-heavy games.".into();
        f.todo = Some(
            "Set the maximum processor state to 100% (Hardware checks in Diagnostics point to the setting).".into(),
        );
    } else {
        let plan = match r.context.plan_max_state {
            Some(_) => "With the power plan at full speed, this usually means",
            None => "Warden couldn't read the power plan's own limit. If that is 100%, this usually means",
        };
        f.why = format!(
            "{plan} a power or temperature limit: the cooler can't keep up, the board limits power, or a laptop is \
             on a quiet power mode. Warden can't read temperatures without a kernel driver, so it can't say which."
        );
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
    let (low, longest) = spans(s, |x| x.avail_mb.is_some_and(|a| a < floor));
    // Separate from RAM: how much Windows has promised to programs, against
    // its limit (RAM and page file together).
    let (commit, commit_longest) = spans(s, |x| x.commit_pct.is_some_and(|c| c >= 90.0));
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
    if let Some(peak) = max(s.iter().filter_map(|x| x.commit_pct)).filter(|p| *p >= 90.0) {
        ev.push(format!("Most memory promised to programs: {peak:.0}% of Windows' limit."));
    }
    if commit >= 10 {
        let mut f = base("memory", Area::Memory, "Close to Windows' memory limit", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!(
            "Windows had promised programs 90% or more of the memory it can give out for {} (longest {}).",
            secs(commit),
            secs(commit_longest)
        );
        f.evidence = ev;
        f.why = "That limit is the RAM and the page file together, so it can be reached with RAM still free. Past \
                 it, programs get out-of-memory errors or crash. A page file that is off or has a small fixed size \
                 lowers the limit."
            .into();
        f.todo = Some(
            "Look at the page file in Diagnostics. If Windows manages its size, close large programs before gaming \
             and keep some space free on the Windows drive."
                .into(),
        );
        f.validation = Some(RERUN.into());
        return f;
    }
    if low > 0 || commit > 0 {
        let mut f = base("memory", Area::Memory, "Memory during the investigation", Severity::Informational);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = if low > 0 {
            format!("Available memory was low for {}.", secs(low))
        } else {
            format!("Windows had promised programs 90% or more of the memory it can give out for {}.", secs(commit))
        };
        f.evidence = ev;
        f.why = "That was brief. If you noticed stutter, close large programs and run another investigation.".into();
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
    if slow > 0 {
        let mut f = base("disk", Area::Storage, "Storage response time", Severity::Informational);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("Storage took 50 ms or more per request for {}.", secs(slow));
        f.evidence = ev;
        f.why = "That was brief. It can cause a hitch if a game is loading at that moment.".into();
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
    if full > 0 {
        let mut f = base("vram", Area::Gaming, "Video memory", Severity::Informational);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!("Video memory was 95% full or more for {}.", secs(full));
        f.evidence = ev;
        f.why = "That was brief. Stutter from full video memory is more likely when it stays full.".into();
        return Some(f);
    }
    let mut f = base("vram", Area::Gaming, "Video memory", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = "Video memory never filled up.".into();
    f.evidence = ev;
    f.why = "There was room to spare for textures.".into();
    Some(f)
}

/// One logical processor counts as tied up by drivers when its DPC + interrupt time is at or
/// above this share of that processor. Windows handles most device interrupts on one or a few
/// processors (often CPU 0), so the whole-system total can look low while one processor is busy:
/// one processor at 20% on a 16-thread CPU is only about 1% of the total. A healthy desktop
/// sits at a few percent on its busiest processor, so 10% is well clear of normal noise. (Per
/// processor and per second, Windows reports these in coarse steps of about 1.5%, so a single
/// second of 6-8% shows up even on an idle PC; the seconds rule below absorbs that.)
const CORE_DRIVER_PCT: f32 = 10.0;
/// ...and only when it held on the same processor for at least this many seconds in total and
/// for at least a tenth of the recording, so a burst during a download, a device being plugged
/// in or a game loading doesn't count.
const CORE_DRIVER_SECS: u32 = 30;

/// Busiest logical processor for driver time, from the per-instance DPC and interrupt values of
/// `\Processor Information(*)`. Instances are named "group,number"; the totals ("_Total",
/// "0,_Total") are skipped. Processors are numbered across groups in order, as Task Manager does.
/// Returns the processor's index and its DPC + interrupt percent. Pure, so it's tested.
fn busiest_core(dpc: &[(String, f32)], interrupt: &[(String, f32)]) -> Option<(u16, f32)> {
    let parse = |name: &str| -> Option<(u16, u16)> {
        let (g, n) = name.split_once(',')?;
        Some((g.trim().parse().ok()?, n.trim().parse().ok()?))
    };
    let mut cores: Vec<((u16, u16), f32)> = dpc
        .iter()
        .filter_map(|(name, d)| {
            let id = parse(name)?;
            // Both counters are needed for an instance; half a reading would understate it.
            let i = interrupt.iter().find(|(n, _)| n == name)?.1;
            Some((id, d + i))
        })
        .collect();
    cores.sort_by_key(|(id, _)| *id);
    cores
        .iter()
        .enumerate()
        .filter(|(_, (_, v))| v.is_finite())
        .max_by(|a, b| a.1 .1.total_cmp(&b.1 .1))
        .map(|(i, (_, v))| (i as u16, v.clamp(0.0, 100.0)))
}

/// One logical processor kept busy by drivers. None when the recording has no per-processor
/// readings (reports saved by older versions); the total is judged in `driver_time` either way.
fn core_driver_time(r: &Report) -> Option<Finding> {
    let s = &r.samples;
    let measured = s.iter().filter(|x| x.busiest_core_pct.is_some()).count() as u32;
    if measured == 0 {
        return None;
    }
    // Seconds at or over the line, per processor. Only the busiest processor of each second is
    // recorded, so a second where two processors were both high counts once; that can only
    // undercount, which keeps the finding conservative.
    let mut per_core: Vec<(u16, u32)> = Vec::new();
    for x in s {
        if let (Some(c), Some(p)) = (x.busiest_core, x.busiest_core_pct) {
            if p >= CORE_DRIVER_PCT {
                match per_core.iter_mut().find(|(k, _)| *k == c) {
                    Some((_, n)) => *n += 1,
                    None => per_core.push((c, 1)),
                }
            }
        }
    }
    let worst = per_core.iter().max_by_key(|(_, n)| *n).copied();
    if let Some((core, high)) = worst.filter(|(_, n)| *n >= CORE_DRIVER_SECS && n * 10 >= measured) {
        let (_, longest) =
            spans(s, |x| x.busiest_core == Some(core) && x.busiest_core_pct.is_some_and(|p| p >= CORE_DRIVER_PCT));
        let core_peak = max(s.iter().filter(|x| x.busiest_core == Some(core)).filter_map(|x| x.busiest_core_pct))
            .unwrap_or(CORE_DRIVER_PCT);
        let mut f =
            base("core_driver_time", Area::Drivers, "One processor busy with drivers", Severity::PotentialImprovement);
        f.confidence = Some((Confidence::Likely, MEASURED));
        f.found = format!(
            "CPU {core} spent {CORE_DRIVER_PCT:.0}% or more of its time in drivers (DPC and interrupt time) for {} \
             of {} (longest {}).",
            secs(high),
            secs(measured),
            secs(longest)
        );
        f.evidence = vec![
            format!("Peak on CPU {core}: {core_peak:.0}% of that processor."),
            "CPU numbers count from 0, as in Task Manager's per-processor graphs.".into(),
        ];
        f.why = "Windows handles device interrupts on one or a few processors. When drivers keep one of them busy, \
                 a game thread that lands there waits, which can show as stutter or audio crackle even while total \
                 processor use looks low. Common sources are network and Wi-Fi, audio and USB drivers. Warden \
                 measures the time per processor, not which driver used it."
            .into();
        f.todo = Some(
            "Update network, Wi-Fi, audio and chipset drivers from the maker's site. On Wi-Fi, compare with a wired \
             connection, and try unplugging USB devices you don't need. LatencyMon names the driver if you want to \
             dig in. Changing interrupt modes or processor affinity isn't recommended: those tweaks rarely help \
             and can stop a device working."
                .into(),
        );
        f.validation = Some(RERUN.into());
        return Some(f);
    }
    let mut f = base("core_driver_time", Area::Drivers, "Driver time per processor", Severity::Healthy);
    f.confidence = Some((Confidence::Likely, MEASURED));
    f.found = "No single processor was kept busy by drivers.".into();
    let peak = s.iter().filter_map(|x| x.busiest_core.zip(x.busiest_core_pct)).max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((c, p)) = peak {
        f.evidence = vec![format!("Highest second: CPU {c} at {p:.1}% of that processor.")];
    }
    f.why = format!(
        "Drivers never held one processor at {CORE_DRIVER_PCT:.0}% or more for long: the driver time per processor \
         stayed below the limit."
    );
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
    out.extend(core_driver_time(r));
    out.extend(video_memory(r));
    out.sort_by_key(|f| f.severity);
    out
}

/// Plain-text summary for copying.
pub fn summary_text(r: &Report, findings: &[Finding]) -> String {
    let mut s = format!(
        "Warden investigation, {} ({}{})\n\n",
        crate::civil::local_stamp(r.started),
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

/// Per-processor driver time. Looked up by exact path, since the shorter "% DPC Time" names
/// would also match the `_Total` counters.
const CORE_DPC: &str = r"\Processor Information(*)\% DPC Time";
const CORE_INTERRUPT: &str = r"\Processor Information(*)\% Interrupt Time";

const COUNTERS: [&str; 14] = [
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
    CORE_DPC,
    CORE_INTERRUPT,
];

/// Every instance of a wildcard counter with its name. Instances PDH marks invalid are left out.
pub(crate) fn pdh_array(h: isize) -> Vec<(String, f32)> {
    use windows_sys::Win32::System::Performance::{
        PdhGetFormattedCounterArrayW, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_MORE_DATA,
    };
    let (mut size, mut count) = (0u32, 0u32);
    // SAFETY: size query with a null buffer.
    let st = unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, std::ptr::null_mut()) };
    if st as u32 != PDH_MORE_DATA || size == 0 {
        return Vec::new();
    }
    let mut buf = vec![0u8; size as usize];
    let items = buf.as_mut_ptr() as *mut PDH_FMT_COUNTERVALUE_ITEM_W;
    // SAFETY: buffer of `size` bytes as PDH asked.
    if unsafe { PdhGetFormattedCounterArrayW(h, PDH_FMT_DOUBLE, &mut size, &mut count, items) } != 0 {
        return Vec::new();
    }
    let name = |p: *const u16| -> String {
        if p.is_null() {
            return String::new();
        }
        // SAFETY: PDH points szName at a NUL-terminated string inside `buf`, which is alive here.
        let units: Vec<u16> =
            (0..).map(|i| unsafe { std::ptr::read_unaligned(p.add(i)) }).take_while(|&u| u != 0).collect();
        String::from_utf16_lossy(&units)
    };
    // SAFETY: PDH wrote `count` items at the start of the buffer; read unaligned to be safe.
    (0..count as usize)
        .map(|i| unsafe { std::ptr::read_unaligned(items.add(i)) })
        // Valid, or valid and new since the last collection.
        .filter(|it| it.FmtValue.CStatus <= 1)
        .map(|it| (name(it.szName), unsafe { it.FmtValue.Anonymous.doubleValue } as f32))
        .filter(|(_, v)| v.is_finite())
        .collect()
}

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
            let w = crate::util::wide(c);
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
        max(pdh_array(h).into_iter().map(|(_, v)| v))
    }

    fn sample(&self, t: u32) -> Sample {
        use windows_sys::Win32::System::Performance::PdhCollectQueryData;
        // SAFETY: valid query handle.
        unsafe { PdhCollectQueryData(self.query) };
        let get = |name: &str| self.counters.iter().find(|(c, _)| c.ends_with(name)).map(|(_, h)| *h);
        let v = |name: &str| get(name).and_then(Self::value);
        let exact = |path: &str| -> Vec<(String, f32)> {
            self.counters.iter().find(|(c, _)| *c == path).map(|(_, h)| pdh_array(*h)).unwrap_or_default()
        };
        let core = busiest_core(&exact(CORE_DPC), &exact(CORE_INTERRUPT));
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
            busiest_core: core.map(|(c, _)| c),
            busiest_core_pct: core.map(|(_, p)| p),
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
        *inner.report.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Report { started: crate::util::now(), planned_s: planned, context, ..Default::default() });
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
                // Far behind: the PC slept. The missed seconds weren't
                // measured, so the recording ends here ("stopped early").
                if inner.stop.load(Ordering::SeqCst) || t0.elapsed() > next + Duration::from_secs(5) {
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

fn path() -> std::path::PathBuf {
    crate::util::data_dir().join("investigations.json")
}

pub fn load() -> Vec<Report> {
    load_from(&path()).unwrap_or_default()
}

/// The saved reports in `p`. Missing: none. Err: the file exists but can't
/// be read or parsed (it is never saved over without a copy kept).
fn load_from(p: &std::path::Path) -> Result<Vec<Report>, String> {
    let bytes = match crate::safe_fs::read_data_file(p) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e.to_string()),
    };
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
    serde_json::from_slice(bytes).map_err(|e| e.to_string())
}

/// Save a finished report, keeping the newest few. Saved reports that can't
/// be read are copied aside first (`investigations.corrupt-*.json`); one
/// that exists but can't be opened (locked) is never replaced.
pub fn save(r: &Report) -> Result<(), String> {
    let p = path();
    let mut all = match load_from(&p) {
        Ok(all) => all,
        Err(_) if p.is_file() => match crate::safe_fs::read_data_file(&p) {
            Ok(bytes) if crate::backup::preserve_damaged_once(&p, &bytes) => Vec::new(),
            Ok(_) => {
                return Err(
                    "The saved investigations are damaged and a copy couldn't be kept, so they weren't replaced".into(),
                )
            }
            Err(e) => return Err(format!("The saved investigations couldn't be read ({e}), so they weren't replaced")),
        },
        Err(e) => return Err(format!("The saved investigations couldn't be read ({e}), so they weren't replaced")),
    };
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
                busiest_core: Some(0),
                busiest_core_pct: Some(2.0),
            })
            .collect()
    }

    fn report(samples: Vec<Sample>) -> Report {
        Report {
            started: 1_797_000_000,
            planned_s: 600,
            context: Context {
                ram_mb: Some(32768.0),
                vram_mb: Some(16304.0),
                plan_max_state: Some(100),
                on_battery: false,
            },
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
        let c = find(&f, "inv:cpu_limit");
        assert_eq!(c.severity, Severity::Informational, "too little load to judge");
        // Only the total is measured: a game on a few cores can stay under 50%.
        assert!(c.found.starts_with("Total processor use stayed under 50%"), "{}", c.found);
        assert!(c.why.contains("some of its cores") && !c.todo.as_ref().unwrap().contains("gaming"));
        for k in ["inv:driver_time", "inv:core_driver_time", "inv:memory", "inv:disk", "inv:vram"] {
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
        assert!(c.why.contains("can't say which") && c.why.starts_with("With the power plan at full speed"));
        // Never claims a plan it couldn't read, or judges the plugged-in value on battery.
        r.context.plan_max_state = None;
        let c = analyse(&r).into_iter().find(|f| f.key == "inv:cpu_limit").unwrap();
        assert!(c.why.starts_with("Warden couldn't read"));
        r.context = Context { plan_max_state: Some(50), on_battery: true, ..r.context };
        let c = analyse(&r).into_iter().find(|f| f.key == "inv:cpu_limit").unwrap();
        assert!(c.why.contains("on battery") && !c.evidence.iter().any(|e| e.contains("50%.")), "{c:?}");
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
        let f = analyse(&report(s.clone()));
        let c = find(&f, "inv:cpu_limit");
        assert_eq!(c.severity, Severity::Informational, "not a problem, and not \"full capacity\" either");
        assert!(c.found.contains("for 5 s of 3 min (down to 70%)"), "{}", c.found);
        for x in &mut s {
            x.cpu_cap = Some(100.0);
        }
        assert_eq!(find(&analyse(&report(s)), "inv:cpu_limit").severity, Severity::Healthy);
    }

    #[test]
    fn brief_shortages_are_not_called_always_fine() {
        let mut s = quiet(300);
        for x in &mut s[100..104] {
            x.avail_mb = Some(300.0);
            x.disk_ms = Some(400.0);
            x.gpu_mb = Some(16300.0);
        }
        let f = analyse(&report(s));
        for (k, text) in [
            ("inv:memory", "Available memory was low for 4 s."),
            ("inv:disk", "Storage took 50 ms or more per request for 4 s."),
            ("inv:vram", "Video memory was 95% full or more for 4 s."),
        ] {
            let x = find(&f, k);
            assert_eq!((x.severity, x.found.as_str()), (Severity::Informational, text));
        }
        let mut s = quiet(300);
        for x in &mut s[100..104] {
            x.commit_pct = Some(95.0);
        }
        let f = analyse(&report(s));
        let m = find(&f, "inv:memory");
        assert_eq!(m.severity, Severity::Informational);
        assert!(m.found.contains("promised programs 90% or more") && m.found.ends_with("for 4 s."), "{}", m.found);
    }

    #[test]
    fn a_full_commit_limit_is_not_called_low_memory() {
        // 11.7 GB of RAM available the whole time.
        let mut s = quiet(300);
        for x in &mut s[100..160] {
            x.commit_pct = Some(93.0);
        }
        let f = analyse(&report(s));
        let m = find(&f, "inv:memory");
        assert_eq!(m.severity, Severity::NeedsAttention);
        assert!(m.found.contains("promised programs 90% or more") && !m.found.contains("ran low"), "{}", m.found);
        assert!(m.why.contains("page file") && !m.todo.as_ref().unwrap().contains("more memory would help"));
        assert!(m.evidence.iter().any(|e| e.contains("93% of Windows' limit")), "{:?}", m.evidence);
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
        assert_eq!(find(&f, "inv:cpu_limit").severity, Severity::UnableToVerify, "not \"stayed under 50%\"");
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
        // Wait for samples, not a fixed time: opening the counters can take
        // several seconds on a slow or busy PC (CI runners included).
        let deadline = Instant::now() + Duration::from_secs(50);
        while Instant::now() < deadline && r.report().is_some_and(|rep| rep.samples.len() < 2) {
            std::thread::sleep(Duration::from_millis(100));
        }
        r.stop();
        while r.running() {
            std::thread::sleep(Duration::from_millis(20));
        }
        let rep = r.report().unwrap();
        println!("{:#?}", rep.samples.last());
        assert!(rep.samples.len() >= 2 && rep.stopped_early);
        let s = rep.samples.last().unwrap();
        assert!(s.cpu.is_some() && s.avail_mb.is_some() && s.dpc.is_some());
        assert!(s.busiest_core.is_some() && s.busiest_core_pct.is_some(), "per-processor driver time");
    }

    fn named(v: &[(&str, f32)]) -> Vec<(String, f32)> {
        v.iter().map(|(n, x)| (n.to_string(), *x)).collect()
    }

    #[test]
    fn busiest_core_sums_dpc_and_interrupt_and_skips_totals() {
        let dpc = named(&[("_Total", 3.0), ("0,_Total", 3.0), ("0,0", 4.0), ("0,1", 1.0), ("0,2", 6.0)]);
        let int = named(&[("_Total", 2.0), ("0,_Total", 2.0), ("0,0", 9.0), ("0,1", 0.5), ("0,2", 1.0)]);
        assert_eq!(busiest_core(&dpc, &int), Some((0, 13.0)));
        // Numbered across processor groups in order, like Task Manager: group 1's first is CPU 2 here.
        let dpc = named(&[("1,0", 20.0), ("0,1", 1.0), ("0,0", 1.0), ("1,1", 0.0)]);
        let int = named(&[("1,0", 5.0), ("0,1", 0.0), ("0,0", 0.0), ("1,1", 0.0)]);
        assert_eq!(busiest_core(&dpc, &int), Some((2, 25.0)));
        // An instance with only one of the two readings is left out; nothing at all is None.
        assert_eq!(busiest_core(&named(&[("0,0", 50.0)]), &[]), None);
        assert_eq!(busiest_core(&[], &[]), None);
    }

    fn with_core(mut s: Vec<Sample>, range: std::ops::Range<usize>, core: u16, pct: f32) -> Vec<Sample> {
        for x in &mut s[range] {
            x.busiest_core = Some(core);
            x.busiest_core_pct = Some(pct);
        }
        s
    }

    #[test]
    fn one_processor_held_by_drivers_is_named() {
        // CPU 4 at 18% for 60 of 300 s: well over both lines.
        let f = analyse(&report(with_core(quiet(300), 100..160, 4, 18.0)));
        let c = find(&f, "inv:core_driver_time");
        assert_eq!(c.severity, Severity::PotentialImprovement);
        assert!(c.found.contains("CPU 4") && c.found.contains("for 60 s of 5 min"), "{}", c.found);
        assert!(c.evidence[0].contains("18%"));
        // Advice only, and the interrupt-mode and affinity myths are steered away from, not suggested.
        let todo = c.todo.as_deref().unwrap();
        assert!(todo.contains("isn't recommended"));
        assert!(!todo.to_lowercase().contains("msi"));
    }

    #[test]
    fn short_or_rare_driver_bursts_dont_count() {
        // 29 s: just under the seconds line.
        let f = analyse(&report(with_core(quiet(300), 0..29, 0, 40.0)));
        assert_eq!(find(&f, "inv:core_driver_time").severity, Severity::Healthy);
        // 40 s in a 600 s recording: under a tenth of it.
        let f = analyse(&report(with_core(quiet(600), 0..40, 0, 40.0)));
        assert_eq!(find(&f, "inv:core_driver_time").severity, Severity::Healthy);
        // 25 s on each of two processors: neither held one processor long enough.
        let s = with_core(with_core(quiet(300), 0..25, 1, 12.0), 25..50, 2, 12.0);
        assert_eq!(find(&analyse(&report(s)), "inv:core_driver_time").severity, Severity::Healthy);
        // Just under the percent line for the whole recording: healthy.
        let f = analyse(&report(with_core(quiet(300), 0..300, 0, 9.9)));
        let c = find(&f, "inv:core_driver_time");
        assert_eq!(c.severity, Severity::Healthy);
        assert!(c.evidence[0].contains("CPU 0 at 9.9%"), "{:?}", c.evidence);
    }

    #[test]
    fn older_reports_without_per_processor_readings_make_no_claim() {
        let s: Vec<Sample> =
            quiet(300).into_iter().map(|x| Sample { busiest_core: None, busiest_core_pct: None, ..x }).collect();
        assert!(analyse(&report(s)).iter().all(|f| f.key != "inv:core_driver_time"));
        // A report saved before 0.9.0 still loads.
        let old = r#"{"t":0,"cpu":1.0,"cpu_cap":null,"freq_mhz":null,"dpc":null,"interrupt":null,"avail_mb":null,
            "commit_pct":null,"pages_in":null,"disk_ms":null,"disk_queue":null,"gpu_mb":null}"#;
        let s: Sample = serde_json::from_str(old).unwrap();
        assert_eq!(s.busiest_core, None);
    }
}
