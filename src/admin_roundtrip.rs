//! Admin round-trip test (run manually, elevated):
//!
//! ```text
//! cargo test admin_roundtrip -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Every admin feature goes change -> verify -> undo -> verify it is back to
//! the original, through Warden's normal code (backups + History). Settings
//! that were already applied by Warden are reverted first and then re-applied,
//! so the PC ends in the state it started in. Results go to
//! `admin-test-log.txt` in the project folder, written after every step.

use crate::backup::{self, RegValue};
use crate::net_dns;
use crate::priority::{self, GamePriority};
use crate::tweaks::{self, Status};
use crate::util;
use std::collections::BTreeMap;
use std::path::PathBuf;

const TEST_EXE: &str = "warden-test-game.exe";

struct Log {
    path: PathBuf,
    lines: Vec<String>,
    failures: usize,
}

impl Log {
    fn new() -> Self {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("admin-test-log.txt");
        Log { path, lines: Vec::new(), failures: 0 }
    }
    fn line(&mut self, s: impl Into<String>) {
        let s = s.into();
        println!("{s}");
        self.lines.push(s);
        let _ = std::fs::write(&self.path, self.lines.join("\r\n") + "\r\n");
    }
    fn check(&mut self, ok: bool, what: &str, detail: impl std::fmt::Display) {
        if !ok {
            self.failures += 1;
        }
        self.line(format!("  [{}] {what}{}", if ok { "PASS" } else { "FAIL" }, fmt_detail(detail)));
    }
}

fn fmt_detail(d: impl std::fmt::Display) -> String {
    let s = d.to_string();
    if s.is_empty() {
        s
    } else {
        format!(" -- {s}")
    }
}

fn show(v: &[(String, Option<RegValue>)]) -> String {
    v.iter()
        .map(|(k, v)| format!("{} = {}", k.rsplit('\\').next().unwrap_or(k), backup::describe_value(v.as_ref())))
        .collect::<Vec<_>>()
        .join("; ")
}

/// Registry tweak: change -> verify -> undo -> verify raw values match the start.
fn registry_tweak(log: &mut Log, id: &str) {
    log.line(format!("\n== {id} =="));
    let start = match tweaks::raw_values(id) {
        Ok(v) => v,
        Err(e) => return log.check(false, "read starting values", e),
    };
    let start_status = tweaks::status(id);
    let backed = tweaks::has_backup(id);
    log.line(format!("  start: {start_status:?}, Warden backup: {backed}; {}", show(&start)));

    match (start_status, backed) {
        (Status::Applied, false) => {
            // Already set before Warden: nothing to undo. Revert must refuse.
            let r = tweaks::revert(id);
            log.check(r.is_err(), "revert refused (Warden didn't make this change)", r.err().unwrap_or_default());
            let after = tweaks::raw_values(id).unwrap_or_default();
            log.check(after == start, "values untouched", show(&after));
        }
        (Status::Applied, true) => {
            // Applied by Warden earlier: undo first, then re-apply.
            let r = tweaks::revert(id);
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let mid = tweaks::status(id);
            // Game Mode originals can mean On (nothing stored is Windows' default).
            log.check(
                mid != Status::Applied || id == "game_mode",
                "status after revert is not Applied",
                format!("{mid:?}"),
            );
            log.line(format!("  original values restored: {}", show(&tweaks::raw_values(id).unwrap_or_default())));
            let r = tweaks::apply(id);
            log.check(r.is_ok(), "re-apply", r.err().unwrap_or_default());
            log.check(
                tweaks::status(id) == Status::Applied,
                "status Applied again",
                format!("{:?}", tweaks::status(id)),
            );
            let end = tweaks::raw_values(id).unwrap_or_default();
            log.check(end == start, "values match the start", show(&end));
            log.check(tweaks::has_backup(id), "backup kept for later undo", "");
        }
        (Status::Unknown, _) => log.check(false, "status readable", "Unknown"),
        _ => {
            let r = tweaks::apply(id);
            log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
            log.check(tweaks::status(id) == Status::Applied, "status Applied", format!("{:?}", tweaks::status(id)));
            log.check(tweaks::has_backup(id), "backup recorded", "");
            let r = tweaks::revert(id);
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let end = tweaks::raw_values(id).unwrap_or_default();
            log.check(end == start, "values back to the start", show(&end));
            log.check(
                tweaks::status(id) == start_status,
                "status back to the start",
                format!("{:?}", tweaks::status(id)),
            );
            log.check(!tweaks::has_backup(id), "backup cleared", "");
        }
    }
}

