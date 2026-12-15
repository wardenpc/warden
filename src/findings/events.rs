//! Findings from the System event log (v0.6, phase 3): unexpected restarts
//! and stop errors, hardware errors (WHEA), display driver resets and storage
//! errors from the last 30 days.
//!
//! That an event happened is a fact (Confirmed). Why it happened usually
//! isn't knowable from the log, so causes are listed as possibilities and
//! never stated as the cause.

use super::{Area, Confidence, Finding, Severity};
use crate::probe::events::{Event, DAYS};
use crate::probe::storage::WriteCache;
use crate::sysinfo::MemoryModule;

fn base(key: impl Into<String>, title: impl Into<String>, severity: Severity) -> Finding {
    let mut f = super::hardware::base_finding(key, Area::Stability, title, severity);
    f.key = format!("ev:{}", f.key.trim_start_matches("hw:"));
    f
}

const LOGGED: &str = "Recorded by Windows in the System event log.";
const RECHECK: &str = "Warden reads the last 30 days each time it reads the hardware. After a fix, the count \
                       should stop growing; older events drop out after 30 days.";

/// Common stop codes, with whether they often trace back to memory instability.
pub(crate) fn stop_code(code: u32) -> (String, bool) {
    let (name, memory) = match code {
        0x0A => ("IRQL_NOT_LESS_OR_EQUAL", true),
        0x1A => ("MEMORY_MANAGEMENT", true),
        0x1E => ("KMODE_EXCEPTION_NOT_HANDLED", false),
        0x3B => ("SYSTEM_SERVICE_EXCEPTION", false),
        0x4E => ("PFN_LIST_CORRUPT", true),
        0x50 => ("PAGE_FAULT_IN_NONPAGED_AREA", true),
        0x7E => ("SYSTEM_THREAD_EXCEPTION_NOT_HANDLED", false),
        0x9F => ("DRIVER_POWER_STATE_FAILURE", false),
        0xD1 => ("DRIVER_IRQL_NOT_LESS_OR_EQUAL", false),
        0xEF => ("CRITICAL_PROCESS_DIED", false),
        0x101 => ("CLOCK_WATCHDOG_TIMEOUT", false),
        0x116 => ("VIDEO_TDR_FAILURE", false),
        0x124 => ("WHEA_UNCORRECTABLE_ERROR", false),
        0x12B => ("FAULTY_HARDWARE_CORRUPTED_PAGE", true),
        0x133 => ("DPC_WATCHDOG_VIOLATION", false),
        0x139 => ("KERNEL_SECURITY_CHECK_FAILURE", false),
        0x154 => ("UNEXPECTED_STORE_EXCEPTION", false),
        _ => return (format!("0x{code:X}"), false),
    };
    (format!("0x{code:X} {name}"), memory)
}

/// A number from an event field, decimal or "0x" hex.
fn num(s: Option<&str>) -> Option<u32> {
    let s = s?.trim();
    match s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        Some(h) => u32::from_str_radix(h, 16).ok(),
        None => s.parse().ok(),
    }
}

fn is(e: &Event, provider: &str, ids: &[u32]) -> bool {
    e.provider.eq_ignore_ascii_case(provider) && ids.contains(&e.id)
}

/// Memory running faster than the highest JEDEC standard speed its type
/// commonly ships at without a profile: a hint that EXPO or XMP is on.
fn memory_profile_hint(mods: &[MemoryModule]) -> Option<u32> {
    let mts = mods.iter().filter_map(|m| m.configured_mts).max()?;
    let ddr5 = mods.iter().any(|m| m.mem_type == Some(34));
    let standard = if ddr5 { 5600 } else { 3200 };
    (mts > standard).then_some(mts)
}

