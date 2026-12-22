//! Stability check (0.9.0): hardware error and crash history from the last
//! 14 days, sorted into tiers because the logs are noisy.
//!
//! - Strong: fatal hardware errors (WHEA-Logger 1, 18, 20, 46, 48); a stop
//!   error 0x124; the same other stop code (Kernel-Power 41 or BugCheck 1001)
//!   twice or more; the same processor or memory corrected error (WHEA-Logger
//!   19, 47, 49) repeating.
//! - Weak: corrected errors that don't repeat; PCI Express corrected errors
//!   (WHEA-Logger 17); a stop code other than 0x124 that appears once (a
//!   driver or graphics crash, say 0xD1 or 0x116, is often a one-off).
//!
//! Severity follows the evidence: one hardware error (a fatal WHEA event, a
//! stop error 0x124, or both logged for the same crash) is a lead, not proof,
//! so it needs attention but is never critical. Critical takes repeated
//! hardware errors, or one plus another strong sign.
//! - Ignored: LiveKernelEvent reports (Windows Error Reporting, Application
//!   log). Most PCs log many of them without a single crash, so they are
//!   never read, and dropped here too should one ever arrive.
//!
//! Which ids are fatal and which corrected comes from the WHEA-Logger
//! provider's own event templates (46 and 48 are fatal, 47 and 49 corrected).
//! Restarts without a stop code stay with "Unexpected restarts": a power cut
//! looks the same, so they aren't counted here.
//!
//! Read-only and advice only. When the signs are strong, the finding points to
//! the BIOS guide, because overclocks, undervolts and memory profiles (EXPO,
//! XMP) are the usual tuning behind them. It never says what the cause is.
//! Crash dumps are named by file name only; their contents and folders are
//! never read or shown.

use super::events::{base, is, memory_profile_hint, num, stop_code, LOGGED};
use super::{Confidence, Finding, Fix, Severity};
use crate::probe::events::{Event, CAP, DAYS};
use crate::sysinfo::MemoryModule;
use crate::util::and_list;

/// The window the tiers look at.
pub(super) const WINDOW_DAYS: u64 = 14;
/// How often the same corrected error has to appear in the window to count
/// as repeating (a strong sign). To calibrate on beta PCs.
pub(super) const REPEAT_MIN: usize = 3;
/// A BugCheck 1001 within this many seconds of a Kernel-Power 41 with the
/// same stop code is the same crash (both are logged on the next start).
const SAME_CRASH_SECS: u64 = 30 * 60;

const WHEA: &str = "Microsoft-Windows-WHEA-Logger";
const FATAL_IDS: [u32; 5] = [1, 18, 20, 46, 48];
const CORRECTED_IDS: [u32; 3] = [19, 47, 49];
const PCIE_ID: u32 = 17;
/// WHEA_UNCORRECTABLE_ERROR: the stop code a hardware error crashes with.
const HW_STOP: u32 = 0x124;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Tier {
    None,
    Weak,
    Strong,
}

/// One crash: a stop code from Kernel-Power 41 and/or BugCheck 1001.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Crash {
    pub unix: u64,
    pub date: String,
    pub code: u32,
    /// The dump's file name ("MEMORY.DMP"), never its folder.
    pub dump: Option<String>,
}

/// A corrected error and how often it appeared.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Corrected {
    /// "processor" or "memory".
    pub part: &'static str,
    /// Where it was reported, for the evidence ("core APIC ID 4, MCA bank 5").
    pub place: String,
    pub count: usize,
    pub dates: Vec<String>,
}

/// What the last 14 days hold, sorted by tier.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Signals {
    /// Fatal hardware errors: (date, part, unix time).
    pub fatal: Vec<(String, &'static str, u64)>,
    /// Crashes with a non-zero stop code, newest first.
    pub crashes: Vec<Crash>,
    /// Corrected processor or memory errors, grouped by where they came from.
    pub corrected: Vec<Corrected>,
    /// PCI Express corrected errors.
    pub pcie: usize,
    /// Hardware errors older than the window but still in the 30 days read.
    pub older: usize,
}

impl Signals {
    /// "40 corrected PCI Express errors"; "500 or more" when the read stopped
    /// at its limit.
    fn pcie_text(&self) -> String {
        let more = if self.pcie >= CAP { " or more" } else { "" };
        format!("{}{more} corrected PCI Express {}", self.pcie, if self.pcie == 1 { "error" } else { "errors" })
    }

    pub fn repeating(&self) -> impl Iterator<Item = &Corrected> {
        self.corrected.iter().filter(|c| c.count >= REPEAT_MIN)
    }