fn power_plan(log: &mut Log) {
    log.line("\n== power_plan ==");
    let start = tweaks::active_plan();
    let start_status = tweaks::status("power_plan");
    let backed = tweaks::has_backup("power_plan");
    log.line(format!("  start: {start_status:?}, Warden backup: {backed}, active plan {start:?}"));
    match (start_status, backed) {
        (Status::Applied, true) => {
            let r = tweaks::revert("power_plan");
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let mid = tweaks::active_plan();
            log.check(mid.is_ok() && mid != start, "previous plan re-activated", format!("{mid:?}"));
            let r = tweaks::apply("power_plan");
            log.check(r.is_ok(), "re-apply", r.err().unwrap_or_default());
            log.check(tweaks::status("power_plan") == Status::Applied, "status Applied again", "");
            log.line(format!("  active plan now {:?} (a fresh copy of Ultimate Performance)", tweaks::active_plan()));
        }
        (Status::Applied, false) => {
            let r = tweaks::revert("power_plan");
            log.check(r.is_err(), "revert refused (Warden didn't change the plan)", r.err().unwrap_or_default());
            log.check(tweaks::active_plan() == start, "plan untouched", "");
        }
        (Status::Unknown, _) => log.check(false, "status readable", "Unknown"),
        _ => {
            let r = tweaks::apply("power_plan");
            log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
            log.check(tweaks::status("power_plan") == Status::Applied, "status Applied", "");
            let r = tweaks::revert("power_plan");
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let end = tweaks::active_plan();
            log.check(end == start, "original plan active again", format!("{end:?}"));
        }
    }
}

/// The processor corrections against a SCRATCH copy of the Balanced plan,
/// never the active one: Warden's code runs through a power store that
/// reports the scratch plan as active and never activates anything. The
/// backup is in memory only. The scratch plan is deleted at the end.
fn power_corrections(log: &mut Log) {
    use crate::corrections::{self, PowerIo, WinPower};
    use windows_sys::core::GUID;
    log.line("\n== power corrections (scratch plan) ==");
    let active_before = tweaks::active_plan();
    let out = match util::run_hidden("powercfg", &["-duplicatescheme", "381b4222-f694-41f0-9685-ff5bb260df2e"]) {
        Ok(o) => o,
        Err(e) => return log.check(false, "scratch plan created", e),
    };
    let Some(scratch) = out
        .split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|w| w.len() == 36)
        .and_then(corrections::guid_from_str)
    else {
        return log.check(false, "scratch plan created", out);
    };
    let scratch_s = corrections::guid_to_string(&scratch);
    log.line(format!("  scratch plan {scratch_s}"));

    struct Scratch(GUID);
    impl PowerIo for Scratch {
        fn active(&mut self) -> Result<GUID, String> {
            Ok(self.0)
        }
        fn read(&mut self, s: &GUID, a: &GUID, b: &GUID) -> Result<u32, String> {
            WinPower.read(s, a, b)
        }
        fn default_value(&mut self, p: &GUID, a: &GUID, b: &GUID) -> Result<u32, String> {
            WinPower.default_value(p, a, b)
        }
        fn write(&mut self, s: &GUID, a: &GUID, b: &GUID, v: u32) -> Result<(), String> {
            WinPower.write(s, a, b, v)
        }
        fn activate(&mut self, _: &GUID) -> Result<(), String> {
            Ok(()) // never activates anything
        }
    }
    let mut io = Scratch(scratch);
    let set = |setting: &str, v: u32| {
        util::run_hidden("powercfg", &["-setacvalueindex", &scratch_s, "SUB_PROCESSOR", setting, &v.to_string()])
    };
    for (id, setting, bad) in [
        (corrections::BOOST, "PERFBOOSTMODE", 0),
        (corrections::MAX_STATE, "PROCTHROTTLEMAX", 80),
        (corrections::EPP, "PERFEPP", 100),
    ] {
        log.check(set(setting, bad).is_ok(), &format!("{id}: scratch value set to {bad}"), "");
        log.check(corrections::status(&mut io, id) == Status::NotApplied, &format!("{id}: problem detected"), "");
        let mut b = backup::Backup::default();
        let r = corrections::apply(&mut io, &mut b, id, |_| Ok(()));
        log.check(matches!(r, Ok(Some(_))), &format!("{id}: apply"), format!("{r:?}"));
        log.check(corrections::status(&mut io, id) == Status::Applied, &format!("{id}: read back corrected"), "");
        let r = corrections::revert(&mut io, &mut b, id, |_| Ok(()));
        log.check(r.is_ok(), &format!("{id}: revert"), r.err().unwrap_or_default());
        log.check(corrections::status(&mut io, id) == Status::NotApplied, &format!("{id}: original value back"), "");
    }
    let r = util::run_hidden("powercfg", &["-delete", &scratch_s]);
    log.check(r.is_ok(), "scratch plan deleted", r.err().unwrap_or_default());
    log.check(tweaks::active_plan() == active_before, "active plan never changed", "");
}