fn unexpected_restarts(events: &[Event], mods: &[MemoryModule]) -> Option<Finding> {
    let restarts: Vec<&Event> = events.iter().filter(|e| is(e, "Microsoft-Windows-Kernel-Power", &[41])).collect();
    if restarts.is_empty() {
        return None;
    }
    let dumps_failed = events.iter().filter(|e| is(e, "volmgr", &[161])).count();
    let mut evidence = Vec::new();
    let mut stops = 0;
    let mut memory_codes = 0;
    let mut hard = 0;
    for e in &restarts {
        let code = num(e.field("BugcheckCode")).unwrap_or(0);
        let button = num(e.field("PowerButtonTimestamp")).unwrap_or(0) != 0
            || e.field("LongPowerButtonPressDetected") == Some("true");
        let line = if code != 0 {
            stops += 1;
            let (name, mem) = stop_code(code);
            if mem {
                memory_codes += 1;
            }
            format!("{}: stop error (blue screen) {name}.", e.date())
        } else if button {
            "the power button was held to turn the PC off, which usually means it had stopped responding.".to_string()
        } else {
            hard += 1;
            "no stop code recorded: the PC lost power, or stopped responding and was reset.".to_string()
        };
        evidence.push(if line.starts_with(&e.date()) { line } else { format!("{}: {line}", e.date()) });
    }
    if dumps_failed > 0 {
        evidence.push(format!(
            "Windows couldn't save a crash dump {}, so the cause can't be read from a dump.",
            if dumps_failed == 1 { "once".to_string() } else { format!("{dumps_failed} times") }
        ));
    }
    let n = restarts.len();
    let severity = if n >= 2 { Severity::NeedsAttention } else { Severity::Informational };
    let mut f = base("restarts", "Unexpected restarts", severity);
    f.confidence = Some((Confidence::Confirmed, LOGGED));
    f.found = format!(
        "Windows restarted without shutting down properly {n} time{} in the last {DAYS} days{}.",
        if n == 1 { "" } else { "s" },
        if stops > 0 { format!(", {stops} of them after a stop error") } else { String::new() }
    );
    let mut causes = Vec::new();
    if memory_codes > 0 {
        let mut s = "The stop codes recorded often come from unstable memory".to_string();
        if let Some(mts) = memory_profile_hint(mods) {
            s += &format!(
                ", and memory here runs at {mts} MT/s, which usually means an EXPO or XMP profile is on. Profiles \
                 are overclocks the kit is rated for, but not every processor and board runs them stably"
            );
        }
        causes.push(s + ".");
    }
    if hard > 0 {
        causes.push(
            "Restarts without a stop code point to power or hardware: the power supply or its cables, \
             overheating, or an unstable processor tuning (overclock, undervolt or Curve Optimizer). A power cut \
             also looks like this."
                .to_string(),
        );
    }
    if causes.is_empty() {
        causes.push("Drivers and unstable hardware tuning are the usual causes of stop errors.".into());
    }
    f.why = format!(
        "Crashes lose unsaved work and in-game progress, and repeated ones usually have a cause that gets worse \
         rather than better. Warden can't tell the cause from the log. {}",
        causes.join(" ")
    );
    f.evidence = evidence;
    let mut steps = Vec::new();
    if memory_codes > 0 {
        steps.push(
            "Test the memory: Windows Memory Diagnostic (built in) or MemTest86. If EXPO or XMP is on, see whether \
             the crashes stop with it turned off in the BIOS for a while.",
        );
    }
    if hard > 0 {
        steps.push(
            "If the processor is overclocked or undervolted, go back to defaults for a while. Check the power \
             supply cables at both ends, and that the processor and graphics card aren't overheating under load.",
        );
    }
    steps.push(
        "Update the motherboard BIOS from the board maker's support page, and note what the PC was doing each time.",
    );
    f.todo = Some(steps.join(" "));
    f.validation = Some(RECHECK.into());
    Some(f)
}