    pub fn single(&self) -> usize {
        self.corrected.iter().filter(|c| c.count < REPEAT_MIN).map(|c| c.count).sum()
    }

    fn same_code(&self, code: u32) -> usize {
        self.crashes.iter().filter(|c| c.code == code).count()
    }

    /// Crashes that count as strong signs: a stop error 0x124 (a hardware
    /// error), or the same other stop code twice or more in the window.
    pub fn strong_crashes(&self) -> impl Iterator<Item = &Crash> {
        self.crashes.iter().filter(|c| c.code == HW_STOP || self.same_code(c.code) >= 2)
    }

    /// Stop errors other than 0x124 whose code appears only once: weak signs.
    pub fn one_off_crashes(&self) -> impl Iterator<Item = &Crash> {
        self.crashes.iter().filter(|c| c.code != HW_STOP && self.same_code(c.code) < 2)
    }

    /// Separate hardware errors: fatal WHEA events and stop errors 0x124, with
    /// those logged within half an hour of each other counted once (one crash
    /// can leave a fatal WHEA event, a Kernel-Power 41 and a BugCheck 1001).
    pub fn hardware_incidents(&self) -> usize {
        let mut times: Vec<u64> = self
            .fatal
            .iter()
            .map(|f| f.2)
            .chain(self.crashes.iter().filter(|c| c.code == HW_STOP).map(|c| c.unix))
            .collect();
        times.sort_unstable();
        let mut n = 0;
        let mut last: Option<u64> = None;
        for t in times {
            if last.is_none_or(|l| t - l > SAME_CRASH_SECS) {
                n += 1;
            }
            last = Some(t);
        }
        n
    }

    pub fn tier(&self) -> Tier {
        if !self.fatal.is_empty() || self.strong_crashes().next().is_some() || self.repeating().next().is_some() {
            Tier::Strong
        } else if !self.corrected.is_empty() || self.pcie > 0 || !self.crashes.is_empty() {
            Tier::Weak
        } else {
            Tier::None
        }
    }

    /// Critical only when the evidence repeats: two or more separate hardware
    /// errors, or one plus another strong sign. One hardware error alone
    /// needs attention but isn't proof of anything.
    fn critical(&self) -> bool {
        let hw = self.hardware_incidents();
        let other_strong = self.repeating().next().is_some() || self.strong_crashes().any(|c| c.code != HW_STOP);
        hw >= 2 || (hw == 1 && other_strong)
    }

    /// A strong sign that points at memory: a memory error, or a repeating
    /// stop code that often comes from unstable memory.
    fn memory_related(&self) -> bool {
        self.fatal.iter().any(|f| f.1 == "memory")
            || self.repeating().any(|c| c.part == "memory")
            || self.strong_crashes().any(|c| stop_code(c.code).1)
    }
}

/// LiveKernelEvent reports are noise for this check.
fn ignored(e: &Event) -> bool {
    e.data.iter().any(|(_, v)| v.contains("LiveKernelEvent"))
}

fn unix(e: &Event) -> Option<u64> {
    crate::history::unix_from_iso_utc(&e.time)
}

/// The first hex number in a BugCheck 1001 text ("0x0000001a (0x…, …)").
fn bugcheck_code(e: &Event) -> Option<u32> {
    let s = e.field("param1").or_else(|| e.field("#0"))?;
    let i = s.find("0x").or_else(|| s.find("0X"))?;
    let hex: String = s[i + 2..].chars().take_while(char::is_ascii_hexdigit).collect();
    u32::from_str_radix(&hex, 16).ok()
}

/// The dump's file name from a BugCheck 1001 ("C:\WINDOWS\Minidump\x.dmp" →
/// "x.dmp"). Only names ending in .dmp; the folder is dropped, so a path
/// with a user name in it is never shown.
fn dump_name(e: &Event) -> Option<String> {
    let s = e.field("param2").or_else(|| e.field("#1"))?.trim();
    let name = s.rsplit(['\\', '/']).next()?.trim();
    (name.len() > 4 && name.to_ascii_lowercase().ends_with(".dmp")).then(|| name.to_string())
}

