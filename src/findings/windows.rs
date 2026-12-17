//! Windows health findings (v0.6, phase 5): pending restart, repeated
//! service failures, failing Windows updates, System Protection and values
//! other optimizers commonly change.
//!
//! Pure rules over `probe::winhealth::WinHealth`. A reading that failed is
//! "Unable to verify", never healthy. The optimizer values are only
//! reported: Warden explains them and offers no fix here.

// Integrated into `findings::build` separately; until then only the tests use it.

use super::{Area, Confidence, Finding, Fix, Origin, Severity};
use crate::probe::events::DAYS;
use crate::probe::winhealth::{
    BootOptions, CoreService, RestoreEvent, RestoreEventKind, ServiceFailure, SystemProtection, UpdateResult,
    WinHealth, CORE_SERVICES, RESTORE_DAYS,
};
use crate::repair::{FilesResult, Saved, StoreHealth};

pub(crate) const UPDATE_TROUBLESHOOTER: &str =
    "https://support.microsoft.com/windows/windows-update-troubleshooter-19bc41ca-ad72-ae67-af3c-89ce169755dd";

const LOGGED: &str = "Recorded by Windows in the System event log.";
const REGISTRY: &str = "Read directly from the registry.";
const RECHECK: &str = "Warden reads the last 30 days each time. After a fix, the count should stop growing; older \
                       events drop out after 30 days.";
const REPORT_ONLY: &str = "Warden only reports this value and doesn't change it. If you didn't set it on purpose, \
                           the tool that set it usually has an option to undo it.";

/// Failures of one service before it's reported.
const SERVICE_REPEATS: usize = 3;
/// Most services reported (the worst first).
const SERVICE_FINDINGS: usize = 5;
/// Update failures (not followed by a successful install) before it's reported.
const UPDATE_REPEATS: usize = 2;

fn base(key: impl Into<String>, title: impl Into<String>, severity: Severity) -> Finding {
    let mut f = super::hardware::base_finding(key, Area::Windows, title, severity);
    f.origin = Origin::WindowsHealth;
    f.key = format!("win:{}", f.key.trim_start_matches("hw:"));
    f
}

fn unreadable(key: &str, title: &str, what: &str, err: &str) -> Finding {
    let mut f = base(key, title, Severity::UnableToVerify);
    f.found = format!("Warden couldn't read {what}, so it can't say whether it's fine.");
    f.evidence = vec![err.to_string()];
    f.why = "A reading that fails is shown as unknown rather than healthy.".into();
    f
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn dates<'a>(times: impl Iterator<Item = String> + 'a) -> String {
    let mut d: Vec<String> = times.collect();
    d.dedup();
    d.join(", ")
}

// ---------------------------------------------------------------------------
// Pending restart
// ---------------------------------------------------------------------------