fn hardware_errors(events: &[Event]) -> Vec<Finding> {
    let whea: Vec<&Event> =
        events.iter().filter(|e| is(e, "Microsoft-Windows-WHEA-Logger", &[1, 17, 18, 19, 47])).collect();
    let fatal: Vec<&&Event> = whea.iter().filter(|e| e.id == 18 || e.id == 1).collect();
    let corrected: Vec<&&Event> = whea.iter().filter(|e| e.id == 19 || e.id == 47).collect();
    let pcie: Vec<&&Event> = whea.iter().filter(|e| e.id == 17).collect();
    let dates = |v: &[&&Event]| {
        let mut d: Vec<String> = v.iter().map(|e| e.date()).collect();
        d.dedup();
        d.join(", ")
    };
    let mut out = Vec::new();
    if !fatal.is_empty() {
        let mut f = base("whea_fatal", "Fatal hardware errors", Severity::Critical);
        f.confidence = Some((Confidence::Confirmed, LOGGED));
        f.found = format!("The processor reported {} fatal hardware error(s) in the last {DAYS} days.", fatal.len());
        f.why = "A fatal hardware error stops the PC. It comes from the processor, memory or a device failing or \
                 running unstably, often an overclock, undervolt or memory profile, sometimes failing hardware."
            .into();
        f.evidence = vec![format!("Dates: {}.", dates(&fatal))];
        f.todo = Some(
            "Return processor and memory tuning to BIOS defaults and see whether the errors stop. If they continue \
             at defaults, test the memory and contact the manufacturer of the processor or board."
                .into(),
        );
        f.validation = Some(RECHECK.into());
        out.push(f);
    }
    if !corrected.is_empty() {
        let n = corrected.len();
        let sev = if n >= 3 { Severity::NeedsAttention } else { Severity::Informational };
        let mut f = base("whea_corrected", "Corrected hardware errors", sev);
        f.confidence = Some((Confidence::Confirmed, LOGGED));
        f.found = format!("The processor or memory corrected {n} hardware error(s) in the last {DAYS} days.");
        f.why = "Corrected errors don't crash the PC, but they are an early sign of unstable tuning (memory \
                 profile, overclock, undervolt) or failing hardware. A healthy PC at stock settings logs none."
            .into();
        f.evidence = vec![format!("Dates: {}.", dates(&corrected))];
        f.todo = Some("Try processor and memory at BIOS defaults for a while, and see whether the errors stop.".into());
        f.validation = Some(RECHECK.into());
        out.push(f);
    }
    if !pcie.is_empty() {
        let mut f = base("whea_pcie", "Corrected PCI Express errors", Severity::Informational);
        f.confidence = Some((Confidence::Confirmed, LOGGED));
        f.found = format!("A PCI Express link reported {} corrected error(s) in the last {DAYS} days.", pcie.len());
        f.why = "These are corrected by the link itself. Some boards log them regularly with PCIe power saving \
                 and they're harmless; a sudden increase can point to a riser cable, a poorly seated card or a \
                 forced PCIe generation in the BIOS."
            .into();
        f.evidence = vec![format!("Dates: {}.", dates(&pcie))];
        out.push(f);
    }
    out
}

fn driver_resets(events: &[Event], gpu: Option<(&str, Option<&str>)>) -> Option<Finding> {
    let tdr: Vec<&Event> = events.iter().filter(|e| is(e, "Display", &[4101])).collect();
    if tdr.is_empty() {
        return None;
    }
    let n = tdr.len();
    let mut f = base(
        "tdr",
        "Display driver stopped responding",
        if n >= 2 { Severity::NeedsAttention } else { Severity::Informational },
    );
    f.area = Area::Drivers;
    f.confidence = Some((Confidence::Confirmed, LOGGED));
    f.found = format!("The display driver stopped responding and recovered {n} time(s) in the last {DAYS} days.");
    f.why = "Each time, the screen goes black for a moment and games usually crash. Common causes: the driver \
             version, a graphics card overclock or undervolt, power delivery to the card, or overheating."
        .into();
    let mut d: Vec<String> = tdr.iter().map(|e| e.date()).collect();
    d.dedup();
    f.evidence = vec![format!("Dates: {}.", d.join(", "))];
    if let Some((name, ver)) = gpu {
        f.evidence.push(format!("Graphics: {name}{}.", ver.map(|v| format!(", driver {v}")).unwrap_or_default()));
    }
    f.todo = Some(
        "Undo any graphics card overclock or undervolt, install the current driver from the card maker (a clean \
         install), and check the card's power cables are fully seated."
            .into(),
    );
    f.validation = Some(RECHECK.into());
    Some(f)
}