/// Configured (static) DNS servers per interface, from the registry; empty = automatic.
fn dns_snapshot() -> BTreeMap<String, Vec<String>> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut out = BTreeMap::new();
    for fam in ["Tcpip", "Tcpip6"] {
        let Ok(root) = hklm.open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{fam}\Parameters\Interfaces"),
            KEY_READ,
        ) else {
            continue;
        };
        for name in root.enum_keys().flatten() {
            let ns: String = root.open_subkey(&name).and_then(|k| k.get_value("NameServer")).unwrap_or_default();
            let mut list: Vec<String> = ns
                .split([',', ' ', ';'])
                .filter_map(|s| s.trim().parse::<std::net::IpAddr>().ok())
                .map(|ip| ip.to_string())
                .collect();
            list.sort();
            out.insert(format!("{fam}\\{name}"), list);
        }
    }
    out
}

fn dns(log: &mut Log) {
    log.line("\n== DNS switch + restore ==");
    if net_dns::has_dns_backup() {
        log.line("  SKIPPED: a Warden DNS backup already exists (restore it from DNS and latency first)");
        return;
    }
    let start = dns_snapshot();
    let start_live = net_dns::current_dns();
    log.line(format!("  start: in use {start_live:?}"));
    let v4 = vec!["1.1.1.1".to_string(), "1.0.0.1".to_string()];
    let v6 = vec!["2606:4700:4700::1111".to_string()];
    let r = net_dns::apply_dns(&v4, &v6);
    log.check(r.is_ok(), "switch to Cloudflare", r.as_ref().err().cloned().unwrap_or_default());
    let live = net_dns::current_dns();
    log.check(live.iter().any(|s| s == "1.1.1.1"), "Windows reports 1.1.1.1 in use", format!("{live:?}"));
    log.check(net_dns::has_dns_backup(), "backup of original DNS written", "");
    let r = net_dns::restore_dns();
    log.check(r.is_ok(), "restore", r.as_ref().err().cloned().unwrap_or_default());
    let end = dns_snapshot();
    let changed: Vec<_> = end.iter().filter(|(k, v)| start.get(*k) != Some(*v)).collect();
    log.check(changed.is_empty(), "configured DNS identical to the start", format!("{changed:?}"));
    let end_live = net_dns::current_dns();
    log.check(
        sorted(&end_live) == sorted(&start_live),
        "servers in use identical to the start",
        format!("{end_live:?}"),
    );
    log.check(!net_dns::has_dns_backup(), "backup removed after restore", "");
}