fn pending_restart(r: &Result<crate::probe::winhealth::PendingRestart, String>) -> Option<Finding> {
    let p = match r {
        Ok(p) => p,
        Err(e) => return Some(unreadable("restart", "Pending restart", "whether a restart is pending", e)),
    };
    if !p.any() {
        return None;
    }
    let mut f = base("restart", "Restart pending", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = "Windows is waiting for a restart to finish installing or replacing something.".into();
    if p.component_servicing {
        f.evidence.push("Windows component servicing has changes waiting for a restart.".into());
    }
    if p.windows_update {
        f.evidence.push("Windows Update reports that a restart is required.".into());
    }
    if p.file_renames {
        f.evidence.push("Some files are queued to be replaced at the next restart (an installer or update).".into());
    }
    f.why = "Until the restart, an update or driver may be only partly in place. Some installers and updates \
             refuse to run until it's done."
        .into();
    f.todo = Some("Restart the PC when it suits you (not just shut down and start again with Fast Startup).".into());
    f.validation = Some("After the restart, the finding should be gone.".into());
    Some(f)
}

// ---------------------------------------------------------------------------
// Service failures
// ---------------------------------------------------------------------------

fn key_part(name: &str) -> String {
    name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect()
}

fn service_failures(r: &Result<Vec<ServiceFailure>, String>) -> Vec<Finding> {
    let all = match r {
        Ok(v) => v,
        Err(e) => return vec![unreadable("services", "Service failures", "the service failure history", e)],
    };
    // Group by name (case-insensitive), keeping first-seen order (newest first).
    let mut groups: Vec<(String, Vec<&ServiceFailure>)> = Vec::new();
    for s in all {
        match groups.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&s.service)) {
            Some((_, v)) => v.push(s),
            None => groups.push((s.service.clone(), vec![s])),
        }
    }
    groups.retain(|(_, v)| v.len() >= SERVICE_REPEATS);
    groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    groups
        .into_iter()
        .take(SERVICE_FINDINGS)
        .map(|(name, v)| {
            let n = v.len();
            let starts = v.iter().filter(|s| s.start_failure()).count();
            let stops = n - starts;
            // Stops alone can be a program updating itself; repeated failures to start can't.
            let sev = if starts >= SERVICE_REPEATS { Severity::NeedsAttention } else { Severity::Informational };
            let mut f = base(format!("service:{}", key_part(&name)), format!("Service failing: {name}"), sev);
            f.confidence = Some((Confidence::Confirmed, LOGGED));
            let mut what = Vec::new();
            if starts > 0 {
                what.push(format!("failed to start {}", plural(starts, "time", "times")));
            }
            if stops > 0 {
                what.push(format!("stopped unexpectedly {}", plural(stops, "time", "times")));
            }
            f.found = format!("The service \"{name}\" {} in the last {DAYS} days.", what.join(" and "));
            f.evidence = vec![format!("Dates: {}.", dates(v.iter().map(|s| s.date())))];
            if sev == Severity::Informational {
                f.evidence.push(
                    "It started normally each time; programs that update themselves often stop their own service, \
                     so this can be harmless."
                        .into(),
                );
            }
            f.why = "A service that keeps failing means the program or driver it belongs to isn't working as \
                     intended, and repeated restarts of it can cost a little processor time. Warden can't tell \
                     from the log why it fails."
                .into();
            f.todo = Some(format!(
                "Find out which program \"{name}\" belongs to (Services, or the program's own settings). Update \
                 or repair that program, or uninstall it if you no longer use it."
            ));
            f.validation = Some(RECHECK.into());
            f
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Windows Update failures
// ---------------------------------------------------------------------------

/// 0x80073D02: an app package couldn't be updated because the app was running.
/// Windows retries it later, so it isn't a sign of a Windows Update problem.
const APP_IN_USE: &str = "0x80073d02";

/// Failures not followed by a successful install of the same update, leaving
/// out "app in use" failures. Newest first.
fn unresolved_failures(results: &[UpdateResult]) -> Vec<&UpdateResult> {
    results
        .iter()
        .filter(|u| !u.installed)
        .filter(|u| !u.error.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(APP_IN_USE)))
        .filter(|u| !results.iter().any(|ok| ok.installed && ok.title == u.title && ok.time > u.time))
        .collect()
}

fn update_failures(r: &Result<Vec<UpdateResult>, String>) -> Option<Finding> {
    let all = match r {
        Ok(v) => v,
        Err(e) => return Some(unreadable("updates", "Windows Update", "the Windows Update history", e)),
    };
    let failed = unresolved_failures(all);
    if failed.len() < UPDATE_REPEATS {
        return None;
    }
    let mut f = base("updates", "Windows updates failing", Severity::NeedsAttention);
    f.confidence = Some((Confidence::Confirmed, LOGGED));
    let mut titles: Vec<&str> = failed.iter().map(|u| u.title.as_str()).collect();
    titles.sort();
    titles.dedup();
    f.found = format!(
        "Windows Update failed to install {}{} in the last {DAYS} days, and {} not installed since.",
        plural(titles.len(), "update", "updates"),
        if failed.len() == titles.len() { String::new() } else { format!(" ({} attempts)", failed.len()) },
        if titles.len() == 1 { "it was" } else { "they were" }
    );
    f.evidence = failed
        .iter()
        .take(10)
        .map(|u| match &u.error {
            Some(e) => format!("{}: {} (error {e}).", u.date(), u.title),
            None => format!("{}: {}.", u.date(), u.title),
        })
        .collect();
    f.why = "Updates that keep failing leave security fixes and driver updates uninstalled, and Windows keeps \
             retrying them in the background."
        .into();
    f.todo = Some(
        "Run Microsoft's Windows Update troubleshooter (Settings > System > Troubleshoot > Other troubleshooters), \
         and search Microsoft's site for the error code if it continues."
            .into(),
    );
    f.link = Some(UPDATE_TROUBLESHOOTER);
    f.validation = Some(
        "After the fix, the update installs and the finding goes away (an update that later installs isn't \
         counted)."
            .into(),
    );
    Some(f)
}

// ---------------------------------------------------------------------------
// System Protection
// ---------------------------------------------------------------------------

fn system_protection(r: &Result<SystemProtection, String>) -> Option<Finding> {
    let sp = match r {
        Ok(s) => s,
        Err(e) => {
            return Some(unreadable("restore", "System Protection", "whether System Protection is on", e));
        }
    };
    let raw = |name: &str, v: Option<u32>| format!("{name}: {}.", v.map_or("not set".to_string(), |v| v.to_string()));
    let evidence = vec![
        raw("RPSessionInterval", sp.rp_session_interval),
        raw("DisableSR", sp.disable_sr),
        raw("DisableSR (Group Policy)", sp.policy_disable_sr),
    ];
    match sp.enabled() {
        Some(true) => None,
        None => {
            let mut f = base("restore", "System Protection", Severity::UnableToVerify);
            f.found = "The registry doesn't say whether System Protection is on.".into();
            f.evidence = evidence;
            f.why = "Warden checks it so you know whether a restore point can be made before changes.".into();
            f.todo = Some("Check it in Windows: search for \"Create a restore point\".".into());
            Some(f)
        }
        Some(false) => {
            let mut f = base("restore", "System Protection is off", Severity::Informational);
            f.confidence = Some(if sp.by_policy() || sp.disable_sr == Some(1) {
                (Confidence::Confirmed, REGISTRY)
            } else {
                (Confidence::Likely, "Windows sets RPSessionInterval to 0 when protection is off on every drive.")
            });
            f.found = if sp.by_policy() {
                "System Protection (System Restore) is turned off by Group Policy.".into()
            } else {
                "System Protection (System Restore) appears to be off, so Windows isn't making restore points.".into()
            };
            f.evidence = evidence;
            f.why = "Restore points let you roll Windows settings and drivers back if a change goes wrong. Warden \
                     keeps its own backups of what it changes, so this only matters for other changes."
                .into();
            f.todo = Some(if sp.by_policy() {
                "If this PC isn't managed by an organization, the policy can be changed in the Group Policy editor \
                 (Computer Configuration > Administrative Templates > System > System Restore)."
                    .into()
            } else {
                "To turn it on: search for \"Create a restore point\", pick the system drive, Configure, Turn on \
                 system protection."
                    .into()
            });
            Some(f)
        }
    }
}

// ---------------------------------------------------------------------------
// Values other optimizers change
// ---------------------------------------------------------------------------

/// Effective processor time-slice behaviour of a Win32PrioritySeparation
/// value on a client edition of Windows: (long slices, fixed length,
/// foreground boost 1 to 3). Fixed-length slices get no foreground boost.
pub(crate) fn time_slices(v: u32) -> (bool, bool, u32) {
    let long = (v >> 4) & 3 == 1;
    let fixed = (v >> 2) & 3 == 2;
    let boost = match v & 3 {
        0 => 1,
        1 => 2,
        _ => 3,
    };
    (long, fixed, if fixed { 1 } else { boost })
}

/// Windows' client default (value 2): short, variable, 3 times.
const DEFAULT_SLICES: (bool, bool, u32) = (false, false, 3);

fn describe_slices((long, fixed, boost): (bool, bool, u32)) -> String {
    let len = if long { "long" } else { "short" };
    if fixed {
        format!("{len}, fixed-length processor time slices, with no extra time for the program in front")
    } else if boost == 1 {
        format!("{len}, variable-length processor time slices, with no extra time for the program in front")
    } else {
        format!("{len}, variable-length processor time slices, with the program in front getting {boost} times as long")
    }
}

fn priority_separation(r: &crate::probe::winhealth::RegDword) -> Option<Finding> {
    let v = match r {
        Ok(None) => return None,
        Ok(Some(v)) => *v,
        Err(e) => {
            return Some(unreadable(
                "priority_separation",
                "Processor scheduling (Win32PrioritySeparation)",
                "Win32PrioritySeparation",
                e,
            ))
        }
    };
    let slices = time_slices(v);
    if slices == DEFAULT_SLICES {
        return None;
    }
    let mut f = base("priority_separation", "Processor scheduling changed", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!("Win32PrioritySeparation is {v} (0x{v:X}), which gives {}.", describe_slices(slices));
    f.evidence = vec![format!(
        "Windows' default is 2, which gives {}. The \"Programs\" choice in Windows' Performance Options (38, \
         0x26) behaves the same.",
        describe_slices(DEFAULT_SLICES)
    )];
    if v == 0x18 {
        f.evidence.push("24 (0x18) is what the \"Background services\" choice in Performance Options sets.".into());
    }
    f.why = "This value controls how Windows shares processor time between programs. Optimiser tools often change \
             it; there's no measured evidence that a non-default value helps games, and results differ by PC."
        .into();
    if slices.0 {
        // 0.8.4: long slices are the server setting; Warden can put back
        // Windows' default (Revert restores this value).
        f.evidence.push(
            "One test (Fortnite, Core i5-10400F, Windows 10, 5 runs per value, published by a seller of tuning \
             services) measured long time slices about 3% slower than short ones; no value beat Windows' default."
                .into(),
        );
        f.todo = Some(
            "Warden can put back Windows' default (2). Keep it if you chose \"Background services\" on purpose. \
             Windows' own setting is in System > About > Advanced system settings > Performance Settings > \
             Advanced (\"Programs\")."
                .into(),
        );
        f.fix = Some(Fix::Tweak(crate::corrections::PRIORITY_DEFAULT));
    } else {
        f.todo = Some(format!(
            "{REPORT_ONLY} Windows' own setting is in System > About > Advanced system settings > Performance \
             Settings > Advanced (\"Programs\" restores the default behaviour)."
        ));
    }
    Some(f)
}

// ---------------------------------------------------------------------------
// AFD FastSendDatagramThreshold (0.8.4)
// ---------------------------------------------------------------------------

fn fast_send_datagram(r: &crate::probe::winhealth::RegDword) -> Option<Finding> {
    // Not set (Windows' default) or unreadable: nothing to say. The key is
    // readable without admin, so a failure is rare and not worth a row.
    let v = (*r.as_ref().ok()?)?;
    if v == 1024 {
        return None;
    }
    let mut f = base("fast_send_datagram", "Datagram send threshold changed", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!("FastSendDatagramThreshold is {v}. Windows' default is 1024 (the value not set).");
    f.evidence =
        vec!["Microsoft: the default \"was found by testing to be the best overall value\" and changing it \"is not \
         generally recommended\"."
            .into()];
    f.why = "Optimizer tools set this (often to 64000) for \"hit registration\". Game packets are usually well \
             under 1024 bytes, so they already take Windows' fast path, and no measurement shows a higher value \
             helping games."
        .into();
    f.todo = Some(
        "Warden can put back Windows' default (needs a restart). Keep it if you set it for a virtual machine \
         (VMware advises 1500 for large UDP transfers)."
            .into(),
    );
    f.fix = Some(Fix::Tweak(crate::corrections::DATAGRAM_DEFAULT));
    Some(f)
}

/// Effective MMCSS reserve for a SystemResponsiveness value, per Microsoft's
/// MMCSS page: values below 10 or above 100 are treated as 20, others round
/// down to a multiple of 10. 100 turns MMCSS off (handled by the caller).
/// https://learn.microsoft.com/en-us/windows/win32/procthread/multimedia-class-scheduler-service
pub(crate) fn responsiveness_percent(v: u32) -> u32 {
    if !(10..=100).contains(&v) {
        20
    } else {
        v / 10 * 10
    }
}

fn system_responsiveness(r: &crate::probe::winhealth::RegDword) -> Option<Finding> {
    let v = match r {
        Ok(None) => return None,
        Ok(Some(v)) => *v,
        Err(e) => {
            return Some(unreadable(
                "system_responsiveness",
                "Multimedia scheduling (SystemResponsiveness)",
                "SystemResponsiveness",
                e,
            ))
        }
    };
    let mut f = base("system_responsiveness", "Multimedia scheduling changed", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    if v == 100 {
        f.found = "SystemResponsiveness is 100, which turns off Windows' multimedia scheduler (MMCSS), so audio \
                   and games that ask it for priority don't get it."
            .into();
    } else {
        let pct = responsiveness_percent(v);
        if pct == 20 {
            return None;
        }
        f.found = format!(
            "SystemResponsiveness is {v}, so Windows' multimedia scheduler keeps {pct}% of processor time for \
             background tasks instead of 20%."
        );
    }
    f.evidence =
        vec!["Microsoft's MMCSS documentation: values below 10 or above 100 are treated as 20, and others are \
                         rounded down to a multiple of 10."
            .into()];
    if v == 10 {
        f.evidence
            .push("An older version of Warden also set this to 10 with its multimedia setting (since retired).".into());
    }
    f.why = "This only affects programs that register with the Multimedia Class Scheduler (audio and some games). \
             Optimiser tools often lower it; there's no measured evidence that this helps games."
        .into();
    f.todo = Some(REPORT_ONLY.into());
    Some(f)
}

fn global_timer_resolution(r: &crate::probe::winhealth::RegDword) -> Option<Finding> {
    let v = match r {
        Ok(None) | Ok(Some(0)) => return None,
        Ok(Some(v)) => *v,
        Err(e) => {
            return Some(unreadable(
                "timer_resolution",
                "Timer resolution (GlobalTimerResolutionRequests)",
                "GlobalTimerResolutionRequests",
                e,
            ))
        }
    };
    let mut f = base("timer_resolution", "Global timer resolution turned on", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!(
        "GlobalTimerResolutionRequests is {v}, so a program asking for a finer timer changes it for the whole PC, as \
         Windows did before Windows 10 version 2004."
    );
    f.evidence = vec!["Windows' default is the value not set: each program's request applies to that program.".into()];
    f.why = "Tools set this so that timer tools keep working across programs. A finer timer for every program can \
             raise power use, and there's no measured evidence that it helps games on its own."
        .into();
    f.todo = Some(REPORT_ONLY.into());
    Some(f)
}

fn boot_options(r: &Result<BootOptions, String>) -> Vec<Finding> {
    // Without admin the boot options aren't read; that's expected and not reported.
    let Ok(b) = r.as_ref() else { return Vec::new() };
    let mut out = Vec::new();
    if b.use_platform_clock == Some(true) {
        let mut f = base("platform_clock", "Platform clock forced", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Confirmed, "Read from the boot configuration."));
        f.found = "The boot option useplatformclock is on, forcing Windows to use the platform timer (HPET).".into();
        f.why = "Forcing the platform timer makes reading the time much slower (Microsoft: about 0.8-1.0 \
                 microseconds per read against about 30 nanoseconds for the processor's own timer), which is \
                 measured to lower frame rates. Microsoft documents it for debugging only; Windows' default is to \
                 leave it off."
            .into();
        f.todo = Some(REPORT_ONLY.into());
        out.push(f);
    }
    if b.use_platform_tick == Some(true) {
        let mut f = base("platform_tick", "Platform tick forced", Severity::PotentialImprovement);
        f.confidence = Some((Confidence::Confirmed, "Read from the boot configuration."));
        f.found = "The boot option useplatformtick is on, forcing Windows' clock tick onto the platform timer.".into();
        f.why = "Microsoft documents useplatformtick for debugging only. No test has shown it helping games; one \
                 controlled test measured about 5% lower frame rates with it on (one PC, repeated on two boots). \
                 Windows' default is to leave it off."
            .into();
        f.todo = Some(REPORT_ONLY.into());
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------------------
// Core services disabled
// ---------------------------------------------------------------------------

fn disabled_services(r: &Result<Vec<&'static str>, String>) -> Vec<Finding> {
    let names = match r {
        Ok(v) => v,
        Err(e) => return vec![unreadable("services_disabled", "Core Windows services", "the service settings", e)],
    };
    let pick = |gaming: bool| -> Vec<&CoreService> {
        CORE_SERVICES.iter().filter(|s| s.gaming == gaming && names.contains(&s.name)).collect()
    };
    let mut out = Vec::new();
    for (gaming, list) in [(false, pick(false)), (true, pick(true))] {
        if list.is_empty() {
            continue;
        }
        let (key, title, sev) = if gaming {
            ("xbox_services_disabled", "Xbox services disabled", Severity::Informational)
        } else {
            ("services_disabled", "Core Windows services disabled", Severity::NeedsAttention)
        };
        let mut f = base(key, title, sev);
        f.confidence = Some((Confidence::Confirmed, REGISTRY));
        let labels: Vec<&str> = list.iter().map(|s| s.label).collect();
        f.found = format!("Set to Disabled: {}.", labels.join(", "));
        f.evidence =
            list.iter().map(|s| format!("{} ({}): while it's disabled, {}.", s.label, s.name, s.breaks)).collect();
        f.why = if gaming {
            "Only Xbox app and Game Pass features depend on these. Disabling them doesn't make other games faster."
        } else {
            "Optimiser tools sometimes disable these to save memory or processor time. The saving is tiny, and \
             Windows features that depend on them stop working."
        }
        .into();
        let usual: Vec<String> = list.iter().map(|s| format!("{}: {}", s.label, s.usual)).collect();
        f.todo = Some(format!(
            "Open Services (press Windows+R, type services.msc), open each one and set Startup type back to Windows' \
             usual setting, then restart. {}. Warden doesn't change services itself.",
            usual.join("; ")
        ));
        f.validation = Some(RECHECK.into());
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------------------
// System file checks (results of checks the user ran in Warden)
// ---------------------------------------------------------------------------

fn checked_on(at: u64) -> String {
    format!("Checked {}.", crate::history::format_local_unix(at))
}

fn system_files(s: &Saved) -> Vec<Finding> {
    let mut out = Vec::new();
    if let Some(r) = &s.store {
        let found = match r.state {
            Some(StoreHealth::Repairable) => Some((
                "Windows reports damage in its component store (the copies Windows repairs itself from). It can be \
                 repaired.",
                "A damaged component store can make updates fail and stops Windows repairing its own files.",
            )),
            Some(StoreHealth::NonRepairable) => Some((
                "Windows reports damage in its component store that it can't repair itself.",
                "Updates and file repairs that depend on the component store can keep failing until Windows is \
                 repaired in place.",
            )),
            _ => None,
        };
        if let Some((found, why)) = found {
            let mut f = base("component_store", "Windows component store damaged", Severity::NeedsAttention);
            f.confidence = Some((Confidence::Confirmed, "Reported by Windows (Repair-WindowsImage)."));
            f.found = found.into();
            f.evidence = vec![checked_on(r.at)];
            f.why = why.into();
            f.todo = Some(match crate::repair::advice(s) {
                Some(a) => a.to_string(),
                None => "Open System > Windows health and run the repair. \
                 Warden asks before it changes anything."
                    .into(),
            });
            f.fix = Some(Fix::Open("windows"));
            f.link = Some(IN_PLACE_REPAIR);
            f.validation = Some("Run the component store check again afterwards.".into());
            out.push(f);
        }
    }
    if let Some(r) = &s.files {
        let (title, sev, found) = match r.result {
            Some(FilesResult::Violations) => (
                "Damaged Windows system files",
                Severity::NeedsAttention,
                "The system file check found protected Windows files that don't match their good copies.",
            ),
            Some(FilesResult::NotRepaired) => (
                "Damaged Windows system files",
                Severity::NeedsAttention,
                "The file repair found damaged Windows files it couldn't fix.",
            ),
            Some(FilesResult::RestartFirst) => (
                "Windows repair waiting for a restart",
                Severity::Informational,
                "The system file check couldn't run because another repair is waiting for a restart.",
            ),
            Some(FilesResult::Unknown) => (
                "System file check result",
                Severity::Informational,
                "The system file check finished, but Warden can only read its result in English. Windows' message \
                 is below.",
            ),
            _ => return out,
        };
        let mut f = base("system_files", title, sev);
        f.confidence = Some((Confidence::Confirmed, "Reported by Windows (sfc)."));
        f.found = found.into();
        f.evidence = vec![checked_on(r.at)];
        if !r.message.trim().is_empty() {
            f.evidence.push(format!("Windows: {}", r.message.lines().last().unwrap_or("").trim()));
        }
        f.why = "Damaged system files can cause crashes, failed updates and features that don't work.".into();
        f.todo = Some(match crate::repair::advice(s) {
            Some(a) => a.to_string(),
            None => "Open System > Windows health and run the repair it offers. \
             Warden asks before it changes anything."
                .into(),
        });
        f.fix = Some(Fix::Open("windows"));
        out.push(f);
    }
    out
}

const IN_PLACE_REPAIR: &str =
    "https://support.microsoft.com/windows/recovery-options-in-windows-31ce2444-7de3-818c-d626-e3b5a3b8e1e8";

// ---------------------------------------------------------------------------
// Restore points
// ---------------------------------------------------------------------------

/// Days after which the latest restore point is called old.
const RESTORE_OLD_DAYS: u64 = 30;

fn restore_points(h: &WinHealth) -> Option<Finding> {
    let on = h.system_protection.as_ref().ok().and_then(SystemProtection::enabled);
    if on != Some(true) {
        return None; // "System Protection is off" (or unknown) is its own finding.
    }
    // Existing points (admin) beat creation events.
    let (latest, confirmed) = match &h.restore_points {
        Ok(points) => (points.iter().filter_map(|p| crate::history::unix_from_iso_utc(&p.created)).max(), true),
        Err(_) => match &h.restore_events {
            Ok(ev) => (
                ev.iter()
                    .filter(|e| matches!(e.kind, RestoreEventKind::Created | RestoreEventKind::Scheduled))
                    .filter_map(RestoreEvent::unix)
                    .max(),
                false,
            ),
            Err(e) => {
                return Some(unreadable("restore_points", "Restore points", "the restore point history", e));
            }
        },
    };
    let mut f = base("restore_points", "Restore points", Severity::Informational);
    f.confidence = Some(if confirmed {
        (Confidence::Confirmed, "Restore points listed by Windows.")
    } else {
        (Confidence::Likely, "From the event log, which records creation but not later deletion.")
    });
    match latest {
        None if confirmed => {
            f.title = "No restore points".into();
            f.found = "System Protection is on, but there are no restore points.".into();
        }
        None => {
            f.title = "No recent restore point".into();
            f.found = format!(
                "System Protection is on, but the event log shows no restore point created in the last \
                 {RESTORE_DAYS} days."
            );
        }
        Some(t) => {
            let days = h.read_at.saturating_sub(t) / 86_400;
            if days <= RESTORE_OLD_DAYS {
                return None;
            }
            f.title = "Restore point is old".into();
            f.found = format!("The latest restore point is {days} days old.");
            f.evidence.push(format!("Created {}.", crate::history::format_local_unix(t)));
        }
    }
    if !confirmed {
        f.evidence.push(
            "Windows deletes old restore points when it needs the space, so a point in the log may no longer exist."
                .into(),
        );
    }
    f.why = "A restore point lets you undo a bad driver or update from Windows' recovery options.".into();
    f.todo = Some(
        "Create one from System > Windows health (Warden asks first), or let Windows \
         make one at its next update."
            .into(),
    );
    f.fix = Some(Fix::Open("windows"));
    Some(f)
}

/// All Windows health findings.
pub(crate) fn evaluate(h: &WinHealth) -> Vec<Finding> {
    let mut out = Vec::new();
    out.extend(pending_restart(&h.pending_restart));
    out.extend(service_failures(&h.service_failures));
    out.extend(update_failures(&h.updates));
    out.extend(system_protection(&h.system_protection));
    out.extend(priority_separation(&h.priority_separation));
    out.extend(system_responsiveness(&h.system_responsiveness));
    out.extend(global_timer_resolution(&h.global_timer_resolution));
    out.extend(fast_send_datagram(&h.fast_send_datagram));
    out.extend(disabled_services(&h.disabled_services));
    out.extend(system_files(&h.checks));
    out.extend(restore_points(h));
    out.extend(boot_options(&h.boot_options));
    let serious = out.iter().any(|f| matches!(f.severity, Severity::NeedsAttention | Severity::Critical));
    if !serious && h.service_failures.is_ok() && h.updates.is_ok() {
        let mut f = base("ok", "Windows health", Severity::Healthy);
        f.found = format!(
            "Nothing in Windows' own logs needs attention: no service keeps failing to start and no update keeps \
             failing (last {DAYS} days)."
        );
        f.why = "Repeated service or update failures usually point to a damaged program or Windows component.".into();
        out.push(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::winhealth::{PendingRestart, BOOT_OPTIONS_NEED_ADMIN, RESTORE_POINTS_NEED_ADMIN};
    use crate::repair::{FilesRecord, StoreRecord};

    /// 2027-01-15 08:00 UTC.
    const NOW: u64 = 1_800_000_000;

    fn rp_event(kind: RestoreEventKind, d: &str, time: &str) -> RestoreEvent {
        RestoreEvent { kind, description: d.into(), time: time.into() }
    }

    #[test]
    fn restore_point_age() {
        let mut h = healthy();
        assert!(find(&evaluate(&h), "win:restore_points").is_none(), "5 days old is fine");
        h.restore_events = Ok(vec![rp_event(RestoreEventKind::Scheduled, "", "2026-11-01T00:00:00Z")]);
        let f = find(&evaluate(&h), "win:restore_points").unwrap().clone();
        assert_eq!((f.severity, f.title.as_str()), (Severity::Informational, "Restore point is old"));
        assert!(f.found.contains("75 days"), "{}", f.found);
        assert_eq!(f.confidence.unwrap().0, Confidence::Likely);
        // Skipped requests aren't restore points.
        h.restore_events = Ok(vec![rp_event(RestoreEventKind::Skipped, "Warden: x", "2027-01-14T00:00:00Z")]);
        assert_eq!(find(&evaluate(&h), "win:restore_points").unwrap().title, "No recent restore point");
        // Admin list wins over events, and is Confirmed.
        h.restore_points = Ok(vec![]);
        let f = find(&evaluate(&h), "win:restore_points").unwrap().clone();
        assert_eq!((f.title.as_str(), f.confidence.unwrap().0), ("No restore points", Confidence::Confirmed));
        // System Protection off: only that finding speaks.
        h.system_protection = Ok(SystemProtection { rp_session_interval: Some(0), ..Default::default() });
        assert!(find(&evaluate(&h), "win:restore_points").is_none());
    }

    #[test]
    fn check_results_become_findings() {
        let mut h = healthy();
        h.checks.store = Some(StoreRecord { at: NOW, state: Some(StoreHealth::Healthy), ..Default::default() });
        h.checks.files = Some(FilesRecord { at: NOW, result: Some(FilesResult::Clean), ..Default::default() });
        assert!(problems(evaluate(&h)).is_empty());
        h.checks.files = Some(FilesRecord {
            at: NOW,
            result: Some(FilesResult::Violations),
            message: "Windows Resource Protection found integrity violations.".into(),
            ..Default::default()
        });
        let out = evaluate(&h);
        let f = find(&out, "win:system_files").unwrap();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert_eq!(f.fix, Some(Fix::Open("windows")));
        assert!(f.evidence.iter().any(|e| e.contains("integrity violations")));
        assert!(find(&out, "win:ok").is_none());
        h.checks.store = Some(StoreRecord { at: NOW, state: Some(StoreHealth::NonRepairable), ..Default::default() });
        let f = find(&evaluate(&h), "win:component_store").unwrap().clone();
        assert!(f.todo.unwrap().contains("in-place"));
        h.checks.files = Some(FilesRecord { at: NOW, result: Some(FilesResult::Unknown), ..Default::default() });
        h.checks.store = None;
        assert_eq!(find(&evaluate(&h), "win:system_files").unwrap().severity, Severity::Informational);
    }

    fn healthy() -> WinHealth {
        WinHealth {
            pending_restart: Ok(PendingRestart::default()),
            service_failures: Ok(Vec::new()),
            updates: Ok(Vec::new()),
            system_protection: Ok(SystemProtection { rp_session_interval: Some(1), ..Default::default() }),
            priority_separation: Ok(Some(2)),
            system_responsiveness: Ok(Some(20)),
            global_timer_resolution: Ok(None),
            fast_send_datagram: Ok(None),
            disabled_services: Ok(Vec::new()),
            restore_events: Ok(vec![rp_event(
                RestoreEventKind::Created,
                "Installed Something",
                "2027-01-10T00:00:00.0000000Z",
            )]),
            restore_points: Err(RESTORE_POINTS_NEED_ADMIN.into()),
            checks: Saved::default(),
            read_at: NOW,
            boot_options: Err(BOOT_OPTIONS_NEED_ADMIN.into()),
        }
    }

    /// Everything but the Healthy summary.
    fn problems(out: Vec<Finding>) -> Vec<Finding> {
        out.into_iter().filter(|f| f.key != "win:ok").collect()
    }

    fn find<'a>(out: &'a [Finding], key: &str) -> Option<&'a Finding> {
        out.iter().find(|f| f.key == key)
    }

    fn svc(name: &str, id: u32, date: &str) -> ServiceFailure {
        ServiceFailure { service: name.into(), id, time: format!("{date}T12:00:00Z") }
    }

    fn upd(title: &str, installed: bool, date: &str) -> UpdateResult {
        UpdateResult {
            title: title.into(),
            installed,
            error: (!installed).then(|| "0x80070643".into()),
            time: format!("{date}T12:00:00Z"),
        }
    }

    #[test]
    fn healthy_pc_has_only_the_summary() {
        let only_ok =
            |out: &[Finding]| out.len() == 1 && out[0].key == "win:ok" && out[0].severity == Severity::Healthy;
        let out = evaluate(&healthy());
        assert!(only_ok(&out), "{out:?}");
        let mut h = healthy();
        h.priority_separation = Ok(Some(0x26));
        h.system_responsiveness = Ok(None);
        h.global_timer_resolution = Ok(Some(0));
        assert!(only_ok(&evaluate(&h)), "Windows' own Programs choice and unset values are defaults");
    }

    #[test]
    fn failed_reads_are_unable_to_verify() {
        let e = "access denied".to_string();
        let h = WinHealth {
            pending_restart: Err(e.clone()),
            service_failures: Err(e.clone()),
            updates: Err(e.clone()),
            system_protection: Err(e.clone()),
            priority_separation: Err(e.clone()),
            system_responsiveness: Err(e.clone()),
            global_timer_resolution: Err(e.clone()),
            fast_send_datagram: Err(e.clone()),
            disabled_services: Err(e.clone()),
            restore_events: Err(e.clone()),
            restore_points: Err(e.clone()),
            checks: Saved::default(),
            read_at: NOW,
            boot_options: Err(BOOT_OPTIONS_NEED_ADMIN.into()),
        };
        let out = evaluate(&h);
        assert_eq!(out.len(), 8, "boot options without admin aren't reported");
        for f in &out {
            assert_eq!(f.severity, Severity::UnableToVerify, "{}", f.key);
            assert!(f.confidence.is_none());
            assert!(f.key.starts_with("win:"));
            assert_eq!(f.area, Area::Windows);
        }
    }

    #[test]
    fn pending_restart_is_informational() {
        let mut h = healthy();
        h.pending_restart = Ok(PendingRestart { component_servicing: false, windows_update: true, file_renames: true });
        let out = evaluate(&h);
        let f = find(&out, "win:restart").unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert_eq!(f.evidence.len(), 2);
        assert!(f.evidence[0].contains("Windows Update"));
    }

    #[test]
    fn repeated_service_failures_are_named() {
        let mut h = healthy();
        h.service_failures = Ok(vec![
            svc("Contoso Updater", 7031, "2026-12-05"),
            svc("contoso updater", 7034, "2026-12-03"),
            svc("Contoso Updater", 7000, "2026-11-20"),
            svc("Fabrikam Helper", 7000, "2026-12-01"),
            svc("Fabrikam Helper", 7001, "2026-11-30"),
        ]);
        let out = evaluate(&h);
        assert!(find(&out, "win:service:fabrikam_helper").is_none(), "two failures aren't reported: {out:?}");
        let f = find(&out, "win:service:contoso_updater").unwrap();
        // Mostly unexpected stops: possibly a program updating itself, so Informational.
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.evidence.iter().any(|e| e.contains("can be harmless")));
        assert!(find(&out, "win:ok").is_some(), "nothing serious: the summary stays");
        // Three failures to start: that's a real problem.
        let mut h2 = healthy();
        h2.service_failures =
            Ok((0..3).map(|i| svc("Fabrikam Helper", 7000, &format!("2026-12-0{}", i + 1))).collect());
        let o2 = evaluate(&h2);
        assert_eq!(find(&o2, "win:service:fabrikam_helper").unwrap().severity, Severity::NeedsAttention);
        assert!(find(&o2, "win:ok").is_none());
        assert_eq!(f.confidence.unwrap().0, Confidence::Confirmed);
        assert!(f.found.contains("\"Contoso Updater\""), "{}", f.found);
        assert!(f.found.contains("failed to start 1 time") && f.found.contains("stopped unexpectedly 2 times"));
        assert!(f.evidence[0].starts_with("Dates: 2026-1"), "{:?}", f.evidence);
    }

    #[test]
    fn update_failures_need_two_unresolved() {
        let mut h = healthy();
        // Failed once, then installed: not counted.
        h.updates = Ok(vec![
            upd("Defender update KB2267602", true, "2026-12-04"),
            upd("Defender update KB2267602", false, "2026-12-03"),
            upd("Cumulative update KB5099999", false, "2026-12-02"),
        ]);
        assert!(problems(evaluate(&h)).is_empty(), "one unresolved failure isn't reported");

        // "App in use" failures of Store apps (seen on the dev PC) aren't counted.
        let in_use = |t: &str| UpdateResult { error: Some("0x80073D02".into()), ..upd(t, false, "2026-12-07") };
        h.updates = Ok(vec![in_use("9MV0B5HZVK9Z-Microsoft.GamingApp"), in_use("9WZDNCRFJBMP-MICROSOFT.WINDOWSSTORE")]);
        assert!(problems(evaluate(&h)).is_empty());

        h.updates = Ok(vec![
            upd("Cumulative update KB5099999", false, "2026-12-06"),
            upd("Cumulative update KB5099999", true, "2026-12-01"),
            upd("Cumulative update KB5099999", false, "2026-11-30"),
            upd("Cumulative update KB5099999", false, "2026-12-02"),
        ]);
        let out = evaluate(&h);
        let f = find(&out, "win:updates").unwrap();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert_eq!(f.link, Some(UPDATE_TROUBLESHOOTER));
        assert!(f.found.contains("1 update (2 attempts)"), "{}", f.found);
        assert!(f.evidence[0].contains("error 0x80070643"));
    }

    #[test]
    fn system_protection_off_unknown_and_policy() {
        let mut h = healthy();
        h.system_protection = Ok(SystemProtection { rp_session_interval: Some(0), ..Default::default() });
        let out = evaluate(&h);
        let f = find(&out, "win:restore").unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert_eq!(f.confidence.unwrap().0, Confidence::Likely);

        h.system_protection = Ok(SystemProtection { policy_disable_sr: Some(1), ..Default::default() });
        let out = evaluate(&h);
        let f = find(&out, "win:restore").unwrap();
        assert!(f.found.contains("Group Policy"));
        assert_eq!(f.confidence.unwrap().0, Confidence::Confirmed);

        h.system_protection = Ok(SystemProtection::default());
        assert_eq!(find(&evaluate(&h), "win:restore").unwrap().severity, Severity::UnableToVerify);
    }

    #[test]
    fn time_slice_decoding() {
        assert_eq!(time_slices(2), DEFAULT_SLICES);
        assert_eq!(time_slices(0x26), DEFAULT_SLICES);
        assert_eq!(time_slices(0), (false, false, 1));
        assert_eq!(time_slices(0x18), (true, true, 1));
        assert_eq!(time_slices(0x2A), (false, true, 1), "fixed slices have no boost");
        assert_eq!(time_slices(0x16), (true, false, 3));
    }

    #[test]
    fn non_default_optimizer_values_are_reported_only() {
        let mut h = healthy();
        // Short, fixed slices: not the default, but not the server setting either.
        h.priority_separation = Ok(Some(0x2A));
        h.system_responsiveness = Ok(Some(10));
        h.global_timer_resolution = Ok(Some(1));
        let out = problems(evaluate(&h));
        assert_eq!(out.len(), 3);
        for f in &out {
            assert_eq!(f.severity, Severity::Informational, "{}", f.key);
            assert!(f.fix.is_none());
            assert!(f.todo.as_deref().unwrap().contains("only reports"), "{}", f.key);
        }
        let s = find(&out, "win:system_responsiveness").unwrap();
        assert!(s.found.contains("10%"), "{}", s.found);
        assert!(s.evidence.iter().any(|e| e.contains("older version of Warden")));
        assert!(find(&out, "win:timer_resolution").unwrap().found.contains("whole PC"));
    }

    /// 0.8.4: long time slices and a changed datagram threshold get Warden's
    /// put-back-the-default correction (Revert restores the earlier value).
    #[test]
    fn server_slices_and_datagram_threshold_offer_the_default() {
        let mut h = healthy();
        h.priority_separation = Ok(Some(0x18));
        let out = problems(evaluate(&h));
        let p = find(&out, "win:priority_separation").unwrap();
        assert_eq!(p.severity, Severity::Informational);
        assert!(p.found.contains("24 (0x18)") && p.found.contains("long, fixed-length"), "{}", p.found);
        assert!(p.evidence.iter().any(|e| e.contains("Background services")));
        assert_eq!(p.fix, Some(Fix::Tweak(crate::corrections::PRIORITY_DEFAULT)));
        assert_eq!(crate::corrections::finding_key(crate::corrections::PRIORITY_DEFAULT), Some("priority_separation"));
        // Long, variable slices too (0x16).
        h.priority_separation = Ok(Some(0x16));
        assert!(find(&evaluate(&h), "win:priority_separation").unwrap().fix.is_some());

        let mut h = healthy();
        assert!(find(&evaluate(&h), "win:fast_send_datagram").is_none(), "not set");
        h.fast_send_datagram = Ok(Some(1024));
        assert!(find(&evaluate(&h), "win:fast_send_datagram").is_none(), "the default, written out");
        h.fast_send_datagram = Err("denied".into());
        assert!(find(&evaluate(&h), "win:fast_send_datagram").is_none(), "unreadable isn't reported");
        h.fast_send_datagram = Ok(Some(64000));
        let all = evaluate(&h);
        let f = find(&all, "win:fast_send_datagram").unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.contains("64000"));
        assert_eq!(f.fix, Some(Fix::Tweak(crate::corrections::DATAGRAM_DEFAULT)));
        assert_eq!(crate::corrections::finding_key(crate::corrections::DATAGRAM_DEFAULT), Some("fast_send_datagram"));
    }

    #[test]
    fn responsiveness_rounding() {
        // Microsoft: below 10 and above 100 count as 20; others round down.
        assert_eq!(responsiveness_percent(0), 20);
        assert_eq!(responsiveness_percent(9), 20);
        assert_eq!(responsiveness_percent(10), 10);
        assert_eq!(responsiveness_percent(19), 10);
        assert_eq!(responsiveness_percent(20), 20);
        assert_eq!(responsiveness_percent(250), 20);
        let mut h = healthy();
        for same in [0, 5, 25, 250] {
            h.system_responsiveness = Ok(Some(same));
            assert!(problems(evaluate(&h)).is_empty(), "{same} behaves as the default 20");
        }
        h.system_responsiveness = Ok(Some(14));
        assert!(find(&evaluate(&h), "win:system_responsiveness").unwrap().found.contains("10%"));
        h.system_responsiveness = Ok(Some(100));
        assert!(find(&evaluate(&h), "win:system_responsiveness").unwrap().found.contains("turns off"));
    }

    #[test]
    fn disabled_core_services() {
        let mut h = healthy();
        h.disabled_services = Ok(vec!["wuauserv", "XblAuthManager", "Audiosrv"]);
        let out = evaluate(&h);
        let core = find(&out, "win:services_disabled").unwrap();
        assert_eq!(core.severity, Severity::NeedsAttention);
        assert!(core.found.contains("Windows Update") && core.found.contains("Windows Audio"), "{}", core.found);
        assert!(!core.found.contains("Xbox"));
        assert!(core.todo.as_ref().unwrap().contains("Windows Update: Manual"));
        assert!(core.fix.is_none(), "guided only");
        let xbox = find(&out, "win:xbox_services_disabled").unwrap();
        assert_eq!(xbox.severity, Severity::Informational);
        assert!(find(&out, "win:ok").is_none());
        h.disabled_services = Ok(vec!["XboxGipSvc"]);
        let out = evaluate(&h);
        assert!(find(&out, "win:services_disabled").is_none());
        assert!(find(&out, "win:ok").is_some(), "Xbox only: nothing serious");
        h.disabled_services = Err("access denied".into());
        assert_eq!(find(&evaluate(&h), "win:services_disabled").unwrap().severity, Severity::UnableToVerify);
    }

    #[test]
    fn core_service_list_is_fixed_and_has_no_third_party_services() {
        for s in CORE_SERVICES {
            let n = s.name.to_ascii_lowercase();
            assert!(
                !["vgc", "vgk", "easyanticheat", "beservice", "faceit", "steam"].iter().any(|x| n.contains(x)),
                "{n}"
            );
        }
        assert_eq!(CORE_SERVICES.len(), 14);
    }

    #[test]
    fn platform_clock_when_readable() {
        let mut h = healthy();
        h.boot_options = Ok(BootOptions { use_platform_clock: Some(true), ..Default::default() });
        assert_eq!(find(&evaluate(&h), "win:platform_clock").unwrap().severity, Severity::NeedsAttention);
        assert!(find(&evaluate(&h), "win:platform_tick").is_none());
        h.boot_options = Ok(BootOptions { use_platform_tick: Some(true), ..Default::default() });
        assert_eq!(find(&evaluate(&h), "win:platform_tick").unwrap().severity, Severity::PotentialImprovement);
        h.boot_options = Ok(BootOptions { use_platform_tick: Some(false), ..Default::default() });
        assert!(find(&evaluate(&h), "win:platform_tick").is_none());
        h.boot_options = Ok(BootOptions::default());
        assert!(problems(evaluate(&h)).is_empty());
    }

    #[test]
    fn reads_this_pc() {
        let h = WinHealth::read();
        for f in problems(evaluate(&h)) {
            println!("{} [{:?}] {}: {} {:?}", f.key, f.severity, f.title, f.found, f.evidence);
        }
    }
}