/// "\Device\Harddisk1\DR1" → 1.
fn disk_number(e: &Event) -> Option<u32> {
    e.data.iter().find_map(|(_, v)| {
        let i = v.find("Harddisk")?;
        v[i + 8..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
    })
}

fn storage_errors(events: &[Event], caches: &[WriteCache]) -> Vec<Finding> {
    let bad: Vec<&Event> = events
        .iter()
        .filter(|e| is(e, "disk", &[7]) || is(e, "Ntfs", &[55]) || is(e, "Microsoft-Windows-Ntfs", &[55]))
        .collect();
    let io: Vec<&Event> = events.iter().filter(|e| is(e, "disk", &[51, 153]) || is(e, "stornvme", &[11])).collect();
    let drives = |v: &[&Event]| {
        let mut names: Vec<String> = v
            .iter()
            .filter_map(|e| disk_number(e))
            .map(|n| caches.iter().find(|c| c.drive == n).and_then(|c| c.model.clone()).unwrap_or(format!("Disk {n}")))
            .collect();
        names.sort();
        names.dedup();
        names
    };
    let mut out = Vec::new();
    if !bad.is_empty() {
        let mut f = base("disk_bad", "Disk errors", Severity::NeedsAttention);
        f.area = Area::Storage;
        f.confidence = Some((Confidence::Confirmed, LOGGED));
        f.found = format!(
            "Windows logged {} bad-block or file system corruption error(s) in the last {DAYS} days.",
            bad.len()
        );
        f.why = "Bad blocks and file system corruption can lose data, and they often get worse. They can also \
                 cause stutter and crashes when a game reads affected files."
            .into();
        f.evidence = drives(&bad).into_iter().map(|d| format!("Drive: {d}.")).collect();
        f.todo = Some(
            "Back up anything important on that drive now. Then check it with the drive maker's tool, and run \
             \"chkdsk /scan\" on the volume."
                .into(),
        );
        f.validation = Some(RECHECK.into());
        out.push(f);
    }
    if !io.is_empty() {
        let n = io.len();
        let mut f = base(
            "disk_io",
            "Storage I/O retries",
            if n >= 3 { Severity::NeedsAttention } else { Severity::Informational },
        );
        f.area = Area::Storage;
        f.confidence = Some((Confidence::Confirmed, LOGGED));
        f.found = format!("Storage requests had to be retried or reset {n} time(s) in the last {DAYS} days.");
        f.why = "Retries stall the program waiting for the drive, which shows up as hitches. Causes: a loose or \
                 faulty cable (SATA), a drive overheating, power-saving issues, or a failing drive."
            .into();
        f.evidence = drives(&io).into_iter().map(|d| format!("Drive: {d}.")).collect();
        f.todo = Some(
            "Check the drive's health in the maker's tool, reseat SATA cables, and update the drive's firmware.".into(),
        );
        f.validation = Some(RECHECK.into());
        out.push(f);
    }
    out
}

pub(super) fn evaluate(
    events: &[Event],
    mods: &[MemoryModule],
    caches: &[WriteCache],
    gpu: Option<(&str, Option<&str>)>,
) -> Vec<Finding> {
    let mut out = Vec::new();
    out.extend(unexpected_restarts(events, mods));
    out.extend(hardware_errors(events));
    out.extend(driver_resets(events, gpu));
    out.extend(storage_errors(events, caches));
    let problems = ["ev:whea_fatal", "ev:whea_corrected", "ev:tdr", "ev:disk_bad", "ev:disk_io"];
    if !out.iter().any(|f| problems.contains(&f.key.as_str())) {
        let mut f = base("errors", "Hardware and driver errors", Severity::Healthy);
        f.found = format!("No hardware errors, display driver resets or storage errors in the last {DAYS} days.");
        f.why = "Windows logs these when hardware or drivers misbehave. None were logged.".into();
        out.push(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(provider: &str, id: u32, date: &str, data: &[(&str, &str)]) -> Event {
        Event {
            provider: provider.into(),
            id,
            time: format!("{date}T12:00:00Z"),
            data: data.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
        }
    }

    fn kp41(date: &str, code: &str) -> Event {
        ev("Microsoft-Windows-Kernel-Power", 41, date, &[("BugcheckCode", code), ("PowerButtonTimestamp", "0")])
    }

    fn ddr5(mts: u32) -> Vec<MemoryModule> {
        vec![MemoryModule { mem_type: Some(34), configured_mts: Some(mts), ..Default::default() }]
    }

    #[test]
    fn the_dev_pcs_restarts() {
        // Real events from the dev PC: one 0x1A stop error, four restarts without a code, one failed dump.
        let events = vec![
            kp41("2026-12-04", "26"),
            ev("volmgr", 161, "2026-12-04", &[]),
            kp41("2026-12-03", "0"),
            kp41("2026-11-29", "0"),
            kp41("2026-11-24", "0"),
            kp41("2026-11-13", "0"),
        ];
        let out = evaluate(&events, &ddr5(6000), &[], None);
        let f = out.iter().find(|f| f.key == "ev:restarts").unwrap();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert_eq!(f.confidence.unwrap().0, Confidence::Confirmed);
        assert!(f.found.contains("5 times") && f.found.contains("1 of them after a stop error"), "{}", f.found);
        assert!(f.evidence[0].contains("0x1A MEMORY_MANAGEMENT"));
        assert!(f.evidence.iter().any(|e| e.contains("crash dump")));
        assert!(f.why.contains("6000 MT/s") && f.why.contains("can't tell the cause"));
        assert!(f.todo.as_deref().unwrap().contains("Memory Diagnostic"));
        // No hardware errors, resets or disk errors: that part is healthy.
        assert_eq!(out.iter().find(|f| f.key == "ev:errors").unwrap().severity, Severity::Healthy);
    }

    #[test]
    fn single_restart_is_information_and_cause_wording_follows_evidence() {
        let one = evaluate(&[kp41("2026-12-01", "0")], &ddr5(4800), &[], None);
        let f = one.iter().find(|f| f.key == "ev:restarts").unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(!f.why.contains("unstable memory"), "no memory code, no memory claim");
        assert!(!f.why.contains("MT/s"), "standard speed: no profile hint");
        assert!(evaluate(&[], &[], &[], None).iter().all(|f| f.severity == Severity::Healthy));
    }

    #[test]
    fn hardware_errors_tdr_and_disk() {
        let w = |id| ev("Microsoft-Windows-WHEA-Logger", id, "2026-12-01", &[]);
        let out = evaluate(&[w(18)], &[], &[], None);
        assert_eq!(out.iter().find(|f| f.key == "ev:whea_fatal").unwrap().severity, Severity::Critical);
        assert!(!out.iter().any(|f| f.key == "ev:errors"));
        let c = evaluate(&[w(19), w(19), w(47)], &[], &[], None);
        assert_eq!(c.iter().find(|f| f.key == "ev:whea_corrected").unwrap().severity, Severity::NeedsAttention);
        let p = evaluate(&[w(17)], &[], &[], None);
        assert_eq!(p.iter().find(|f| f.key == "ev:whea_pcie").unwrap().severity, Severity::Informational);

        let t = vec![ev("Display", 4101, "2026-12-01", &[]), ev("Display", 4101, "2026-12-02", &[])];
        let out = evaluate(&t, &[], &[], Some(("AMD Radeon RX 9070 XT", Some("32.0.21025.1003"))));
        let f = out.iter().find(|f| f.key == "ev:tdr").unwrap();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.evidence.iter().any(|e| e.contains("RX 9070 XT, driver 32.0")));

        let wc = WriteCache {
            drive: 1,
            model: Some("Timetec MS10".into()),
            enabled: true,
            changeable: false,
            removable: false,
        };
        let d =
            evaluate(&[ev("disk", 7, "2026-12-01", &[("DeviceName", "\\Device\\Harddisk1\\DR1")])], &[], &[wc], None);
        let f = d.iter().find(|f| f.key == "ev:disk_bad").unwrap();
        assert_eq!(f.evidence, vec!["Drive: Timetec MS10.".to_string()]);
    }

    #[test]
    fn stop_codes_and_numbers() {
        assert_eq!(stop_code(0x1A), ("0x1A MEMORY_MANAGEMENT".into(), true));
        assert!(!stop_code(0x133).1);
        assert_eq!(stop_code(0x999).0, "0x999");
        assert_eq!(num(Some("26")), Some(26));
        assert_eq!(num(Some("0x1a")), Some(26));
    }
}