fn sorted(v: &[String]) -> Vec<String> {
    let mut v = v.to_vec();
    v.sort();
    v
}

fn game_priority(log: &mut Log) {
    log.line(format!("\n== Game priority ({TEST_EXE}) =="));
    let key = priority::ownership::exe_key(TEST_EXE);
    let existed = backup::key_exists("HKLM", &key).unwrap_or(true);
    if existed {
        log.check(false, "test key must not exist beforehand", &key);
        return;
    }
    let r = priority::set_game_priority_by_name_for_test(TEST_EXE, GamePriority::High);
    log.check(r.is_ok(), "set High", r.as_ref().err().cloned().unwrap_or_default());
    let listed = priority::list_entries();
    log.check(
        listed.iter().any(|l| l.exe == TEST_EXE && l.priority() == Some(GamePriority::High)),
        "listed as High",
        format!("{listed:?}"),
    );
    let r = priority::set_game_priority_by_name_for_test(TEST_EXE, GamePriority::AboveNormal);
    log.check(r.is_ok(), "change to Above normal", r.as_ref().err().cloned().unwrap_or_default());
    let v = backup::read_value("HKLM", &format!(r"{key}\PerfOptions"), "CpuPriorityClass");
    log.check(matches!(v, Ok(Some(RegValue::Dword(6)))), "registry CpuPriorityClass = 6", format!("{v:?}"));
    let r = priority::remove_game_priority(TEST_EXE);
    log.check(r.is_ok(), "remove", r.as_ref().err().cloned().unwrap_or_default());
    let gone = !backup::key_exists("HKLM", &key).unwrap_or(true);
    log.check(gone, "registry key removed completely", &key);
    let blocked = priority::set_game_priority_by_name_for_test("lsass.exe", GamePriority::High);
    log.check(blocked.is_err(), "lsass.exe refused", blocked.err().unwrap_or_default());
}

/// Retired MMCSS: reproduce exactly what Warden 0.3 did (record originals
/// with the same backup code, write its five values), then check v0.4's
/// Revert restores the originals and clears the backup, and a repeat is safe.
/// Skipped when a real MMCSS backup exists, so a real earlier change is never
/// touched by this test.
fn retired_mmcss_restore(log: &mut Log) {
    log.line("\n== mmcss_games (retired): restore an earlier Warden's change ==");
    if tweaks::has_backup("mmcss_games") {
        return log.line("  skipped: a real MMCSS backup exists. Revert it from Optimize > Tweaks instead.");
    }
    let Some(writes) = tweaks::legacy_writes("mmcss_games") else {
        return log.check(false, "legacy targets known", "");
    };
    let start = match tweaks::raw_values_legacy("mmcss_games") {
        Ok(v) => v,
        Err(e) => return log.check(false, "read starting values", e),
    };
    let mut b = backup::Backup::load();
    let keys: Vec<(&str, &str, &str)> = writes.iter().map(|(r, p, n, _)| (*r, p.as_str(), *n)).collect();
    let rec = b.record_with("mmcss_games", &keys, backup::read_value_exact).and_then(|_| b.save());
    log.check(rec.is_ok(), "old-format backup recorded", rec.err().unwrap_or_default());
    let errs: Vec<String> = writes.iter().filter_map(|(r, p, n, v)| backup::write_value(r, p, n, v).err()).collect();
    log.check(errs.is_empty(), "retired tweak's values written", errs.join("; "));
    log.check(tweaks::status("mmcss_games") == Status::Applied, "status reads the old values as applied", "");
    let r = tweaks::revert("mmcss_games");
    log.check(r.is_ok(), "revert of the retired tweak", r.err().unwrap_or_default());
    let end = tweaks::raw_values_legacy("mmcss_games");
    log.check(end == Ok(start.clone()), "original values (and types) restored", format!("{end:?}"));
    log.check(!tweaks::has_backup("mmcss_games"), "backup cleared", "");
    let again = tweaks::revert("mmcss_games");
    log.check(
        tweaks::raw_values_legacy("mmcss_games") == Ok(start),
        "repeat revert changes nothing",
        again.err().unwrap_or_default(),
    );
}

