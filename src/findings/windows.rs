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
    CoreService, RestoreEvent, RestoreEventKind, ServiceFailure, SystemProtection, Uac, UpdateHold, UpdateResult,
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
                what.push(format!("failed to start {}", crate::util::count(starts, "time", "times")));
            }
            if stops > 0 {
                what.push(format!("stopped unexpectedly {}", crate::util::count(stops, "time", "times")));
            }
            f.found = format!("The service \"{name}\" {} in the last {DAYS} days.", what.join(" and "));
            f.evidence = vec![format!("Dates: {}.", dates(v.iter().map(|s| s.date())))];
            if sev == Severity::Informational {
                f.evidence.push(
                    if starts == 0 {
                        "It started normally each time; programs that update themselves often stop their own \
                         service, so this can be harmless."
                    } else {
                        "Programs that update themselves often stop their own service, so this can be harmless."
                    }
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

/// Failures not followed by a successful install of the same update or one
/// that includes it, leaving out "app in use" failures. Newest first.
fn unresolved_failures(results: &[UpdateResult]) -> Vec<&UpdateResult> {
    results
        .iter()
        .filter(|u| !u.installed)
        .filter(|u| !u.error.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(APP_IN_USE)))
        .filter(|u| !results.iter().any(|ok| ok.installed && ok.covers(u) && ok.time > u.time))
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
        crate::util::count(titles.len(), "update", "updates"),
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

/// Windows' NetworkThrottlingIndex default (a fresh Windows 10 22H2 and 11 25H2
/// install read 10 in Windows Sandbox, 2026-12-18; absent means the same).
const NETWORK_THROTTLING_DEFAULT: u32 = 10;

/// NetworkThrottlingIndex changed by another tool (0.9.0, read only). Quiet
/// when it is Windows' default, absent, or Warden's own Experimental tweak set
/// it (Warden holds its backup; the Optimize card owns that case).
fn network_throttling(r: &crate::probe::winhealth::RegDword, by_warden: bool) -> Option<Finding> {
    let v = match r {
        // Not set (Windows' default) or unreadable (rare: readable without
        // admin): nothing to say, like FastSendDatagramThreshold.
        Ok(Some(v)) => *v,
        _ => return None,
    };
    if v == NETWORK_THROTTLING_DEFAULT || by_warden {
        return None;
    }
    let mut f = base("network_throttling", "Network throttling isn't at Windows' default", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = if v == 0xFFFF_FFFF {
        "NetworkThrottlingIndex is 0xFFFFFFFF (the limit is off). Windows' default is 10, and Warden has \
         no record of changing it."
            .into()
    } else {
        format!("NetworkThrottlingIndex is {v}. Windows' default is 10, and Warden has no record of changing it.")
    };
    f.why = "This limit only applies while audio or video plays through Windows' multimedia scheduler, and only \
             above about 10,000 incoming packets a second, far more than a game sends or receives. So it doesn't \
             affect ping. Optimizer tools often turn it off; one published measurement found higher network-driver \
             latency with it off."
        .into();
    f.evidence = vec!["A fresh Windows 10 and Windows 11 install both have NetworkThrottlingIndex 10.".into()];
    f.todo = Some(REPORT_ONLY.into());
    Some(f)
}

// ---------------------------------------------------------------------------
// System PATH and hosts file changed by another tool (0.9.0)
// ---------------------------------------------------------------------------

/// Windows' own folders in the system PATH, most important first, with
/// what goes missing without each.
const PATH_FOLDERS: [(&str, &str); 4] = [
    (r"%SystemRoot%\system32", "most built-in commands (cmd tools, PowerShell launches, installers that call them)"),
    (r"%SystemRoot%", "programs that start Windows tools by name"),
    (r"%SystemRoot%\System32\Wbem", "WMI tools (wmic) that some installers and drivers use"),
    (r"%SystemRoot%\System32\WindowsPowerShell\v1.0\", "starting PowerShell by name"),
];

fn norm_path(entry: &str, root: &str) -> String {
    let mut s = entry.trim().trim_matches('"').to_ascii_lowercase();
    for var in ["%systemroot%", "%windir%"] {
        s = s.replace(var, &root.to_ascii_lowercase());
    }
    s.trim_end_matches('\\').to_string()
}

/// Windows' own folders missing from the system PATH: a known side effect
/// of tools that rewrite environment variables (LTT Labs, Nov 2026: a
/// debloat tool reset them and installed tools stopped being found).
fn system_path(r: &Result<Option<String>, String>, root: &str) -> Option<Finding> {
    let path = match r {
        Ok(p) => p.as_deref().unwrap_or(""),
        Err(e) => return Some(unreadable("system_path", "System PATH", "the system PATH", e)),
    };
    let have: Vec<String> = path.split(';').map(|e| norm_path(e, root)).collect();
    let missing: Vec<&(&str, &str)> =
        PATH_FOLDERS.iter().filter(|(f, _)| !have.contains(&norm_path(f, root))).collect();
    if missing.is_empty() {
        return None;
    }
    let core = missing.iter().any(|(f, _)| f.ends_with("system32"));
    let mut f = base(
        "system_path",
        "Windows folders missing from the system PATH",
        if core { Severity::NeedsAttention } else { Severity::Informational },
    );
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = match missing.len() {
        1 => "The machine-wide PATH is missing one of Windows' own folders.".into(),
        n => format!("The machine-wide PATH is missing {n} of Windows' own folders."),
    };
    f.evidence = missing.iter().map(|(folder, what)| format!("{folder} is missing: affects {what}.")).collect();
    f.why = "Windows includes these folders by default. Some tools that rewrite environment variables drop them, \
             and then commands, installers and scripts that rely on them stop working."
        .into();
    f.todo = Some(
        "Open Start, type \"environment variables\", choose Edit the system environment variables > Environment \
         Variables, select Path under System variables, choose Edit and add the missing folders back exactly as \
         listed. Then sign out and back in. Warden only reports this and doesn't change it."
            .into(),
    );
    f.validation = Some("After adding them back, press Refresh. The finding should go away.".into());
    Some(f)
}

/// Hosts file entries that block Microsoft's update, Store, activation,
/// sign-in or Xbox servers. Ordinary ad-blocking entries are the user's
/// choice and stay quiet.
fn hosts_blocks(r: &Result<crate::probe::winhealth::HostsBlocks, String>) -> Option<Finding> {
    let h = r.as_ref().ok()?;
    if h.microsoft.is_empty() {
        return None;
    }
    let mut f = base(
        "hosts_microsoft",
        "Hosts file blocks Microsoft update, Store or sign-in servers",
        Severity::Informational,
    );
    f.confidence = Some((Confidence::Confirmed, "Read directly from the hosts file."));
    f.found = format!(
        "The hosts file sends {} away. In total it blocks {}.",
        crate::util::count(h.microsoft.len(), "Microsoft service address", "Microsoft service addresses"),
        crate::util::count(h.total, "address", "addresses")
    );
    const SHOWN: usize = 6;
    f.evidence = h.microsoft.iter().take(SHOWN).cloned().collect();
    if h.microsoft.len() > SHOWN {
        f.evidence.push(format!("and {} more", h.microsoft.len() - SHOWN));
    }
    f.why = "Privacy and \"anti-telemetry\" tools often block these. Blocking update, Store, activation or Xbox \
             servers can stop Windows Update, Store downloads, Game Pass or sign-in from working, and removing \
             the lines afterwards doesn't always fix an app that already failed to set up."
        .into();
    f.todo = Some(
        "If you didn't add these on purpose, open Notepad as administrator, open \
         C:\\Windows\\System32\\drivers\\etc\\hosts and delete the lines with these names (or undo it in the tool \
         that added them). Warden only reports this and doesn't change it."
            .into(),
    );
    f.validation = Some("After saving the file, press Refresh. The finding should go away.".into());
    Some(f)
}

/// Microsoft's value for "Prefer IPv4 over IPv6", which it recommends
/// instead of turning IPv6 off.
const IPV6_PREFER_IPV4: u32 = 0x20;

/// IPv6 turned off or limited through `DisabledComponents`, a common
/// optimizer and "fix my ping" tweak. Quiet at the default (absent or 0),
/// at Microsoft's recommended "prefer IPv4" and when unreadable.
fn ipv6_disabled(r: &crate::probe::winhealth::RegDword) -> Option<Finding> {
    let v = (*r.as_ref().ok()?)?;
    if v == 0 || v == IPV6_PREFER_IPV4 {
        return None;
    }
    let mut f = base("ipv6_disabled", "IPv6 turned off or limited", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!(
        "IPv6 DisabledComponents is 0x{v:X}. Windows' default is 0 (the value not set), and Warden never changes it."
    );
    f.evidence = vec![
        "Microsoft: \"We don't recommend that you disable IPv6 or IPv6 components... some Windows components might \
         not function.\" It suggests \"Prefer IPv4 over IPv6\" (0x20) instead."
            .into(),
    ];
    if v == 0xFFFF_FFFF {
        f.evidence.push(
            "0xFFFFFFFF is an incorrect value: Microsoft says it delays every startup by five seconds (the correct \
             value to turn IPv6 off is 0xFF)."
                .into(),
        );
    }
    f.why = "Turning IPv6 off doesn't lower ping in games that use IPv4, and some Windows features and networks \
             expect it. If you didn't set this on purpose, another optimizer or a network guide probably did."
        .into();
    f.todo = Some(
        "To go back to Windows' default, delete the DisabledComponents value under \
         HKLM\\SYSTEM\\CurrentControlSet\\Services\\Tcpip6\\Parameters (or set it to 0), then restart. Warden only \
         reports this value and doesn't change it."
            .into(),
    );
    f.link = Some("https://learn.microsoft.com/troubleshoot/windows-server/networking/configure-ipv6-in-windows");
    f.validation = Some("After the change and a restart, press Refresh. The finding should go away.".into());
    Some(f)
}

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

/// Slowest clock read (nanoseconds) that can still be the processor's own timer.
const FAST_CLOCK_NS: u32 = 400;

/// Windows runs on the slow platform timer: guides and tools force it with the
/// boot option useplatformclock.
fn slow_clock(ns: Option<u32>) -> Option<Finding> {
    let ns = ns.filter(|ns| *ns > FAST_CLOCK_NS)?;
    let mut f = base("platform_clock", "Windows uses a slow clock", Severity::NeedsAttention);
    f.confidence = Some((Confidence::Likely, "Measured just now, several times."));
    f.found = format!(
        "Reading the time takes about {ns} nanoseconds on this PC. With the processor's own timer it takes about 30."
    );
    f.why = "Games read the time constantly, so this can lower frame rates. The usual cause is the boot option \
             useplatformclock, which some tweak guides turn on; Microsoft documents it for debugging only. On a few \
             PCs Windows picks the slow timer itself, because the processor's isn't reliable there."
        .into();
    f.todo = Some(
        "If a guide or tool changed this, open Terminal as administrator, run bcdedit /deletevalue useplatformclock \
         and restart. That is Windows' default. If it says the element wasn't found, the option isn't set: leave it \
         as it is."
            .into(),
    );
    f.tradeoffs = Some(
        "If your drive is encrypted, have your BitLocker recovery key ready: Windows can ask for it after a boot \
         option changes."
            .into(),
    );
    Some(f)
}

// ---------------------------------------------------------------------------
// Settings other tools leave behind (0.9.0): read only, never written
// ---------------------------------------------------------------------------

/// Settings pauses updates for at most 5 weeks; anything well past that was
/// written by another tool, not chosen in Settings.
const PAUSE_LIMIT_DAYS: u64 = 60;
const MANAGED_PC: &str = "If this is a work or school PC, your organisation may have set this on purpose: leave it \
                          and ask them.";

fn update_hold(r: &Result<UpdateHold, String>, now: u64) -> Vec<Finding> {
    let h = match r {
        Ok(h) => h,
        Err(e) => return vec![unreadable("update_hold", "Windows Update settings", "the Windows Update settings", e)],
    };
    let mut out = Vec::new();
    let limit = crate::knowledge::update::date(now + PAUSE_LIMIT_DAYS * 86_400);
    if let Some(until) = h.pause_until.as_deref().filter(|u| u.get(..10).is_some_and(|d| d > limit.as_str())) {
        let mut f = base("updates_paused", "Windows Update paused far ahead", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Confirmed, REGISTRY));
        f.found = format!(
            "Windows Update is paused until {}. Settings can pause updates for at most 5 weeks, so another tool \
             most likely set this.",
            &until[..10]
        );
        f.evidence = vec![format!("Latest pause end date recorded by Windows Update: {until}.")];
        f.why = "While updates are paused, Windows gets no security fixes, and newer games or anti-cheat can need \
                 updates that never arrive. Some optimisers and custom Windows builds pause updates for years."
            .into();
        f.todo = Some(format!(
            "Open Settings > Windows Update and press Resume updates. You can still pause for up to 5 weeks there \
             when you need to. {MANAGED_PC} Warden doesn't change this itself."
        ));
        f.validation = Some("After resuming, press Refresh. The finding should go away.".into());
        out.push(f);
    }
    if h.no_auto_update == Some(1) {
        let mut f = base("auto_update_off", "Automatic updates turned off by policy", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Confirmed, REGISTRY));
        f.found = "A Windows policy (NoAutoUpdate) turns automatic updates off, so Windows only updates when \
                   someone checks by hand."
            .into();
        f.evidence = vec!["HKLM\\SOFTWARE\\Policies\\Microsoft\\Windows\\WindowsUpdate\\AU\\NoAutoUpdate = 1.".into()];
        f.why = "Windows' default is to install updates automatically. Without them, security fixes arrive late or \
                 not at all. Optimisers and debloat scripts sometimes set this policy."
            .into();
        f.todo = Some(format!(
            "{MANAGED_PC} Otherwise, undo it with the tool that set it, or in Local Group Policy Editor (Windows Pro: \
             Computer Configuration > Administrative Templates > Windows Components > Windows Update > Configure \
             Automatic Updates, set to Not Configured). Until then, check Settings > Windows Update yourself now and \
             then. Warden doesn't change this itself."
        ));
        f.validation = Some("After the change, restart and press Refresh. The finding should go away.".into());
        out.push(f);
    }
    out
}

fn uac(r: &Result<Uac, String>) -> Option<Finding> {
    let u = match r {
        Ok(u) => u,
        Err(e) => return Some(unreadable("uac", "User Account Control", "the User Account Control settings", e)),
    };
    const DEFAULTS: &str = "Windows' defaults: EnableLUA 1, ConsentPromptBehaviorAdmin 5, PromptOnSecureDesktop 1 \
                            (Microsoft's User Account Control settings reference).";
    let todo = format!(
        "Open Start, type UAC, open Change User Account Control settings and move the slider back to the default \
         (second from the top: notify only when apps try to make changes), then restart. {MANAGED_PC} Warden doesn't \
         change this itself."
    );
    let (key, title, sev, found, why) = if u.enable_lua == Some(0) {
        (
            "uac_off",
            "User Account Control turned off",
            Severity::NeedsAttention,
            "User Account Control is off (EnableLUA 0): every program you run gets full administrator rights without \
             asking.",
            "Anything you run, including a malicious download, can change Windows without a prompt. Microsoft Store \
             apps can also stop working. Some optimisers and custom Windows builds turn it off.",
        )
    } else if u.consent_admin == Some(0) {
        (
            "uac_never_asks",
            "User Account Control never asks",
            Severity::NeedsAttention,
            "User Account Control is set to elevate without asking (ConsentPromptBehaviorAdmin 0): programs that ask \
             for administrator rights get them silently.",
            "Microsoft says to use this only in the most constrained environments. A malicious program can change \
             Windows without you seeing a prompt. Some optimiser presets set it to skip prompts.",
        )
    } else if u.secure_desktop == Some(0) {
        (
            "uac_secure_desktop_off",
            "User Account Control prompts on the normal desktop",
            Severity::Informational,
            "User Account Control prompts appear on the normal desktop instead of the dimmed secure desktop \
             (PromptOnSecureDesktop 0).",
            "On the secure desktop, other programs can't click or type into the prompt. Some optimisers turn it off \
             to make prompts appear faster; the risk is small but there's no performance gain.",
        )
    } else {
        return None;
    };
    let mut f = base(key, title, sev);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = found.into();
    f.evidence = vec![DEFAULTS.into()];
    f.why = why.into();
    f.todo = Some(todo);
    f.link = Some(
        "https://learn.microsoft.com/windows/security/application-security/application-control/user-account-control/settings-and-configuration",
    );
    f.validation = Some("After the change and a restart, press Refresh. The finding should go away.".into());
    Some(f)
}

// ---------------------------------------------------------------------------
// Known fixes in a Windows update (0.9.0)
// ---------------------------------------------------------------------------

/// Windows 11 24H2, 25H2 and 26H2 (26100, 26200, 26300) share one servicing branch: the October
/// 2026 update (KB5127648) is build x.9711 on each.
/// 26H1 (28000) has its own (KB5127646).
fn mouse_stutter_update(build: u32) -> Option<(u32, &'static str, &'static str)> {
    match build {
        26100 | 26200 | 26300 => Some((9711, "KB5127648", "https://support.microsoft.com/help/5127648")),
        28000 => Some((3231, "KB5127646", "https://support.microsoft.com/help/5127646")),
        _ => None,
    }
}

/// The October 2026 cumulative update fixed "mouse input to stutter in some
/// games" (Microsoft's words; no game or cause named). Quiet on other
/// Windows versions, when the build is unread, and once it's installed.
fn mouse_stutter_fix(build: Option<(u32, u32)>) -> Option<Finding> {
    let (b, ubr) = build?;
    let (fixed, kb, url) = mouse_stutter_update(b)?;
    if ubr >= fixed {
        return None;
    }
    let mut f = base(
        "mouse_stutter_fix",
        "Windows update with a game mouse-stutter fix not installed",
        Severity::Informational,
    );
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!(
        "This PC runs Windows build {b}.{ubr}. Microsoft's October 2026 update ({kb}, build {b}.{fixed}) \
         fixes an issue that could cause mouse input to stutter in some games."
    );
    f.evidence = vec![
        format!("CurrentBuild {b}, UBR {ubr}; the fix is in {b}.{fixed} and later."),
        "Microsoft names no specific games or cause, so this may not affect yours.".into(),
    ];
    f.why = "If you've noticed the mouse hitching in a game, this known Windows issue is worth ruling out first. \
             Later monthly updates include the fix too."
        .into();
    f.todo = Some("Open Settings > Windows Update and install the available updates, then restart.".into());
    f.fix = Some(Fix::Settings("ms-settings:windowsupdate"));
    f.link = Some(url);
    f.validation = Some("After updating and restarting, press Refresh. The finding should go away.".into());
    Some(f)
}

/// Windows 11 versions whose Home and Pro editions no longer get updates, with
/// the last day (Microsoft's lifecycle page). Enterprise and Education run
/// longer.
const OUT_OF_UPDATES: [(u32, &str, &str); 4] = [
    (22000, "21H2", "October 10, 2023"),
    (22621, "22H2", "October 8, 2024"),
    (22631, "23H2", "November 11, 2025"),
    (26100, "24H2", "October 13, 2026"),
];

/// The version name and last update day when this build and edition
/// (`EditionID`) no longer get updates.
pub(crate) fn updates_ended(build: u32, edition: &str) -> Option<(&'static str, &'static str)> {
    if !(edition.starts_with("Core") || edition.starts_with("Professional")) {
        return None;
    }
    OUT_OF_UPDATES.iter().find(|(n, ..)| *n == build).map(|(_, version, last)| (*version, *last))
}

/// The last Windows 10 build, version 22H2.
const LAST_WINDOWS_10: u32 = 19045;

/// Windows 10 Home and Pro: updates need Microsoft's extended programme since
/// October 2025, and whether the PC is in it isn't something Warden reads, so
/// this only informs.
fn windows_10_updates(build: Option<(u32, u32)>, edition: Option<&str>) -> Option<Finding> {
    let ((b, ubr), edition) = (build?, edition?);
    if !(10240..=LAST_WINDOWS_10).contains(&b) || !(edition.starts_with("Core") || edition.starts_with("Professional"))
    {
        return None;
    }
    let mut f = base("windows_10_updates", "Windows 10 updates", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = "This PC runs Windows 10. Microsoft's regular updates for its Home and Pro editions ended on October \
               14, 2025."
        .into();
    f.evidence = vec![format!("CurrentBuild {b}, UBR {ubr}, edition {edition}.")];
    f.why = format!(
        "Since then, security updates only arrive on PCs enrolled in Microsoft's Extended Security Updates{}. Warden \
         can't tell whether this PC is. Settings > Windows Update shows it, and whether the PC can move to Windows 11.",
        if b < LAST_WINDOWS_10 { ", which need version 22H2 first (this PC runs an older one)" } else { "" }
    );
    f.fix = Some(Fix::Settings("ms-settings:windowsupdate"));
    f.link = Some("https://learn.microsoft.com/lifecycle/products/windows-10-home-and-pro");
    Some(f)
}

/// Quiet when the build or edition is unread, and on every other edition.
fn out_of_updates(build: Option<(u32, u32)>, edition: Option<&str>) -> Option<Finding> {
    let ((b, ubr), edition) = (build?, edition?);
    let (version, last) = updates_ended(b, edition)?;
    let mut f = base("out_of_updates", "This Windows version no longer gets updates", Severity::NeedsAttention);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.found = format!(
        "This PC runs Windows 11 version {version}. Microsoft stopped updating its Home and Pro editions on {last}."
    );
    f.evidence = vec![format!("CurrentBuild {b}, UBR {ubr}, edition {edition}.")];
    f.why = "Security holes found since then stay open on this PC, and fixes for problems in games no longer reach \
             it either."
        .into();
    f.todo = Some(
        "Open Settings > Windows Update and install the newer version of Windows 11 it offers. It's free and keeps \
         your apps and files; a backup first is still a good idea."
            .into(),
    );
    f.fix = Some(Fix::Settings("ms-settings:windowsupdate"));
    f.link = Some("https://learn.microsoft.com/lifecycle/products/windows-11-home-and-pro");
    f.validation = Some("After updating and restarting, press Refresh. The finding should go away.".into());
    Some(f)
}

/// First version of PxHlpa64.sys Microsoft says isn't affected.
const PXHLPA_SAFE: [u16; 4] = [3, 1, 17, 0];

/// Microsoft's December 2026 updates stop new PCs from hitting the start
/// failure: KB5135566 (24H2, 25H2, 26H2) and KB5135564 (26H1).
fn start_failure_fixed(build: Option<(u32, u32)>) -> bool {
    match build {
        Some((26100 | 26200 | 26300, ubr)) => ubr >= 10248,
        Some((28000, ubr)) => ubr >= 3779,
        _ => false,
    }
}

/// Windows 11 24H2 and later with an old PxHlpa64.sys may not start when
/// virtualization-based security is on (Microsoft's release health page,
/// 2026-12-08). Quiet on older Windows versions and with a newer driver.
fn old_disc_driver(version: Option<[u16; 4]>, build: Option<(u32, u32)>) -> Option<Finding> {
    let v = version.filter(|v| *v < PXHLPA_SAFE)?;
    if !build.is_some_and(|(b, _)| b >= 26100) {
        return None;
    }
    let fixed = start_failure_fixed(build);
    let shown = format!("{}.{}.{}", v[0], v[1], v[2]);
    let mut f = base(
        "old_disc_driver",
        "Old disc-burning driver that can stop Windows from starting",
        if fixed { Severity::Informational } else { Severity::NeedsAttention },
    );
    f.confidence = Some((Confidence::Confirmed, "The driver file's own version, compared with Microsoft's notice."));
    f.found = if fixed {
        format!(
            "PxHlpa64.sys {shown} is installed. Versions before 3.1.17 could stop Windows from starting; the Windows \
             update that prevents this is installed on this PC."
        )
    } else {
        format!(
            "PxHlpa64.sys {shown} is installed. Microsoft says versions before 3.1.17 can stop Windows from starting \
             after an update, when virtualization-based security (which Memory Integrity uses) is on."
        )
    };
    f.evidence = vec![
        format!(r"Windows\System32\drivers\PxHlpa64.sys, version {shown}."),
        "It comes with older disc-burning programs from Roxio, Corel or Sonic, and with Photoshop Elements 9 and older."
            .into(),
    ];
    f.why = "Nothing needs this driver except the old program that installed it.".into();
    f.todo = Some(
        "Open Settings > Windows Update and install everything offered. Then update the disc-burning program, or \
         uninstall it if you no longer use it, and restart. Leave Memory Integrity as it is."
            .into(),
    );
    f.fix = Some(Fix::Settings("ms-settings:windowsupdate"));
    f.link = Some("https://learn.microsoft.com/windows/release-health/status-windows-11-25h2");
    f.validation = Some("After updating or uninstalling it and restarting, press Refresh.".into());
    Some(f)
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
        f.validation = Some("After the change and a restart, press Refresh. The finding should go away.".into());
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------------------
// System file checks (results of checks the user ran in Warden)
// ---------------------------------------------------------------------------

fn checked_on(at: u64) -> String {
    format!("Checked {}.", crate::civil::local_stamp(at))
}

fn repair_failed(error: &Option<String>) -> Option<String> {
    error.as_ref().map(|e| format!("The repair didn't finish: {e}"))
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
            f.evidence.extend(repair_failed(&r.error));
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
        f.evidence.extend(repair_failed(&r.error));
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
            f.evidence.push(format!("Created {}.", crate::civil::local_stamp(t)));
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
    out.extend(network_throttling(&h.network_throttling, h.network_throttling_by_warden));
    out.extend(disabled_services(&h.disabled_services));
    out.extend(system_files(&h.checks));
    out.extend(restore_points(h));
    out.extend(slow_clock(h.clock_read_ns));
    out.extend(update_hold(&h.update_hold, h.read_at));
    out.extend(uac(&h.uac));
    out.extend(out_of_updates(h.os_build, h.os_edition.as_deref()));
    out.extend(windows_10_updates(h.os_build, h.os_edition.as_deref()));
    out.extend(mouse_stutter_fix(h.os_build));
    out.extend(old_disc_driver(h.pxhlpa, h.os_build));
    out.extend(ipv6_disabled(&h.ipv6_disabled));
    out.extend(system_path(&h.system_path, &std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into())));
    out.extend(hosts_blocks(&h.hosts));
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
    use crate::probe::winhealth::{PendingRestart, RESTORE_POINTS_NEED_ADMIN};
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
        // A repair that failed since: still listed, with why.
        h.checks.files.as_mut().unwrap().error = Some("access denied".into());
        h.checks.store = Some(StoreRecord {
            at: NOW,
            state: Some(StoreHealth::Repairable),
            error: Some("Error: 0x800f0906".into()),
            ..Default::default()
        });
        let out = evaluate(&h);
        for (key, why) in [("win:component_store", "0x800f0906"), ("win:system_files", "access denied")] {
            let f = find(&out, key).unwrap();
            assert!(f.evidence.iter().any(|e| e.contains("didn't finish") && e.contains(why)), "{:?}", f.evidence);
        }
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
            network_throttling: Ok(None),
            network_throttling_by_warden: false,
            disabled_services: Ok(Vec::new()),
            restore_events: Ok(vec![rp_event(
                RestoreEventKind::Created,
                "Installed Something",
                "2027-01-10T00:00:00.0000000Z",
            )]),
            restore_points: Err(RESTORE_POINTS_NEED_ADMIN.into()),
            checks: Saved::default(),
            read_at: NOW,
            clock_read_ns: Some(30),
            update_hold: Ok(Default::default()),
            uac: Ok(Default::default()),
            os_build: None,
            os_edition: None,
            ipv6_disabled: Ok(None),
            system_path: Ok(Some(crate::probe::winhealth::DEFAULT_SYSTEM_PATH.into())),
            hosts: Ok(Default::default()),
            pxhlpa: None,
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
            network_throttling: Err(e.clone()),
            network_throttling_by_warden: false,
            disabled_services: Err(e.clone()),
            restore_events: Err(e.clone()),
            restore_points: Err(e.clone()),
            checks: Saved::default(),
            read_at: NOW,
            clock_read_ns: Some(30),
            update_hold: Ok(Default::default()),
            uac: Ok(Default::default()),
            os_build: None,
            os_edition: None,
            ipv6_disabled: Ok(None),
            system_path: Ok(Some(crate::probe::winhealth::DEFAULT_SYSTEM_PATH.into())),
            hosts: Ok(Default::default()),
            pxhlpa: None,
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
    fn a_later_update_that_includes_a_failed_one_clears_it() {
        let failing = |updates: Vec<UpdateResult>| {
            let mut h = healthy();
            h.updates = Ok(updates);
            find(&evaluate(&h), "win:updates").is_some()
        };
        let defs = |v: &str, ok, date| {
            let t = format!("Security Intelligence Update for Microsoft Defender Antivirus - KB2267602 (Version {v})");
            upd(&t, ok, date)
        };
        let failed = [defs("1.465.70.0", false, "2026-12-01"), defs("1.465.81.0", false, "2026-12-02")];
        assert!(failing(failed.to_vec()), "nothing newer installed");
        assert!(!failing([&failed[..], &[defs("1.465.99.0", true, "2026-12-03")]].concat()));
        assert!(failing([&failed[..], &[defs("1.465.60.0", true, "2026-11-30")]].concat()), "older definitions");

        // Titles as Windows writes them now, and as it did before.
        for (first, second, later, dotnet) in [
            (
                "2026-10 Security Update (KB5127648) (26200.9711)",
                "2026-11 Security Update (KB5132061) (26200.9974)",
                "2026-12 Security Update (KB5143579) (26200.10251)",
                "2026-12 .NET Framework Security Update (KB5137282)",
            ),
            (
                "2026-07 Cumulative Update for Windows 11 Version 25H2 for x64-based Systems (KB5000001)",
                "2026-08 Cumulative Update for Windows 11 Version 25H2 for x64-based Systems (KB5000002)",
                "2026-09 Cumulative Update for Windows 11 Version 25H2 for x64-based Systems (KB5000003)",
                "2026-09 Cumulative Update for .NET Framework 3.5 and 4.8.1 for Windows 11 (KB5000004)",
            ),
        ] {
            let failed = [upd(first, false, "2026-12-01"), upd(second, false, "2026-12-02")];
            assert!(!failing([&failed[..], &[upd(later, true, "2026-12-03")]].concat()), "{later}");
            assert!(failing([&failed[..], &[upd(dotnet, true, "2026-12-03")]].concat()), "{dotnet}");
        }
        // A standalone security update isn't part of a later monthly one.
        let alone = "2026-01 Security Update for Windows 10 Version 22H2 for x64-based Systems (KB5034441)";
        assert!(failing(vec![
            upd(alone, false, "2026-12-01"),
            upd(alone, false, "2026-12-02"),
            upd("2026-12 Security Update (KB5143579) (26200.10251)", true, "2026-12-03"),
        ]));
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
        // A setting read now, not a count of the last 30 days.
        for f in [core, xbox] {
            assert!(!f.validation.as_ref().unwrap().contains("30 days"), "{:?}", f.validation);
        }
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
    fn a_slow_clock_is_found_by_measuring_it() {
        let mut h = healthy();
        for fast in [None, Some(12), Some(30), Some(120), Some(FAST_CLOCK_NS)] {
            h.clock_read_ns = fast;
            assert!(find(&evaluate(&h), "win:platform_clock").is_none(), "{fast:?}");
        }
        h.clock_read_ns = Some(900);
        let f = find(&evaluate(&h), "win:platform_clock").unwrap().clone();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.found.contains("900 nanoseconds"));
        assert!(f.tradeoffs.unwrap().contains("recovery key"));
    }

    #[test]
    fn reads_this_pc() {
        let h = WinHealth::read();
        for f in problems(evaluate(&h)) {
            println!("{} [{:?}] {}: {} {:?}", f.key, f.severity, f.title, f.found, f.evidence);
        }
    }

    fn hold(pause: Option<&str>, no_auto: Option<u32>) -> Result<UpdateHold, String> {
        Ok(UpdateHold { pause_until: pause.map(String::from), no_auto_update: no_auto })
    }

    fn keys(v: &[Finding]) -> Vec<&str> {
        v.iter().map(|f| f.key.as_str()).collect()
    }

    /// NOW is 2027-01-15. A Settings pause (at most 5 weeks) or one that has
    /// already ended is never flagged; a pause years ahead is.
    #[test]
    fn update_pause_flagged_only_far_beyond_what_settings_allows() {
        for ok in [None, Some("2027-02-19T10:00:00Z"), Some("2026-12-17T15:27:29Z"), Some("2027-03-16T00:00:00Z")] {
            assert!(update_hold(&hold(ok, None), NOW).is_empty(), "{ok:?}");
        }
        let v = update_hold(&hold(Some("2038-01-19T03:14:07Z"), None), NOW);
        assert_eq!(keys(&v), ["win:updates_paused"]);
        assert_eq!(v[0].severity, Severity::NeedsAttention);
        assert!(v[0].found.contains("2038-01-19"), "{}", v[0].found);
        assert!(v[0].todo.as_deref().unwrap().contains("Resume updates"));
    }

    #[test]
    fn automatic_updates_policy_off_is_flagged_and_mentions_managed_pcs() {
        assert!(update_hold(&hold(None, Some(0)), NOW).is_empty());
        let v = update_hold(&hold(None, Some(1)), NOW);
        assert_eq!(keys(&v), ["win:auto_update_off"]);
        assert!(v[0].todo.as_deref().unwrap().contains("work or school"));
        let both = update_hold(&hold(Some("2030-01-01T00:00:00Z"), Some(1)), NOW);
        assert_eq!(keys(&both), ["win:updates_paused", "win:auto_update_off"]);
        let e = update_hold(&Err("denied".into()), NOW);
        assert_eq!(e[0].severity, Severity::UnableToVerify);
    }

    #[test]
    fn network_throttling_flagged_only_when_another_tool_changed_it() {
        let find = |v: crate::probe::winhealth::RegDword, by_warden: bool| {
            let mut h = healthy();
            h.network_throttling = v;
            h.network_throttling_by_warden = by_warden;
            evaluate(&h).into_iter().find(|f| f.key == "win:network_throttling")
        };
        assert!(find(Ok(None), false).is_none(), "absent is Windows' default");
        assert!(find(Ok(Some(10)), false).is_none(), "10 is Windows' default");
        assert!(find(Err("x".into()), false).is_none(), "unreadable stays quiet");
        assert!(find(Ok(Some(0xFFFF_FFFF)), true).is_none(), "Warden's own tweak: the Optimize card owns it");
        let f = find(Ok(Some(0xFFFF_FFFF)), false).expect("another tool turned the limit off");
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.contains("0xFFFFFFFF") && f.found.contains("default is 10"));
        assert!(f.why.contains("doesn't affect ping"));
        assert_eq!(f.todo.as_deref(), Some(REPORT_ONLY));
        assert!(find(Ok(Some(70)), false).unwrap().found.contains("is 70"));
    }

    #[test]
    fn changed_from_defaults_lists_only_existing_reported_keys() {
        // Every key the Overview line sums up is a key a rule can produce.
        let src = [include_str!("windows.rs"), include_str!("gaming.rs")].concat();
        for key in super::super::CHANGED_FROM_DEFAULT {
            let bare = key.split_once(':').unwrap().1;
            assert!(src.contains(&format!("\"{bare}\"")), "{key} isn't produced by any rule");
        }
        // Unreadable checks aren't counted; reported ones are.
        let found = crate::findings::Findings {
            items: vec![
                base("system_path", "x", Severity::NeedsAttention),
                unreadable("ipv6_disabled", "x", "x", "x"),
                base("restart", "x", Severity::Informational),
            ],
            pending: vec![],
        };
        let keys: Vec<&str> = found.changed_from_defaults().map(|f| f.key.as_str()).collect();
        assert_eq!(keys, vec!["win:system_path"]);
    }

    #[test]
    fn system_path_flags_missing_windows_folders() {
        let root = r"C:\Windows";
        let full = crate::probe::winhealth::DEFAULT_SYSTEM_PATH;
        assert!(system_path(&Ok(Some(full.into())), root).is_none());
        // Expanded, upper-case and trailing-slash variants count as present.
        let expanded =
            r"C:\WINDOWS\system32;C:\Windows\;c:\windows\System32\Wbem;C:\Windows\System32\WindowsPowerShell\v1.0;D:\x";
        assert!(system_path(&Ok(Some(expanded.into())), root).is_none());
        let f = system_path(&Ok(Some(r"C:\Python;%SystemRoot%\System32\Wbem".into())), root).unwrap();
        assert_eq!((f.key.as_str(), f.severity), ("win:system_path", Severity::NeedsAttention));
        assert_eq!(f.evidence.len(), 3, "{:?}", f.evidence);
        let f = system_path(&Ok(Some(r"%SystemRoot%\system32;%SystemRoot%".into())), root).unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert_eq!(system_path(&Ok(None), root).unwrap().evidence.len(), 4);
        assert_eq!(system_path(&Err("x".into()), root).unwrap().severity, Severity::UnableToVerify);
    }

    #[test]
    fn hosts_flags_only_microsoft_service_blocks() {
        use crate::probe::winhealth::parse_hosts;
        let text = "# comment\n127.0.0.1 localhost\n::1 localhost\n0.0.0.0 ads.example.com tracker.example.net\n\
                    10.0.0.5 nas.local\n0.0.0.0 download.windowsupdate.com # blocked\n127.0.0.1 Login.Live.com.\n\
                    0.0.0.0 notwindowsupdate.com\n0.0.0.0 vortex.data.microsoft.com\n";
        let h = parse_hosts(text);
        assert_eq!(h.total, 6, "{h:?}");
        assert_eq!(h.microsoft, vec!["download.windowsupdate.com".to_string(), "login.live.com".to_string()]);
        let f = hosts_blocks(&Ok(h)).unwrap();
        assert_eq!((f.key.as_str(), f.severity), ("win:hosts_microsoft", Severity::Informational));
        assert!(f.found.contains("2 Microsoft service addresses") && f.found.contains("6 addresses"), "{}", f.found);
        assert!(hosts_blocks(&Ok(parse_hosts("0.0.0.0 ads.example.com\n"))).is_none());
        assert!(hosts_blocks(&Ok(parse_hosts(""))).is_none());
        assert!(hosts_blocks(&Err("x".into())).is_none());
    }

    #[test]
    fn ipv6_disabled_only_beyond_default_and_prefer_ipv4() {
        for quiet in [Ok(None), Ok(Some(0)), Ok(Some(0x20)), Err("denied".to_string())] {
            assert!(ipv6_disabled(&quiet).is_none(), "{quiet:?}");
        }
        let f = ipv6_disabled(&Ok(Some(0xFF))).unwrap();
        assert_eq!((f.key.as_str(), f.severity), ("win:ipv6_disabled", Severity::Informational));
        assert!(f.found.contains("0xFF.") && f.evidence.len() == 1, "{}", f.found);
        let f = ipv6_disabled(&Ok(Some(0xFFFF_FFFF))).unwrap();
        assert!(f.evidence.iter().any(|e| e.contains("five seconds")));
        assert!(ipv6_disabled(&Ok(Some(0x11))).is_some());
    }

    #[test]
    fn old_disc_driver_is_named_only_when_microsoft_says_it_is_affected() {
        let old = Some([3, 1, 16, 9]);
        assert!(old_disc_driver(None, Some((26200, 9000))).is_none(), "not installed");
        assert!(old_disc_driver(Some([3, 1, 17, 0]), Some((26200, 9000))).is_none(), "safe version");
        assert!(old_disc_driver(Some([4, 0, 0, 0]), Some((26200, 9000))).is_none());
        assert!(old_disc_driver(old, Some((22631, 9000))).is_none(), "Windows 11 23H2 isn't affected");
        assert!(old_disc_driver(old, Some((19045, 9000))).is_none(), "Windows 10 isn't affected");
        assert!(old_disc_driver(old, None).is_none(), "unknown Windows version: nothing claimed");
        for (build, sev) in [
            ((26200, 10247), Severity::NeedsAttention),
            ((26100, 10248), Severity::Informational),
            ((26300, 11000), Severity::Informational),
            ((28000, 3778), Severity::NeedsAttention),
            ((28000, 3779), Severity::Informational),
        ] {
            let f = old_disc_driver(old, Some(build)).unwrap();
            assert_eq!((f.key.as_str(), f.severity), ("win:old_disc_driver", sev), "{build:?}");
            assert!(f.found.contains("3.1.16"));
            // Warden never suggests turning a security feature off.
            assert!(!f.todo.unwrap().to_lowercase().contains("turn off"));
        }
    }

    #[test]
    fn mouse_stutter_fix_only_before_the_october_update() {
        for quiet in [
            None,
            Some((26200, 9711)),
            Some((26200, 10251)),
            Some((26100, 12000)),
            Some((22631, 100)),
            Some((19045, 1)),
        ] {
            assert!(mouse_stutter_fix(quiet).is_none(), "{quiet:?}");
        }
        for (b, u) in [(26100, 9710), (26200, 7462), (26300, 1)] {
            let f = mouse_stutter_fix(Some((b, u))).unwrap();
            assert_eq!((f.key.as_str(), f.severity), ("win:mouse_stutter_fix", Severity::Informational));
            assert!(f.found.contains(&format!("{b}.{u}")) && f.found.contains(&format!("{b}.9711")), "{}", f.found);
        }
        assert!(mouse_stutter_fix(Some((28000, 3231))).is_none());
        let f = mouse_stutter_fix(Some((28000, 3230))).unwrap();
        assert!(
            f.found.contains("KB5127646") && f.found.contains("28000.3231") && f.link.unwrap().ends_with("5127646")
        );
        let mut h = healthy();
        h.os_build = Some((26200, 9000));
        assert!(find(&evaluate(&h), "win:mouse_stutter_fix").is_some());
    }

    #[test]
    fn a_windows_version_without_updates_is_named_for_home_and_pro_only() {
        for (build, edition) in [
            (Some((26100, 9711)), Some("Enterprise")),
            (Some((26100, 9711)), Some("EnterpriseS")),
            (Some((26100, 9711)), Some("Education")),
            (Some((26100, 9711)), None),
            (None, Some("Core")),
            (Some((26200, 1)), Some("Core")),
            (Some((26300, 1)), Some("Professional")),
            (Some((28000, 1)), Some("Core")),
            (Some((19045, 1)), Some("Core")),
        ] {
            assert!(out_of_updates(build, edition).is_none(), "{build:?} {edition:?}");
        }
        for edition in ["Core", "CoreSingleLanguage", "Professional", "ProfessionalWorkstation", "ProfessionalN"] {
            let f = out_of_updates(Some((26100, 9711)), Some(edition)).unwrap();
            assert_eq!((f.key.as_str(), f.severity), ("win:out_of_updates", Severity::NeedsAttention));
            assert!(f.found.contains("24H2") && f.found.contains("October 13, 2026"), "{}", f.found);
        }
        let mut h = healthy();
        (h.os_build, h.os_edition) = (Some((22631, 1)), Some("Core".into()));
        assert!(find(&evaluate(&h), "win:out_of_updates").is_some());
    }

    #[test]
    fn windows_10_home_and_pro_get_a_note_about_updates() {
        let f = windows_10_updates(Some((19045, 1)), Some("Core")).unwrap();
        assert_eq!((f.key.as_str(), f.severity), ("win:windows_10_updates", Severity::Informational));
        assert!(!f.why.contains("22H2"));
        assert!(windows_10_updates(Some((19044, 1)), Some("Professional")).unwrap().why.contains("22H2 first"));
        for (build, edition) in [
            (Some((22000, 1)), Some("Core")),
            (Some((26200, 1)), Some("Core")),
            (Some((19044, 1)), Some("EnterpriseS")),
            (Some((19045, 1)), None),
            (None, Some("Core")),
        ] {
            assert!(windows_10_updates(build, edition).is_none(), "{build:?} {edition:?}");
        }
    }

    #[test]
    fn uac_defaults_and_absent_values_are_quiet() {
        let d = Uac { enable_lua: Some(1), consent_admin: Some(5), secure_desktop: Some(1) };
        assert!(uac(&Ok(d)).is_none());
        assert!(uac(&Ok(Uac::default())).is_none());
        // Other prompt levels Settings offers (always notify = 2) aren't leftovers.
        assert!(uac(&Ok(Uac { consent_admin: Some(2), ..d })).is_none());
    }

    #[test]
    fn uac_changes_are_flagged_most_serious_first() {
        let d = Uac { enable_lua: Some(1), consent_admin: Some(5), secure_desktop: Some(1) };
        let off = uac(&Ok(Uac { enable_lua: Some(0), consent_admin: Some(0), secure_desktop: Some(0) })).unwrap();
        assert_eq!((off.key.as_str(), off.severity), ("win:uac_off", Severity::NeedsAttention));
        let never = uac(&Ok(Uac { consent_admin: Some(0), ..d })).unwrap();
        assert_eq!((never.key.as_str(), never.severity), ("win:uac_never_asks", Severity::NeedsAttention));
        let desk = uac(&Ok(Uac { secure_desktop: Some(0), ..d })).unwrap();
        assert_eq!((desk.key.as_str(), desk.severity), ("win:uac_secure_desktop_off", Severity::Informational));
        for f in [off, never, desk] {
            assert!(f.todo.as_deref().unwrap().contains("doesn't change this itself"), "{}", f.key);
        }
    }

    #[test]
    fn iso_dates_are_recognised() {
        use crate::probe::winhealth::is_iso_date;
        assert!(is_iso_date("2038-01-19T03:14:07Z"));
        assert!(is_iso_date("2027-02-19"));
        for bad in ["", "2038", "19/01/2038", "2038-1-19T00:00:00Z", "abcd-ef-ghT"] {
            assert!(!is_iso_date(bad), "{bad}");
        }
    }
}