fn field_num(e: &Event, name: &str) -> Option<u64> {
    let s = e.field(name)?.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

/// Which part a corrected error came from, and where: the fields that stay the
/// same when the same error repeats (not addresses or status words, which
/// change every time).
fn corrected_place(e: &Event) -> (&'static str, String) {
    let pick = |names: &[(&str, &str)]| {
        let parts: Vec<String> =
            names.iter().filter_map(|(n, label)| field_num(e, n).map(|v| format!("{label} {v}"))).collect();
        parts.join(", ")
    };
    match e.id {
        19 => ("processor", pick(&[("ApicId", "core APIC ID"), ("MCABank", "MCA bank"), ("ErrorType", "type")])),
        47 => (
            "memory",
            pick(&[
                ("Node", "node"),
                ("Card", "card"),
                ("Module", "module"),
                ("RankNumber", "rank"),
                ("ErrorType", "type"),
            ]),
        ),
        _ => ("memory", pick(&[("Bank", "MCA bank")])),
    }
}

/// Sort the events into tiers. Pure, so every rule is tested on fake events.
pub(super) fn classify(events: &[Event], now: u64) -> Signals {
    let window = WINDOW_DAYS * 24 * 3600;
    let mut s = Signals::default();
    let mut bugchecks: Vec<Crash> = Vec::new();
    for e in events.iter().filter(|e| !ignored(e)) {
        let Some(t) = unix(e) else { continue };
        let recent = t + window >= now;
        let whea = is(e, WHEA, &FATAL_IDS) || is(e, WHEA, &CORRECTED_IDS) || is(e, WHEA, &[PCIE_ID]);
        if !recent {
            if whea {
                s.older += 1;
            }
            continue;
        }
        if is(e, WHEA, &FATAL_IDS) {
            let part = match e.id {
                18 | 20 => "processor",
                46 | 48 => "memory",
                _ => "hardware",
            };
            s.fatal.push((e.date(), part, t));
        } else if is(e, WHEA, &CORRECTED_IDS) {
            let (part, place) = corrected_place(e);
            match s.corrected.iter_mut().find(|c| c.part == part && c.place == place) {
                Some(c) => {
                    c.count += 1;
                    if !c.dates.contains(&e.date()) {
                        c.dates.push(e.date());
                    }
                }
                None => s.corrected.push(Corrected { part, place, count: 1, dates: vec![e.date()] }),
            }
        } else if is(e, WHEA, &[PCIE_ID]) {
            s.pcie += 1;
        } else if is(e, "Microsoft-Windows-Kernel-Power", &[41]) {
            let code = num(e.field("BugcheckCode")).unwrap_or(0);
            if code != 0 {
                s.crashes.push(Crash { unix: t, date: e.date(), code, dump: None });
            }
        } else if is(e, "Microsoft-Windows-WER-SystemErrorReporting", &[1001]) {
            if let Some(code) = bugcheck_code(e).filter(|c| *c != 0) {
                bugchecks.push(Crash { unix: t, date: e.date(), code, dump: dump_name(e) });
            }
        }
    }
    // A BugCheck 1001 for a crash Kernel-Power 41 already recorded adds only its dump name.
    for b in bugchecks {
        match s.crashes.iter_mut().find(|c| c.code == b.code && c.unix.abs_diff(b.unix) <= SAME_CRASH_SECS) {
            Some(c) => c.dump = c.dump.take().or(b.dump),
            None => s.crashes.push(b),
        }
    }
    s.crashes.sort_by_key(|c| std::cmp::Reverse(c.unix));
    s.corrected.sort_by_key(|c| std::cmp::Reverse(c.count));
    s
}

const NOT_COUNTED: &str = "Display driver timeouts that Windows recovers from (LiveKernelEvent reports) aren't \
                           counted: most PCs log many of them without a single crash.";
const RECHECK: &str = "Warden reads the event log each time it reads the hardware and looks at the last 14 days. \
                       After a change, these should stop appearing; older ones drop out after 14 days.";

fn crash_line(c: &Crash) -> String {
    let (name, _) = stop_code(c.code);
    format!("{}: stop error {name}{}.", c.date, c.dump.as_ref().map(|d| format!(", dump file {d}")).unwrap_or_default())
}

/// The stability check finding.
pub(super) fn evaluate(events: &[Event], mods: &[MemoryModule], now: u64) -> Finding {
    finding(&classify(events, now), memory_profile_hint(mods))
}

fn finding(s: &Signals, profile_mts: Option<u32>) -> Finding {
    let older = (s.older > 0).then(|| {
        format!(
            "Also {} from 15 to {DAYS} days ago, not counted.",
            crate::util::count(s.older, "hardware error", "hardware errors")
        )
    });
    let mut f;
    match s.tier() {
        Tier::None => {
            f = base("stability", "Stability check", Severity::Healthy);
            f.confidence = Some((Confidence::Confirmed, LOGGED));
            f.found = format!("No hardware errors or stop errors in the last {WINDOW_DAYS} days.");
            f.why = format!(
                "Warden looks for hardware errors the processor, memory or PCI Express report, and for stop \
                 errors (blue screens). None were logged. {NOT_COUNTED}"
            );
        }
        Tier::Weak => {
            f = base("stability", "Stability check: weak signs only", Severity::Informational);
            f.confidence = Some((Confidence::Confirmed, LOGGED));
            let mut what = Vec::new();
            if !s.corrected.is_empty() {
                what.push(format!(
                    "{} the processor or memory corrected",
                    crate::util::count(s.single(), "hardware error", "hardware errors")
                ));
            }
            if s.pcie > 0 {
                what.push(s.pcie_text());
            }
            let one_off = s.one_off_crashes().count();
            if one_off > 0 {
                what.push(crate::util::count(
                    one_off,
                    "stop error (blue screen)",
                    "stop errors (blue screens), each a different code",
                ));
            }
            // PCI Express errors usually do repeat; they are weak signs all the same.
            f.found = format!(
                "Windows logged {} in the last {WINDOW_DAYS} days{}.",
                and_list(&what),
                if s.pcie > 0 { "" } else { ", none of them repeating" }
            );
            let mut why = Vec::new();
            if !s.corrected.is_empty() || s.pcie > 0 {
                why.push(
                    "Corrected errors are fixed by the hardware and don't crash the PC. A one-off can happen on a \
                     healthy PC, so Warden treats these as weak signs and watches whether the same error repeats."
                        .to_string(),
                );
            }
            if one_off > 0 {
                why.push(
                    "A single blue screen is often a one-off from a driver, a game or an update, not a sign of \
                     unstable hardware or tuning. Warden treats it as a weak sign and watches whether the same stop \
                     error comes back."
                        .to_string(),
                );
            }
            if s.pcie > 0 {
                why.push(
                    "PCI Express corrected errors are common with PCIe power saving on some boards and usually \
                     harmless; a sudden increase may point to a riser cable, a loosely seated card or a forced PCIe \
                     generation in the BIOS."
                        .into(),
                );
            }
            why.push(NOT_COUNTED.into());
            f.why = why.join(" ");
            for c in &s.corrected {
                f.evidence.push(format!(
                    "Corrected {} error{}: {}.",
                    c.part,
                    if c.place.is_empty() { String::new() } else { format!(" ({})", c.place) },
                    c.dates.join(", ")
                ));
            }
            for c in s.one_off_crashes() {
                f.evidence.push(crash_line(c));
            }
            if one_off > 0 {
                f.evidence.push("Each restart is also listed under Unexpected restarts.".into());
            }
            f.todo = Some(
                "Nothing to do now. If the same error starts repeating or the PC crashes, the BIOS guide shows \
                 how to go back to safe settings on this board."
                    .into(),
            );
        }
        Tier::Strong => {
            f = if s.critical() {
                base("stability", "Stability check: repeated signs of instability", Severity::Critical)
            } else {
                base("stability", "Stability check: possible signs of instability", Severity::NeedsAttention)
            };
            f.confidence = Some((Confidence::Confirmed, LOGGED));
            let mut what = Vec::new();
            if !s.fatal.is_empty() {
                what.push(crate::util::count(s.fatal.len(), "fatal hardware error", "fatal hardware errors"));
            }
            let whea_crashes = s.crashes.iter().filter(|c| c.code == HW_STOP).count();
            if whea_crashes > 0 {
                what.push(crate::util::count(
                    whea_crashes,
                    "stop error 0x124 (a hardware error)",
                    "stop errors 0x124 (hardware errors)",
                ));
            }
            let other = s.strong_crashes().filter(|c| c.code != HW_STOP).count();
            if other > 0 {
                what.push(format!("{other} other stop errors (blue screens) with a repeating code"));
            }
            for c in s.repeating() {
                what.push(format!("the same corrected {} error {} times", c.part, c.count));
            }
            f.found = format!("Windows logged {} in the last {WINDOW_DAYS} days.", and_list(&what));
            let mut why = String::from(
                "These may point to unstable tuning: a processor overclock, undervolt or Curve Optimizer, or a \
                 memory profile (EXPO or XMP) that this processor and board don't run reliably. Failing hardware, \
                 drivers, power delivery and heat can look the same, so this is a lead, not a diagnosis.",
            );
            if !s.critical() && s.hardware_incidents() == 1 {
                why += " One hardware error on its own isn't proof: it can happen once on a healthy PC. What matters \
                        is whether it comes back.";
            }
            if s.memory_related() {
                why += " Some of these signs involve memory.";
                if let Some(mts) = profile_mts {
                    why += &format!(
                        " Memory here runs at {mts} MT/s, which usually means EXPO or XMP is on. Profiles are \
                         overclocks the kit is rated for, but not every processor and board runs them reliably."
                    );
                }
            }
            f.why = why;
            for (date, part, _) in &s.fatal {
                f.evidence.push(format!("{date}: fatal {part} error."));
            }
            for c in s.strong_crashes() {
                f.evidence.push(crash_line(c));
            }
            for c in s.repeating() {
                f.evidence.push(format!(
                    "Corrected {} error{}, {} times: {}.",
                    c.part,
                    if c.place.is_empty() { String::new() } else { format!(" ({})", c.place) },
                    c.count,
                    c.dates.join(", ")
                ));
            }
            let single = s.single();
            let one_off = s.one_off_crashes().count();
            if single > 0 || s.pcie > 0 || one_off > 0 {
                f.evidence.push(format!(
                    "Weaker signs, not counted above: {}.",
                    and_list(
                        &[
                            (single > 0).then(|| crate::util::count(
                                single,
                                "one-off corrected error",
                                "one-off corrected errors"
                            )),
                            (s.pcie > 0).then(|| s.pcie_text()),
                            (one_off > 0).then(|| crate::util::count(
                                one_off,
                                "one-off stop error",
                                "one-off stop errors"
                            )),
                        ]
                        .into_iter()
                        .flatten()
                        .collect::<Vec<_>>()
                    )
                ));
            }
            if !s.crashes.is_empty() {
                f.evidence.push("Each restart is also listed under Unexpected restarts.".into());
            }
            let mut todo = String::from(
                "If the processor or memory is tuned (overclock, undervolt, Curve Optimizer, EXPO or XMP), go back \
                 to safe settings for a while and see whether these stop. The BIOS guide shows how on this board.",
            );
            if s.memory_related() {
                todo += " If they continue at safe settings, test the memory with Windows Memory Diagnostic \
                         (built in) or MemTest86.";
            } else {
                todo += " If they continue at safe settings, check temperatures under load and the power supply \
                         cables, and update the BIOS from the board maker's support page.";
            }
            f.todo = Some(todo);
            f.fix = Some(Fix::Open("bios"));
            f.reversibility = Some(
                "Advice only: Warden doesn't change BIOS settings. Turning a profile back on later is one setting."
                    .into(),
            );
        }
    }
    f.evidence.extend(older);
    f.validation = Some(RECHECK.into());
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-17 12:00 UTC.
    const NOW: u64 = 1_797_508_800;

    fn ev(provider: &str, id: u32, time: &str, data: &[(&str, &str)]) -> Event {
        let time = if time.len() == 10 { format!("{time}T12:00:00Z") } else { time.to_string() };
        Event {
            provider: provider.into(),
            id,
            time,
            data: data.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        }
    }

    fn whea(id: u32, date: &str, data: &[(&str, &str)]) -> Event {
        ev(WHEA, id, date, data)
    }

    fn core(apic: &str, date: &str) -> Event {
        whea(
            19,
            date,
            &[("ErrorSource", "1"), ("ApicId", apic), ("MCABank", "0x5"), ("MciStat", "0x98"), ("ErrorType", "9")],
        )
    }

    fn kp41(time: &str, code: &str) -> Event {
        ev("Microsoft-Windows-Kernel-Power", 41, time, &[("BugcheckCode", code), ("PowerButtonTimestamp", "0")])
    }

    fn bugcheck(time: &str, text: &str, dump: &str) -> Event {
        ev(
            "Microsoft-Windows-WER-SystemErrorReporting",
            1001,
            time,
            &[("param1", text), ("param2", dump), ("param3", "4f1c2b6e-0000-0000-0000-000000000000")],
        )
    }

    fn ddr5(mts: u32) -> Vec<MemoryModule> {
        vec![MemoryModule { mem_type: Some(34), configured_mts: Some(mts), ..Default::default() }]
    }

    #[test]
    fn nothing_logged_is_healthy_and_says_what_isnt_counted() {
        let s = classify(&[], NOW);
        assert_eq!(s.tier(), Tier::None);
        let f = evaluate(&[], &[], NOW);
        assert_eq!((f.key.as_str(), f.severity), ("ev:stability", Severity::Healthy));
        assert!(f.found.contains("last 14 days"));
        assert!(f.why.contains("LiveKernelEvent"));
        assert_eq!(f.fix, None);
    }

    #[test]
    fn live_kernel_events_are_ignored() {
        // However many arrive, they never count (the owner's PC: about 4,500 in 90 days, no crashes).
        let lke = ev("Windows Error Reporting", 1001, "2026-12-16", &[("#0", "0"), ("#2", "LiveKernelEvent")]);
        let wer_lke = bugcheck("2026-12-16", "LiveKernelEvent 0x141", "C:\\WINDOWS\\LiveKernelReports\\x.dmp");
        let events: Vec<Event> = std::iter::repeat_n(lke, 500).chain([wer_lke]).collect();
        let s = classify(&events, NOW);
        assert_eq!(s, Signals::default());
        assert_eq!(evaluate(&events, &[], NOW).severity, Severity::Healthy);
    }

    #[test]
    fn one_fatal_hardware_error_needs_attention_and_repeated_ones_are_critical() {
        for (id, part) in [(1, "hardware"), (18, "processor"), (20, "processor"), (46, "memory"), (48, "memory")] {
            let s = classify(&[whea(id, "2026-12-10", &[])], NOW);
            assert_eq!(s.tier(), Tier::Strong, "WHEA {id}");
            assert_eq!(s.fatal[0].1, part, "WHEA {id}");
        }
        // One fatal error alone is a lead, not proof: never Critical.
        let f = evaluate(&[whea(18, "2026-12-10", &[])], &[], NOW);
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert_eq!(f.title, "Stability check: possible signs of instability");
        assert_eq!(f.fix, Some(Fix::Open("bios")));
        assert!(f.found.contains("1 fatal hardware error in the last 14 days"), "{}", f.found);
        assert!(f.why.contains("may point to") && f.why.contains("not a diagnosis"));
        assert!(f.why.contains("isn't proof"), "{}", f.why);
        // The same crash logged as a fatal WHEA event and a stop error 0x124 is still one hardware error.
        let one_crash = [whea(18, "2026-12-10T08:01:00Z", &[]), kp41("2026-12-10T08:02:00Z", "0x124")];
        assert_eq!(classify(&one_crash, NOW).hardware_incidents(), 1);
        assert_eq!(evaluate(&one_crash, &[], NOW).severity, Severity::NeedsAttention);
        // Repeated: two separate fatal errors, or one plus a stop error 0x124 on another day.
        let twice = [whea(18, "2026-12-08", &[]), whea(18, "2026-12-12", &[])];
        let g = evaluate(&twice, &[], NOW);
        assert_eq!(g.severity, Severity::Critical);
        assert_eq!(g.title, "Stability check: repeated signs of instability");
        assert!(!g.why.contains("isn't proof"));
        let mixed = [whea(46, "2026-12-08", &[]), kp41("2026-12-12", "0x124")];
        assert_eq!(evaluate(&mixed, &[], NOW).severity, Severity::Critical);
        // One fatal error plus the same corrected error repeating is also strong enough.
        let plus =
            [whea(18, "2026-12-08", &[]), core("4", "2026-12-10"), core("4", "2026-12-11"), core("4", "2026-12-12")];
        assert_eq!(evaluate(&plus, &[], NOW).severity, Severity::Critical);
    }

    #[test]
    fn a_single_stop_error_is_weak_and_the_same_code_repeating_is_strong() {
        assert_eq!(classify(&[kp41("2026-12-10", "0")], NOW).tier(), Tier::None);
        // A single driver crash (0xD1) or graphics timeout (0x116): a weak sign.
        for code in ["0xD1", "0x116"] {
            let s = classify(&[kp41("2026-12-10", code)], NOW);
            assert_eq!(s.tier(), Tier::Weak, "{code}");
            let f = evaluate(&[kp41("2026-12-10", code)], &ddr5(6000), NOW);
            assert_eq!(f.severity, Severity::Informational, "{code}");
            assert_eq!(f.fix, None);
            assert!(f.found.contains("1 stop error (blue screen)"), "{}", f.found);
            assert!(f.why.contains("one-off from a driver"), "{}", f.why);
            assert!(!f.why.contains("MT/s"));
        }
        // Two different one-off codes stay weak.
        let different = [kp41("2026-12-08", "0xD1"), kp41("2026-12-12", "0x116")];
        assert_eq!(classify(&different, NOW).tier(), Tier::Weak);
        // The same 0xD1 twice in the window: strong, but not Critical (no hardware error).
        let d1 = [kp41("2026-12-08", "0xD1"), kp41("2026-12-12", "0xD1")];
        assert_eq!(classify(&d1, NOW).tier(), Tier::Strong);
        let f = evaluate(&d1, &ddr5(6000), NOW);
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.found.contains("2 other stop errors (blue screens) with a repeating code"), "{}", f.found);
        assert!(!f.why.contains("MT/s") && !f.why.contains("involve memory"));
        // A repeating code that often comes from memory brings the profile hint.
        let mm = [kp41("2026-12-08", "26"), kp41("2026-12-12", "26")];
        let g = evaluate(&mm, &ddr5(6000), NOW);
        assert_eq!(g.severity, Severity::NeedsAttention);
        assert!(g.evidence[0].contains("0x1A MEMORY_MANAGEMENT"));
        assert!(g.why.contains("6000 MT/s") && g.why.contains("EXPO or XMP is on"));
        assert!(g.todo.as_deref().unwrap().contains("Memory Diagnostic"));
        // A one-off next to a strong sign is listed as weaker, not counted.
        let h =
            evaluate(&[kp41("2026-12-08", "0xD1"), kp41("2026-12-12", "0xD1"), kp41("2026-12-14", "0x116")], &[], NOW);
        assert!(
            h.evidence.iter().any(|e| e.contains("Weaker signs") && e.contains("1 one-off stop error")),
            "{:?}",
            h.evidence
        );
    }

    #[test]
    fn bug_check_0x124_merges_with_its_restart_and_shows_only_the_dump_file_name() {
        let events = vec![
            bugcheck(
                "2026-12-12T08:03:10Z",
                "0x00000124 (0x0000000000000000, 0xffffa00000000000, 0x00000000be000000, 0x0000000000800400)",
                "C:\\Users\\Alex Example\\dumps\\121226-9875-01.dmp",
            ),
            kp41("2026-12-12T08:02:40Z", "292"),
        ];
        let s = classify(&events, NOW);
        assert_eq!(s.crashes.len(), 1, "one crash, logged twice");
        assert_eq!(s.crashes[0].dump.as_deref(), Some("121226-9875-01.dmp"));
        let f = evaluate(&events, &[], NOW);
        assert!(f.found.contains("1 stop error 0x124 (a hardware error)"), "{}", f.found);
        let all = format!("{} {} {:?}", f.found, f.why, f.evidence);
        assert!(all.contains("0x124 WHEA_UNCORRECTABLE_ERROR, dump file 121226-9875-01.dmp"), "{all}");
        assert!(!all.contains("Alex") && !all.contains("Users") && !all.contains('\\'), "{all}");
        // A bug check on its own counts too, and a different crash an hour later is a second one.
        let alone =
            classify(&[bugcheck("2026-12-12", "0x0000001a (0x61941, 0, 0, 0)", "C:\\WINDOWS\\MEMORY.DMP")], NOW);
        assert_eq!(alone.crashes[0].code, 0x1A);
        assert_eq!(alone.crashes[0].dump.as_deref(), Some("MEMORY.DMP"));
        let two = classify(
            &[kp41("2026-12-12T08:00:00Z", "292"), bugcheck("2026-12-12T09:30:00Z", "0x00000124 (0, 0, 0, 0)", "")],
            NOW,
        );
        assert_eq!(two.crashes.len(), 2);
        assert_eq!(two.crashes[0].dump, None, "no .dmp name: nothing shown");
    }

    #[test]
    fn the_same_corrected_error_repeating_is_strong_and_scattered_ones_are_weak() {
        // Three on the same core and bank: strong.
        let same: Vec<Event> = ["2026-12-08", "2026-12-11", "2026-12-15"].iter().map(|d| core("4", d)).collect();
        let s = classify(&same, NOW);
        assert_eq!(s.tier(), Tier::Strong);
        assert_eq!(s.corrected[0].place, "core APIC ID 4, MCA bank 5, type 9");
        let f = evaluate(&same, &[], NOW);
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.found.contains("the same corrected processor error 3 times"), "{}", f.found);
        assert_eq!(f.fix, Some(Fix::Open("bios")));
        // Three on different cores, or two on the same: weak.
        let spread = vec![core("0", "2026-12-08"), core("2", "2026-12-11"), core("6", "2026-12-15")];
        assert_eq!(classify(&spread, NOW).tier(), Tier::Weak);
        let twice = vec![core("4", "2026-12-08"), core("4", "2026-12-15")];
        assert_eq!(classify(&twice, NOW).tier(), Tier::Weak);
        // Memory corrected errors (47, 49) repeat by location, not by address.
        let mem = |addr: &str| {
            whea(47, "2026-12-14", &[("Node", "0x0"), ("Module", "0x1"), ("PhysicalAddress", addr), ("ErrorType", "2")])
        };
        let m = classify(&[mem("0x1000"), mem("0x2000"), mem("0x3000")], NOW);
        assert_eq!((m.tier(), m.corrected.len(), m.corrected[0].part), (Tier::Strong, 1, "memory"));
        let mf = evaluate(&[mem("0x1000"), mem("0x2000"), mem("0x3000")], &ddr5(6400), NOW);
        assert!(mf.why.contains("involve memory") && mf.why.contains("6400 MT/s"));
        let b49 = |bank: &str| whea(49, "2026-12-14", &[("Bank", bank), ("MciAddr", "0x9")]);
        assert_eq!(classify(&[b49("0x12"), b49("0x12"), b49("0x12")], NOW).tier(), Tier::Strong);
        assert_eq!(classify(&[b49("0x12"), b49("0x13"), b49("0x14")], NOW).tier(), Tier::Weak);
    }

    #[test]
    fn pcie_errors_are_weak_however_many() {
        let many: Vec<Event> = (0..40).map(|_| whea(17, "2026-12-14", &[])).collect();
        let s = classify(&many, NOW);
        assert_eq!((s.tier(), s.pcie), (Tier::Weak, 40));
        let f = evaluate(&many, &[], NOW);
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.contains("40 corrected PCI Express errors"), "{}", f.found);
        assert!(f.why.contains("usually harmless"));
        assert_eq!(f.fix, None);
        let one = evaluate(&[core("2", "2026-12-14")], &[], NOW);
        assert_eq!(one.severity, Severity::Informational);
        assert!(one.found.contains("1 hardware error the processor or memory corrected"), "{}", one.found);
    }

    #[test]
    fn many_pcie_errors_are_never_called_not_repeating_or_counted_past_the_read_limit() {
        let found = |n: usize| {
            let events: Vec<Event> = (0..n).map(|_| whea(17, "2026-12-14", &[])).collect();
            evaluate(&events, &[], NOW).found
        };
        assert_eq!(found(40), "Windows logged 40 corrected PCI Express errors in the last 14 days.");
        assert_eq!(found(CAP), "Windows logged 500 or more corrected PCI Express errors in the last 14 days.");
        let one = evaluate(&[core("2", "2026-12-14")], &[], NOW);
        assert!(one.found.ends_with("none of them repeating."), "{}", one.found);
    }

    #[test]
    fn only_the_last_14_days_count_and_older_hardware_errors_are_mentioned() {
        let old = vec![whea(18, "2026-11-25", &[]), kp41("2026-11-25", "292"), core("4", "2026-12-02")];
        let s = classify(&old, NOW);
        assert_eq!(s.tier(), Tier::None);
        assert_eq!(s.older, 2, "the two WHEA events; the old crash stays with Unexpected restarts");
        let f = evaluate(&old, &[], NOW);
        assert_eq!(f.severity, Severity::Healthy);
        assert!(f.evidence.iter().any(|e| e.contains("2 hardware errors from 15 to 30 days ago")));
        // The edge: exactly 14 days ago still counts.
        assert_eq!(classify(&[whea(18, "2026-12-03", &[])], NOW).tier(), Tier::Strong);
    }

    #[test]
    fn wording_is_never_alarmist() {
        let events = vec![
            whea(46, "2026-12-10", &[]),
            kp41("2026-12-11", "0x124"),
            core("4", "2026-12-12"),
            core("4", "2026-12-13"),
            core("4", "2026-12-14"),
            whea(17, "2026-12-14", &[]),
        ];
        for f in [evaluate(&events, &ddr5(6000), NOW), evaluate(&[whea(17, "2026-12-14", &[])], &[], NOW)] {
            let all =
                format!("{} {} {} {:?}", f.found, f.why, f.todo.clone().unwrap_or_default(), f.evidence).to_lowercase();
            for bad in ["is failing", "is broken", "is faulty", "is dying", "defective", "caused by", "the cause is"] {
                assert!(!all.contains(bad), "{bad}: {all}");
            }
        }
        let f = evaluate(&events, &ddr5(6000), NOW);
        assert!(f.evidence.iter().any(|e| e.contains("Weaker signs") && e.contains("1 corrected PCI Express error")));
    }

    /// Read-only check against this PC's System log, unelevated:
    /// `cargo test reads_this_pcs_log -- --ignored --nocapture`.
    #[test]
    #[ignore = "reads the real event log"]
    fn reads_this_pcs_log() {
        let events = crate::probe::events::read().expect("System log");
        let now = crate::util::now();
        let s = classify(&events, now);
        println!("events read (30 days): {}", events.len());
        println!(
            "tier {:?}: strong = {} fatal, {} crashes, {} repeating; weak = {} one-off corrected, {} PCIe; older {}",
            s.tier(),
            s.fatal.len(),
            s.crashes.len(),
            s.repeating().count(),
            s.single(),
            s.pcie,
            s.older
        );
        let f = finding(&s, None);
        println!("{:?} | {} | {}\n{:#?}", f.severity, f.title, f.found, f.evidence);
    }
}