/// Failed-apply cleanup against the real registry. DISPOSABLE SYSTEMS ONLY
/// (runs only with WARDEN_ROLLBACK_TEST=1): it denies this user SetValue on
/// the GameDVR key, so game_dvr_off's only write (HistoricalCaptureEnabled,
/// since 0.8) fails. Warden must report that nothing was changed, leave the
/// values as they were and keep no backup. Putting back values already
/// written when a later write fails is covered by the unit tests of
/// `write_all_or_roll_back` in tweaks.rs.
fn rollback_after_partial_failure(log: &mut Log) {
    log.line("\n== a failed apply changes nothing ==");
    if std::env::var("WARDEN_ROLLBACK_TEST").as_deref() != Ok("1") {
        return log.line("  skipped: set WARDEN_ROLLBACK_TEST=1 on a disposable system (e.g. Windows Sandbox)");
    }
    if tweaks::has_backup("game_dvr_off") {
        return log.line("  skipped: game_dvr_off already has a backup");
    }
    let key = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\GameDVR";
    let acl = |op: &str| {
        util::powershell(&format!(
            "$ErrorActionPreference='Stop'; $k='{key}'; if(-not(Test-Path $k)){{New-Item $k -Force|Out-Null}}; $a=Get-Acl $k; \
             $r=New-Object Security.AccessControl.RegistryAccessRule([Security.Principal.WindowsIdentity]::GetCurrent().Name,'SetValue','Deny'); \
             $null=$a.{op}($r); Set-Acl $k $a"
        ))
    };
    let start = tweaks::raw_values("game_dvr_off").unwrap_or_default();
    let denied = acl("AddAccessRule");
    log.check(denied.is_ok(), "write to the GameDVR key denied", denied.err().unwrap_or_default());
    let r = tweaks::apply("game_dvr_off");
    let _ = acl("RemoveAccessRuleSpecific");
    let msg = r.as_ref().err().cloned().unwrap_or_default();
    log.check(r.is_err() && msg.contains("put back"), "apply fails and reports that nothing changed", &msg);
    let end = tweaks::raw_values("game_dvr_off").unwrap_or_default();
    log.check(end == start, "values exactly as before", show(&end));
    log.check(!tweaks::has_backup("game_dvr_off"), "no backup left behind", "");
}

#[test]
#[ignore = "changes system settings and undoes them; run elevated, manually"]
fn admin_roundtrip() {
    let mut log = Log::new();
    log.line(format!("Warden admin round-trip test  (admin: {})", util::is_admin()));
    if !util::is_admin() {
        log.check(false, "running as administrator", "open PowerShell with 'Run as administrator'");
        panic!("not elevated");
    }
    // Debloat services and the Widgets policy go through the same engine.
    for id in [
        "game_mode",
        "game_dvr_off",
        "hags",
        "network_throttling",
        "nagle_off",
        "svc_maps",
        "svc_insider",
        "policy_widgets",
    ] {
        registry_tweak(&mut log, id);
    }
    // Retired: a new application must be refused and change nothing. An
    // existing backup is left alone (this test never reverts your real MMCSS
    // change; use Optimize > Tweaks or History for that).
    let before = tweaks::raw_values_legacy("mmcss_games");
    log.check(tweaks::apply("mmcss_games").is_err(), "mmcss_games (retired): new application refused", "");
    log.check(tweaks::raw_values_legacy("mmcss_games") == before, "mmcss_games: registry unchanged", "");
    retired_mmcss_restore(&mut log);
    rollback_after_partial_failure(&mut log);
    power_plan(&mut log);
    power_corrections(&mut log);
    game_priority(&mut log);
    dns(&mut log);
    let f = log.failures;
    log.line(format!("\nDONE: {} failure(s)", f));
    assert_eq!(f, 0, "see admin-test-log.txt");
}
