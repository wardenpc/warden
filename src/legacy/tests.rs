//! The clean migration from Warden versions before 0.7.0, on throwaway
//! folders and a fake registry only (no real system change).
use super::*;
use crate::priority::reg::mem::MemRegistry;
use crate::priority::reg::Val;
use std::collections::HashMap;

const GD: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
const GAMEBAR: &str = r"Software\Microsoft\GameBar";
const PROFILE: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
const FS: &str = r"SYSTEM\CurrentControlSet\Control\FileSystem";
const HAGS_KEY: &str = r"reg|hags|hklm\system\currentcontrolset\control\graphicsdrivers\hwschmode";
const GAME_MODE_KEY: &str = r"reg|game_mode|hkcu\software\microsoft\gamebar\autogamemodeenabled";

fn entry(root: &str, path: &str, name: &str, original: Option<RegValue>) -> RegEntry {
    RegEntry {
        device: None,
        root: root.into(),
        path: path.into(),
        name: name.into(),
        original,
        written: None,
        origin: None,
    }
}

/// A registry in a map, keyed case-insensitively.
#[derive(Default)]
struct FakeReg {
    values: HashMap<(String, String, String), RegValue>,
    writes: usize,
    fail_writes_to: Option<String>,
}

fn key(root: &str, path: &str, name: &str) -> (String, String, String) {
    (root.to_ascii_lowercase(), path.to_ascii_lowercase(), name.to_ascii_lowercase())
}

impl FakeReg {
    fn set(&mut self, root: &str, path: &str, name: &str, v: RegValue) {
        self.values.insert(key(root, path, name), v);
    }
    fn get(&self, root: &str, path: &str, name: &str) -> Option<RegValue> {
        self.values.get(&key(root, path, name)).cloned()
    }
}

impl RegAccess for FakeReg {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
        Ok(self.get(root, path, name))
    }
    fn write(&mut self, root: &str, path: &str, name: &str, v: &RegValue, _: bool) -> Result<(), String> {
        if self.fail_writes_to.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Err("access denied".into());
        }
        self.writes += 1;
        self.set(root, path, name, v.clone());
        Ok(())
    }
    fn delete(&mut self, root: &str, path: &str, name: &str) -> Result<(), String> {
        if self.fail_writes_to.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(name)) {
            return Err("access denied".into());
        }
        self.writes += 1;
        self.values.remove(&key(root, path, name));
        Ok(())
    }
}

/// Effects on the fake registries; DNS, power plan and startup just answer.
/// Every call that would go to the administrator helper is counted.
#[derive(Default)]
struct FakeFx {
    reg: FakeReg,
    prio: MemRegistry,
    registry_calls: Vec<String>,
    dns_calls: Vec<String>,
    plan_calls: usize,
    prio_calls: Vec<String>,
    /// Per-user startup switches the migration tried to put back.
    startup_calls: Vec<String>,
    dns_answer: Option<Outcome>,
    /// Item keys this version holds its own record for.
    held: Vec<String>,
    records: Vec<(String, String, Outcome)>,
}

impl FakeFx {
    /// Requests that would have reached the administrator helper.
    fn helper_requests(&self) -> usize {
        let hklm = self.registry_calls.iter().filter(|c| !c.starts_with("game_mode")).count();
        hklm + self.dns_calls.len() + self.plan_calls + self.prio_calls.len()
    }
}

impl Effects for FakeFx {
    fn registry(&mut self, id: &str, e: &RegEntry) -> Outcome {
        self.registry_calls.push(format!("{id}:{}", e.name));
        restore_registry(&mut self.reg, id, &e.root, &e.path, &e.name, e.original.as_ref())
    }
    fn startup(&mut self, id: &str, _recorded: &str) -> Outcome {
        self.startup_calls.push(id.into());
        Outcome::Restored("starts with Windows again".into())
    }
    fn power_plan(&mut self, _c: Option<&str>, _p: Option<&str>) -> Outcome {
        self.plan_calls += 1;
        Outcome::LeftChanged("the active power plan isn't the one Warden set".into())
    }
    fn dns(&mut self, guid: &str) -> Outcome {
        self.dns_calls.push(guid.into());
        self.dns_answer.clone().unwrap_or(Outcome::Restored("DNS set to automatic (DHCP)".into()))
    }
    fn game_priority(&mut self, exe: &str, wrote: Option<u32>, pending: Option<u32>) -> Outcome {
        self.prio_calls.push(exe.into());
        restore_game_priority(&mut self.prio, exe, wrote, pending)
    }
    fn held_now(&mut self, item: &Item) -> bool {
        self.held.contains(&item_key(item))
    }
    fn record(&mut self, _k: ChangeKind, target: &str, name: &str, _o: &str, outcome: &Outcome, _since: u64) {
        self.records.push((target.into(), name.into(), outcome.clone()));
    }
    /// Like History: the latest record for this item, if it isn't a failure.
    fn already_recorded(&mut self, _k: ChangeKind, target: &str, name: &str, _since: u64) -> bool {
        self.records.iter().rev().find(|(t, n, _)| t == target && n == name).is_some_and(|(_, _, o)| o.resolved())
    }
}

// ---------------------------------------------------------------------------
// Registry rules
// ---------------------------------------------------------------------------

#[test]
fn a_non_catalogue_original_is_never_written_the_windows_default_is() {
    let mut reg = FakeReg::default();
    reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2)); // Warden's value
    let o = restore_registry(&mut reg, "hags", "HKLM", GD, "HwSchMode", Some(&RegValue::Dword(0x41)));
    assert!(matches!(&o, Outcome::Restored(m) if m.contains("Windows' default")), "{o:?}");
    assert_eq!(reg.get("HKLM", GD, "HwSchMode"), None, "HAGS default: absent (Windows decides)");

    reg.set("HKLM", PROFILE, "NetworkThrottlingIndex", RegValue::Dword(0xFFFF_FFFF));
    let o = restore_registry(
        &mut reg,
        "network_throttling",
        "HKLM",
        PROFILE,
        "NetworkThrottlingIndex",
        Some(&RegValue::Sz("x".into())),
    );
    assert!(matches!(o, Outcome::Restored(_)));
    assert_eq!(reg.get("HKLM", PROFILE, "NetworkThrottlingIndex"), Some(RegValue::Dword(10)));

    // An original in the allowed set is put back as it was.
    reg.set("HKLM", PROFILE, "NetworkThrottlingIndex", RegValue::Dword(0xFFFF_FFFF));
    let o = restore_registry(&mut reg, "network_throttling", "HKLM", PROFILE, "NetworkThrottlingIndex", None);
    assert_eq!(o, Outcome::Restored("set back to (not set)".into()));
    assert_eq!(reg.get("HKLM", PROFILE, "NetworkThrottlingIndex"), None);
}

/// Review M1 (b): the values that slow the PC down are outside every allowed
/// set, so the helper's own restore (`exec` runs `restore_registry`) never
/// writes them, whatever the record claims. Where Warden's value is Windows'
/// default there is nothing to undo.
#[test]
fn degrading_values_are_never_put_back_by_the_helpers_restore() {
    let class = format!(r"{}\0007", crate::hw::NET_CLASS);
    let mut reg = FakeReg::default();

    // TRIM off: Warden's 0 is Windows' default, so nothing is written.
    reg.set("HKLM", FS, "DisableDeleteNotification", RegValue::Dword(0));
    let o = restore_registry(&mut reg, "fix_trim", "HKLM", FS, "DisableDeleteNotification", Some(&RegValue::Dword(1)));
    assert!(matches!(&o, Outcome::NotApplicable(m) if m.contains("nothing to undo")), "{o:?}");
    assert_eq!(reg.get("HKLM", FS, "DisableDeleteNotification"), Some(RegValue::Dword(0)));

    // RSS off: refused; removing Warden's value is the only restore.
    reg.set("HKLM", &class, "*RSS", RegValue::Sz("1".into()));
    let o = restore_registry(&mut reg, "nic_rss_on", "HKLM", &class, "*RSS", Some(&RegValue::Sz("0".into())));
    assert!(matches!(o, Outcome::LeftUnverifiable(_)), "{o:?}");
    assert_eq!(reg.get("HKLM", &class, "*RSS"), Some(RegValue::Sz("1".into())));

    // HAGS forced off: never written; the Windows default (absent) is.
    reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    let o = restore_registry(&mut reg, "hags", "HKLM", GD, "HwSchMode", Some(&RegValue::Dword(1)));
    assert!(matches!(&o, Outcome::Restored(m) if m.contains("Windows' default")), "{o:?}");
    assert_eq!(reg.get("HKLM", GD, "HwSchMode"), None);
    assert_eq!(reg.writes, 1, "only the HAGS default was written");

    // No allowed set holds a degrading value.
    for (id, path, name, bad) in [
        ("fix_trim", FS, "DisableDeleteNotification", RegValue::Dword(1)),
        ("nic_rss_on", class.as_str(), "*RSS", RegValue::Sz("0".into())),
        ("nic_rss_on", class.as_str(), "*RSS", RegValue::Dword(0)),
        ("hags", GD, "HwSchMode", RegValue::Dword(1)),
    ] {
        let Some(ValueRule::Whole { known, default, .. }) = crate::tweaks::legacy_value_rule(id, "HKLM", path, name)
        else {
            panic!("{id}: no rule")
        };
        assert!(!known.contains(&Some(bad.clone())), "{id}: {bad:?} allowed");
        assert_ne!(default, Some(Some(bad)), "{id}");
    }

    // The 0.7.0 protected-store path uses the same sets: a moved TRIM-off
    // record is dropped (nothing to undo), never kept for a restore of 1.
    let mut b = Backup::default();
    b.tweaks.insert("fix_trim".into(), vec![entry("HKLM", FS, "DisableDeleteNotification", Some(RegValue::Dword(1)))]);
    let notes = screen_moved_records(&mut b, "fix_trim", |_, _, _| Ok(Some(RegValue::Dword(0))));
    assert!(notes.is_empty() && !b.has("fix_trim"), "{notes:?}");
}

#[test]
fn no_known_original_and_no_default_leaves_the_value() {
    let class = format!(r"{}\0007", crate::hw::NET_CLASS);
    let mut reg = FakeReg::default();
    reg.set("HKLM", &class, "*EEE", RegValue::Sz("0".into()));
    let o = restore_registry(&mut reg, "nic_eee_off", "HKLM", &class, "*EEE", Some(&RegValue::Sz("99".into())));
    assert!(matches!(o, Outcome::LeftUnverifiable(_)), "{o:?}");
    assert_eq!(reg.writes, 0);
    assert_eq!(reg.get("HKLM", &class, "*EEE"), Some(RegValue::Sz("0".into())));
}

#[test]
fn a_drifted_live_value_is_left_as_it_is() {
    let mut reg = FakeReg::default();
    reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(1)); // the user turned it off since
    let o = restore_registry(&mut reg, "hags", "HKLM", GD, "HwSchMode", Some(&RegValue::Dword(1)));
    assert!(matches!(&o, Outcome::LeftChanged(m) if m.contains("is 1 now")), "{o:?}");
    // Removed since: also left.
    let o = restore_registry(&mut reg, "game_mode", "HKCU", GAMEBAR, "AutoGameModeEnabled", Some(&RegValue::Dword(0)));
    assert!(matches!(o, Outcome::LeftChanged(_)));
    assert_eq!(reg.writes, 0);
}

#[test]
fn a_target_outside_the_catalogue_never_reaches_the_registry() {
    let mut f = LegacyFile::default();
    f.tweaks.insert(
        "hags".into(),
        vec![entry(
            "HKLM",
            r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\sethc.exe",
            "Debugger",
            Some(RegValue::Sz(r"C:\evil.exe".into())),
        )],
    );
    f.tweaks.insert("made_up".into(), vec![entry("HKLM", r"SYSTEM\X", "ImagePath", Some(RegValue::Sz("x".into())))]);
    let mut fx = FakeFx::default();
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::Nothing);
    assert!(fx.registry_calls.is_empty(), "never sent anywhere: {:?}", fx.registry_calls);
    assert_eq!(fx.reg.writes, 0);
    assert_eq!(n.left.len(), 2, "{n:?}");
    assert!(n.left.iter().any(|l| l.contains("Debugger") && l.contains("left it alone")), "{n:?}");
    assert!(f.tweaks.is_empty(), "left by rule: resolved");
}

#[test]
fn per_user_settings_strings_keep_the_users_other_entries() {
    let mut reg = FakeReg::default();
    let dx = r"Software\Microsoft\DirectX\UserGpuPreferences";
    reg.set(
        "HKCU",
        dx,
        "DirectXUserGlobalSettings",
        RegValue::Sz("VRROptimizeEnable=1;SwapEffectUpgradeEnable=1;".into()),
    );
    let o = restore_registry(&mut reg, "windowed_opt", "HKCU", dx, "DirectXUserGlobalSettings", None);
    assert!(matches!(o, Outcome::Restored(_)), "{o:?}");
    assert_eq!(reg.get("HKCU", dx, "DirectXUserGlobalSettings"), Some(RegValue::Sz("VRROptimizeEnable=1;".into())));
    // Planted original with another value for Warden's key: not one Warden knows, so the key is removed.
    reg.set("HKCU", dx, "C:\\g.exe", RegValue::Sz("GpuPreference=2;".into()));
    let id = crate::gpu_pref::id_for("C:\\g.exe");
    let o = restore_registry(&mut reg, &id, "HKCU", dx, "C:\\g.exe", Some(&RegValue::Sz("GpuPreference=9;".into())));
    assert!(matches!(o, Outcome::Restored(_)), "{o:?}");
    assert_eq!(reg.get("HKCU", dx, "C:\\g.exe"), None);
}

#[test]
fn decisions_are_pure_and_strict() {
    use RegValue::Dword;
    let known = [None, Some(Dword(1)), Some(Dword(2))];
    assert_eq!(decide_whole(&[Dword(2)], &known, Some(&None), None, Some(&Dword(1))), WholePlan::Changed);
    assert_eq!(
        decide_whole(&[Dword(2)], &known, Some(&None), Some(&Dword(2)), None),
        WholePlan::Restore { target: None, used_default: false }
    );
    assert_eq!(decide_whole(&[Dword(2)], &known, None, Some(&Dword(2)), Some(&Dword(7))), WholePlan::UnknownOriginal);
    assert_eq!(decide_entry("K", "1", &["0", "1"], Some(&RegValue::Sz("K=0;".into())), None), Err(()));
    assert_eq!(decide_entry("K", "1", &["0", "1"], Some(&RegValue::Sz("K=1;".into())), None), Ok(None));
}

// ---------------------------------------------------------------------------
// DNS
// ---------------------------------------------------------------------------

fn dns_record(servers: &[&str]) -> LegacyDns {
    LegacyDns {
        guid: "{00000000-0000-0000-0000-0000000000AB}".into(),
        alias: "Ethernet".into(),
        v4_static: servers.iter().map(|s| s.to_string()).collect(),
        v6_static: vec![],
    }
}

const DNS_KEY: &str = "dns|{00000000-0000-0000-0000-0000000000ab}";

#[test]
fn a_planted_dns_original_is_never_applied_only_shown() {
    let mut f = LegacyFile::default();
    f.dns.push(dns_record(&["203.0.113.66", "not-an-ip'; rm x"]));
    let mut fx = FakeFx::default();
    // Never on its own (review M1 (c)).
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::Nothing);
    assert!(fx.dns_calls.is_empty() && fx.records.is_empty(), "waits for the user's choice");
    assert_eq!(n.waiting, vec!["DNS servers (Ethernet)".to_string()]);
    assert_eq!(f.dns.len(), 1);
    // The user chose it: only the adapter id travels.
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::One(DNS_KEY));
    assert_eq!(fx.dns_calls, vec!["{00000000-0000-0000-0000-0000000000AB}".to_string()]);
    assert!(n.needs_you.iter().any(|l| l.contains("203.0.113.66") && l.contains("enter them again")), "{n:?}");
    assert!(!n.needs_you.iter().any(|l| l.contains("rm x")), "only valid addresses are shown");
    let (_, _, o) = &fx.records[0];
    assert!(matches!(o, Outcome::Restored(m) if m.contains("203.0.113.66") && m.contains("never puts servers")));
    assert!(f.dns.is_empty());
}

/// Review F3: the listed servers are shown whatever the outcome, never applied.
#[test]
fn listed_dns_servers_are_shown_for_every_outcome() {
    for answer in [
        Outcome::NotApplicable("this network adapter is no longer on this PC".into()),
        Outcome::NotApplicable("DNS is already automatic (DHCP)".into()),
        Outcome::LeftChanged("DNS uses other servers now (9.9.9.9)".into()),
        Outcome::Failed("Administrator rights are needed to change DNS.".into()),
    ] {
        let mut f = LegacyFile::default();
        f.dns.push(dns_record(&["203.0.113.66"]));
        let mut fx = FakeFx { dns_answer: Some(answer.clone()), ..Default::default() };
        let n = process(&mut f, &mut fx, |_| Ok(()), Pick::One(DNS_KEY));
        assert!(n.needs_you.iter().any(|l| l.contains("203.0.113.66") && l.contains("enter them again")), "{n:?}");
        let (_, _, o) = &fx.records[0];
        assert!(o.message().contains("203.0.113.66") && o.message().starts_with(answer.message()), "{o:?}");
        assert_eq!(std::mem::discriminant(o), std::mem::discriminant(&answer), "the outcome itself is unchanged");
    }
}

#[test]
fn dns_plan_uses_only_the_live_servers() {
    use crate::net_dns::{older_dns_plan, OlderDnsPlan};
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(older_dns_plan(&[], &[]), OlderDnsPlan::AlreadyAutomatic);
    assert_eq!(older_dns_plan(&s(&["1.1.1.1", "1.0.0.1"]), &[]), OlderDnsPlan::ToAutomatic, "Cloudflare preset");
    assert_eq!(older_dns_plan(&s(&["203.0.113.66"]), &[]), OlderDnsPlan::Changed, "not a preset: left");
    assert_eq!(older_dns_plan(&s(&["1.0.0.1", "1.1.1.1"]), &[]), OlderDnsPlan::Changed, "order counts");
}

// ---------------------------------------------------------------------------
// Power plan
// ---------------------------------------------------------------------------

#[test]
fn power_plan_goes_back_only_from_wardens_plan_to_a_known_plan() {
    use crate::tweaks::{BALANCED_GUID, HIGH_PERF_GUID};
    let copy = "11111111-2222-3333-4444-555555555555";
    let mine = "99999999-2222-3333-4444-555555555555";
    let list = format!(
        "Power Scheme GUID: {BALANCED_GUID}  (Balanced)\nPower Scheme GUID: {copy}  (Ultimate Performance) *\nPower Scheme GUID: {mine}  (My plan)\n"
    );
    let ult = Some("Ultimate Performance");
    // Warden's copy active, recorded previous exists: back to it, copy removed.
    assert_eq!(plan_decision(copy, &list, ult, Some(copy), Some(mine)), Ok((mine.to_string(), Some(copy.to_string()))));
    // Recorded previous that doesn't exist and isn't built in: Balanced.
    let gone = "deadbeef-2222-3333-4444-555555555555";
    assert_eq!(plan_decision(copy, &list, ult, Some(copy), Some(gone)).unwrap().0, BALANCED_GUID);
    // Junk previous: Balanced.
    assert_eq!(plan_decision(copy, &list, ult, Some(copy), Some("x'; y")).unwrap().0, BALANCED_GUID);
    // Another plan active now: left.
    assert!(matches!(plan_decision(mine, &list, ult, Some(copy), None), Err(Outcome::LeftChanged(_))));
    // Planted "created" naming the user's own plan: not Warden's copy, left.
    assert!(matches!(plan_decision(mine, &list, ult, Some(mine), None), Err(Outcome::LeftUnverifiable(_))));
    // No copy recorded: Warden's plan was High performance.
    assert_eq!(plan_decision(HIGH_PERF_GUID, &list, ult, None, None), Ok((BALANCED_GUID.to_string(), None)));
    // Review L1: the same check guards the Revert path's delete.
    assert!(crate::tweaks::is_ultimate_copy(&list, ult, copy));
    assert!(!crate::tweaks::is_ultimate_copy(&list, ult, mine), "the user's own plan is never deleted");
    assert!(!crate::tweaks::is_ultimate_copy(&list, None, copy), "unconfirmed: not deleted");
    assert!(!crate::tweaks::is_ultimate_copy(&list, ult, crate::tweaks::ULTIMATE_GUID));
}

// ---------------------------------------------------------------------------
// Per-game CPU priority of Warden 0.4 to 0.6 (review M3)
// ---------------------------------------------------------------------------

const GAME: &str = "game.exe";

fn ifeo_with(v: Option<Val>) -> MemRegistry {
    use crate::priority::ownership::{exe_key, perf_key, IFEO};
    let mut r = MemRegistry::default().with_key(IFEO);
    r.add_key(&perf_key(GAME));
    // Values that aren't Warden's: never touched.
    r.put(&exe_key(GAME), "Debugger", Val::Other("REG_SZ \"C:\\dbg.exe\"".into()));
    r.put(&exe_key(GAME), "UseFilter", Val::Dword(1));
    if let Some(v) = v {
        r.put(&perf_key(GAME), "CpuPriorityClass", v);
    }
    r
}

#[test]
fn an_older_priority_is_removed_only_while_it_is_still_wardens() {
    use crate::priority::ownership::{exe_key, perf_key, ABOVE_NORMAL, HIGH};
    // Still the value that version wrote: removed, nothing else touched.
    let mut r = ifeo_with(Some(Val::Dword(HIGH)));
    let o = restore_game_priority(&mut r, GAME, Some(HIGH), None);
    assert!(matches!(o, Outcome::Restored(_)), "{o:?}");
    assert_eq!(r.get(&perf_key(GAME), "CpuPriorityClass"), None);
    assert_eq!(r.get(&exe_key(GAME), "UseFilter"), Some(Val::Dword(1)));
    assert!(r.get(&exe_key(GAME), "Debugger").is_some());
    assert!(!r.has_key(&perf_key(GAME)), "the empty PerfOptions key is removed");
    assert!(r.has_key(&exe_key(GAME)), "the program's key still has other values");

    // Another value now: left, with where it is.
    let mut r = ifeo_with(Some(Val::Dword(ABOVE_NORMAL)));
    let o = restore_game_priority(&mut r, GAME, Some(HIGH), None);
    assert!(matches!(&o, Outcome::LeftChanged(m) if m.contains("PerfOptions\\CpuPriorityClass")), "{o:?}");
    assert_eq!(r.get(&perf_key(GAME), "CpuPriorityClass"), Some(Val::Dword(ABOVE_NORMAL)));
    // A value Warden never writes, even if the record claims it.
    let mut r = ifeo_with(Some(Val::Dword(5)));
    assert!(matches!(restore_game_priority(&mut r, GAME, Some(5), None), Outcome::LeftChanged(_)));
    assert!(matches!(restore_game_priority(&mut r, GAME, None, None), Outcome::LeftChanged(_)));
    assert!(r.log.is_empty(), "{:?}", r.log);
    // Gone already: nothing to do.
    let mut r = ifeo_with(None);
    assert!(matches!(restore_game_priority(&mut r, GAME, Some(HIGH), None), Outcome::NotApplicable(_)));
    // A 0.3 list entry (no value recorded): High or Above normal only.
    let mut r = ifeo_with(Some(Val::Dword(ABOVE_NORMAL)));
    assert!(matches!(restore_game_priority(&mut r, GAME, None, None), Outcome::Restored(_)));
    // A name that isn't a program file never reaches the registry.
    let mut r = ifeo_with(Some(Val::Dword(HIGH)));
    assert!(matches!(restore_game_priority(&mut r, r"..\x.exe", None, None), Outcome::LeftUnverifiable(_)));
    assert!(r.log.is_empty());
}

#[test]
fn older_priority_entries_are_listed_and_wait_for_the_user() {
    use crate::priority::ownership::{perf_key, Origin as BookOrigin, Prior, Record, HIGH};
    let mut f = LegacyFile::default();
    f.priority.entries.push(crate::priority::Entry::Record(Record {
        exe: GAME.into(),
        wrote: HIGH,
        pending: None,
        prior: Prior::Absent { exe_key_existed: true, perf_key_existed: false },
        origin: BookOrigin::V04,
    }));
    f.game_priorities.push("other.exe".into());
    let mut fx = FakeFx { prio: ifeo_with(Some(Val::Dword(HIGH))), ..Default::default() };
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::Nothing);
    assert_eq!(n.waiting, vec!["CPU priority for game.exe".to_string(), "CPU priority for other.exe".to_string()]);
    assert!(fx.prio_calls.is_empty());
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::One("priority|game.exe"));
    assert_eq!(fx.prio_calls, vec![GAME.to_string()]);
    assert_eq!(n.undone.len(), 1, "{n:?}");
    assert_eq!(fx.prio.get(&perf_key(GAME), "CpuPriorityClass"), None);
    assert!(f.priority.entries.is_empty() && f.game_priorities == vec!["other.exe".to_string()]);
}

// ---------------------------------------------------------------------------
// Files: set aside, the user's choice, retry, idempotence, 0.7 upgrades
// ---------------------------------------------------------------------------

fn write(p: &Path, s: &str) {
    std::fs::write(p, s).unwrap();
}

const V06_BACKUP: &str = r#"{"version":1,"tweaks":{
  "hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1}}],
  "game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]},
  "extras":{"startup_approved:RunMachine|Vendor":"absent"}}"#;

#[test]
fn records_are_set_aside_then_the_old_files_are_gone_and_other_data_stays() {
    let _d = crate::util::scratch_data_dir("pre07-quarantine");
    let user = crate::backup::backup_path();
    let dir = user.parent().unwrap().to_path_buf();
    write(&user, V06_BACKUP);
    write(
        &dir.join("dns_backup.json"),
        r#"[{"if_index":7,"alias":"Ethernet","guid":"{00000000-0000-0000-0000-0000000000AB}","v4_static":["203.0.113.66"],"v6_static":[]}]"#,
    );
    write(&dir.join("settings.json"), r#"{"theme":"dark"}"#);
    write(&dir.join("history.json"), r#"{"version":1,"next_id":1,"entries":[]}"#);
    quarantine(&user).unwrap();
    assert!(!user.exists() && !dir.join("dns_backup.json").exists());
    let f = load_legacy(&dir.join(LEGACY_FILE)).unwrap().unwrap();
    assert_eq!(f.tweaks["hags"][0].original, Some(RegValue::Dword(1)));
    assert_eq!(f.dns[0].v4_static, vec!["203.0.113.66".to_string()]);
    assert!(f.set_aside_at > 0);
    assert_eq!(std::fs::read_to_string(dir.join("settings.json")).unwrap(), r#"{"theme":"dark"}"#);
    assert!(dir.join("history.json").exists());
    // Nothing older is used by this version's backup.
    assert!(Backup::load().tweaks.is_empty());
    // Idempotent.
    let before = std::fs::read(dir.join(LEGACY_FILE)).unwrap();
    quarantine(&user).unwrap();
    assert_eq!(std::fs::read(dir.join(LEGACY_FILE)).unwrap(), before);
}

#[test]
fn store_setup_never_moves_older_records_in() {
    let _d = crate::util::scratch_data_dir("pre07-setup");
    let user = crate::backup::backup_path();
    write(&user, V06_BACKUP);
    crate::backup::ensure_store().unwrap();
    let m = std::fs::read_to_string(crate::backup::machine_file_path()).unwrap();
    assert!(!m.contains("HwSchMode"), "nothing moved into the protected store: {m}");
    assert!(user.with_file_name(LEGACY_FILE).exists(), "set aside for the migration instead");
    assert!(!user.exists());
    let b = Backup::load();
    assert!(!b.has("hags") && !b.has("game_mode") && b.stray.is_none());
}

/// Review M1 (a): a `legacy-backup.json` any program could have written (on
/// a fresh install, with no older version ever there) leads to no request to
/// the administrator helper at start-up, nor on any later start. Each
/// machine-wide record only waits for the user's choice; the user is told
/// once (review L2).
#[test]
fn a_planted_file_causes_no_helper_request_without_the_users_choice() {
    let _d = crate::util::scratch_data_dir("pre07-planted");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    std::fs::create_dir_all(lpath.parent().unwrap()).unwrap();
    write(
        &lpath,
        r#"{"version":1,"tweaks":{
          "fix_trim":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\FileSystem","name":"DisableDeleteNotification","original":{"Dword":1}}],
          "hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1}}]},
          "extras":{"power_plan.created":"11111111-2222-3333-4444-555555555555"},
          "game_priorities":["game.exe"],
          "dns":[{"guid":"{00000000-0000-0000-0000-0000000000AB}","alias":"Ethernet","v4_static":[],"v6_static":[]}]}"#,
    );
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", FS, "DisableDeleteNotification", RegValue::Dword(0));
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));

    let n = run_with(&user, &mut fx).unwrap();
    assert_eq!(fx.helper_requests(), 0, "nothing reached the helper: {:?}", fx.registry_calls);
    assert!(fx.records.is_empty(), "nothing done, nothing recorded");
    assert_eq!(n.waiting.len(), 5, "{n:?}");
    assert!(n.ask && n.should_show(), "told once");
    assert_eq!(fx.reg.get("HKLM", FS, "DisableDeleteNotification"), Some(RegValue::Dword(0)));
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(2)));

    // Every later start: still nothing sent, and no notice (no prompt of any kind).
    for _ in 0..2 {
        let n = run_with(&user, &mut fx).unwrap();
        assert_eq!(fx.helper_requests(), 0);
        assert!(!n.ask && !n.should_show(), "{n:?}");
        assert_eq!(n.waiting.len(), 5, "still listed for the user's own action");
    }
    assert!(lpath.exists(), "kept until the user chooses");
}

/// Review L2: the user chose Restore but declined Windows' prompt (here: the
/// write fails). The record stays waiting, and later starts neither send it
/// again nor show the notice; the user can try again themselves.
#[test]
fn a_failed_or_declined_restore_waits_for_the_user_and_never_prompts_at_start() {
    let _d = crate::util::scratch_data_dir("pre07-declined");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));

    let n = run_with(&user, &mut fx).unwrap();
    assert!(fx.registry_calls.is_empty(), "nothing undone at start, per-user included");
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(1)));
    assert!(n.undone.is_empty(), "{n:?}");
    assert_eq!(n.left.len(), 1, "the all-users startup entry is left and named");
    assert_eq!(n.waiting.len(), 2, "{n:?}");
    assert!(n.waiting.iter().any(|w| w.contains("HwSchMode")), "{n:?}");
    assert!(n.waiting.iter().any(|w| w.contains("AutoGameModeEnabled")), "{n:?}");

    fx.reg.fail_writes_to = Some("HwSchMode".into());
    let (ok, text) = choose_with(&user, &mut fx, HAGS_KEY, true);
    assert!(!ok && text.contains("access denied") && !text.contains("tries again"), "{text}");
    assert!(load_legacy(&lpath).unwrap().unwrap().tweaks.contains_key("hags"), "still waiting");

    fx.registry_calls.clear();
    let n = run_with(&user, &mut fx).unwrap();
    assert!(fx.registry_calls.is_empty(), "never sent at start");
    assert!(!n.should_show(), "{n:?}");

    // The user tries again: done, once.
    fx.reg.fail_writes_to = None;
    let (ok, text) = choose_with(&user, &mut fx, HAGS_KEY, true);
    assert!(ok && text.contains("Windows' default"), "{text}");
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), None, "the default, never the record's 1");
    assert!(lpath.exists(), "Game Mode still waits for the user");
    let (ok, _) = choose_with(&user, &mut fx, GAME_MODE_KEY, false);
    assert!(ok);
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(1)), "kept, as chosen");
    assert!(!lpath.exists(), "deleted once everything is resolved");
    assert!(run_with(&user, &mut fx).is_none());
    let (ok, text) = choose_with(&user, &mut fx, HAGS_KEY, true);
    assert!(ok && text.contains("Nothing"), "{text}");
}

#[test]
fn leaving_a_setting_as_it_is_records_it_and_changes_nothing() {
    let _d = crate::util::scratch_data_dir("pre07-leave");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    run_with(&user, &mut fx).unwrap();
    let writes = fx.reg.writes;
    let (ok, text) = choose_with(&user, &mut fx, HAGS_KEY, false);
    assert!(ok && text.contains("as you chose"), "{text}");
    assert_eq!(fx.reg.writes, writes);
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(2)));
    assert!(fx.records.iter().any(|(t, _, o)| t == "hags" && matches!(o, Outcome::Kept(_))));
    assert!(lpath.exists(), "the per-user Game Mode record still waits");
    let (ok, _) = choose_with(&user, &mut fx, GAME_MODE_KEY, false);
    assert!(ok);
    assert_eq!(fx.reg.writes, writes, "keeping changes nothing");
    assert!(fx.records.iter().any(|(t, _, o)| t == "game_mode" && matches!(o, Outcome::Kept(_))));
    assert!(!lpath.exists());
}

/// Review M4: this version keeps its own record for the same setting (the
/// user changed it after the upgrade): the older record is set aside, never
/// used, and says why.
#[test]
fn an_older_record_never_overrides_this_versions_record() {
    let _d = crate::util::scratch_data_dir("pre07-held");
    let user = crate::backup::backup_path();
    write(&user, V06_BACKUP);
    let mut fx = FakeFx { held: vec![HAGS_KEY.into(), DNS_KEY.into()], ..Default::default() };
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    let n = run_with(&user, &mut fx).unwrap();
    assert_eq!(n.waiting, vec!["Windows Game Mode (AutoGameModeEnabled)".to_string()], "only the per-user one");
    assert!(n.left.iter().any(|l| l.contains("HwSchMode") && l.contains("keeps its own record")), "{n:?}");
    assert!(!fx.registry_calls.iter().any(|c| c.starts_with("hags")));
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(2)));
    // The user keeps Game Mode as it is: only the record for reference stays.
    assert!(choose_with(&user, &mut fx, GAME_MODE_KEY, false).0);

    // Review L-N2: the message says what Revert restores, and the older
    // record is kept for reference (never processed again), not deleted.
    let line = n.left.iter().find(|l| l.contains("HwSchMode")).unwrap();
    assert!(line.contains("puts back the value it had before this version of Warden changed it"), "{line}");
    assert!(line.contains("set aside for reference"), "{line}");
    let lpath = user.with_file_name(LEGACY_FILE);
    let f = load_legacy(&lpath).unwrap().expect("kept while it holds a record for reference");
    assert!(items(&f).is_empty(), "nothing left to process");
    assert_eq!(f.set_aside.len(), 1, "{:?}", f.set_aside);
    assert_eq!(f.set_aside[0].key, HAGS_KEY);
    assert!(f.set_aside[0].original.contains('1'), "{:?}", f.set_aside[0]);
    assert!(!pending(), "a record kept for reference is no change still in effect");
    let calls = fx.registry_calls.len();
    assert!(run_with(&user, &mut fx).is_none(), "nothing to tell again");
    assert_eq!(fx.registry_calls.len(), calls);
    assert_eq!(load_legacy(&lpath).unwrap().unwrap().set_aside.len(), 1, "still kept");

    // The same rule, pure (also run by the helper itself).
    let mut b = Backup::default();
    let mut mine = entry("hklm", &GD.to_ascii_lowercase(), "hwschmode", Some(RegValue::Dword(1)));
    mine.origin = Some(Origin::Current);
    b.tweaks.insert("hags".into(), vec![mine]);
    let hags = Item::Registry { id: "hags".into(), entry: entry("HKLM", GD, "HwSchMode", None) };
    assert!(held_by(&b, &[], &hags));
    let dns = Item::Dns(dns_record(&[]));
    assert!(held_by(&b, &["{00000000-0000-0000-0000-0000000000ab}".to_string()], &dns));
    assert!(!held_by(&b, &[], &dns));
    let plan = Item::PowerPlan { created: None, previous: None };
    assert!(!held_by(&b, &[], &plan));
    b.extras.insert(crate::tweaks::EXTRA_PREV_PLAN.into(), "x".into());
    assert!(held_by(&b, &[], &plan));
}

/// `--revert-all` and the window start run the migration first: with
/// Warden's protected backup damaged it restores nothing, keeps the older
/// records and says why; the user's choice is refused the same way.
#[test]
fn a_damaged_backup_pauses_the_migration() {
    let _d = crate::util::scratch_data_dir("pre07-damaged");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    crate::backup::ensure_store().unwrap();
    let cut = r#"{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root"#;
    std::fs::write(crate::backup::machine_file_path(), cut).unwrap();
    let before = std::fs::read(&lpath).unwrap();
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));

    let n = run_with(&user, &mut fx).unwrap();
    assert!(n.retry && n.needs_you.iter().any(|l| l.contains("damaged")), "{n:?}");
    assert!(fx.registry_calls.is_empty() && fx.dns_calls.is_empty() && fx.records.is_empty());
    let (ok, text) = choose_with(&user, &mut fx, HAGS_KEY, true);
    assert!(!ok && text.contains("damaged"), "{text}");
    assert!(fx.registry_calls.is_empty());
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(2)), "nothing restored");
    assert_eq!(std::fs::read(&lpath).unwrap(), before, "older records kept");
    assert_eq!(std::fs::read_to_string(crate::backup::machine_file_path()).unwrap(), cut);
}

/// 0.9.0: per-user records wait for the user like machine-wide ones. A
/// failed restore the user chose keeps the record waiting; later starts
/// neither try it again nor show the notice, and the user's next try
/// finishes it cleanly.
#[test]
fn a_per_user_failure_keeps_the_record_waiting_and_the_users_retry_finishes_cleanly() {
    let _d = crate::util::scratch_data_dir("pre07-retry");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));
    fx.reg.fail_writes_to = Some("AutoGameModeEnabled".into());

    let n = run_with(&user, &mut fx).unwrap();
    assert!(!n.retry && fx.registry_calls.is_empty(), "{n:?}");
    assert_eq!(fx.records.len(), 1, "only the all-users startup entry (left by rule)");

    let (ok, text) = choose_with(&user, &mut fx, GAME_MODE_KEY, true);
    assert!(!ok && text.contains("access denied") && !text.contains("tries again"), "{text}");
    let left = load_legacy(&lpath).unwrap().expect("kept while something failed");
    assert!(left.tweaks.contains_key("game_mode") && left.tweaks.contains_key("hags"));
    assert_eq!(fx.records.len(), 2, "the failure is in History");

    // Next start: nothing is tried again on its own, and no notice.
    fx.reg.fail_writes_to = None;
    fx.registry_calls.clear();
    let n = run_with(&user, &mut fx).unwrap();
    assert!(fx.registry_calls.is_empty(), "never tried again at start");
    assert!(!n.should_show() && n.waiting.len() == 2, "{n:?}");

    // The user tries again.
    let (ok, text) = choose_with(&user, &mut fx, GAME_MODE_KEY, true);
    assert!(ok, "{text}");
    assert_eq!(fx.registry_calls, vec!["game_mode:AutoGameModeEnabled".to_string()]);
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(0)));
    assert_eq!(fx.records.len(), 3);
    assert!(lpath.exists(), "HAGS still waits for the user's choice");
}

/// 0.9.0 ("nothing is applied without your say"): at start, no per-user
/// record is written either (registry values under HKCU and per-user
/// startup switches), on the first start or any later one. They wait for the
/// user's choice, are told about once, and are put back only when chosen.
#[test]
fn no_per_user_write_happens_at_startup() {
    let _d = crate::util::scratch_data_dir("pre07-per-user-waits");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(
        &user,
        r#"{"version":1,"tweaks":{
  "game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]},
  "extras":{"startup_approved:RunUser|App":"absent"}}"#,
    );
    let mut fx = FakeFx::default();
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));

    let n = run_with(&user, &mut fx).unwrap();
    assert!(fx.registry_calls.is_empty() && fx.startup_calls.is_empty(), "nothing written at start");
    assert_eq!(fx.reg.writes, 0);
    assert!(fx.records.is_empty(), "nothing done, nothing recorded");
    assert!(n.undone.is_empty() && n.left.is_empty() && !n.retry, "{n:?}");
    assert_eq!(n.waiting.len(), 2, "{n:?}");
    assert!(n.ask && n.should_show(), "told once");
    for _ in 0..2 {
        let n = run_with(&user, &mut fx).unwrap();
        assert!(fx.registry_calls.is_empty() && fx.startup_calls.is_empty() && fx.reg.writes == 0);
        assert!(!n.should_show() && n.waiting.len() == 2, "no nag at later starts: {n:?}");
    }
    let f = load_legacy(&lpath).unwrap().unwrap();
    assert!(items(&f).iter().all(|i| !machine_wide(i)), "both are per-user");
    assert_eq!(items(&f).len(), 2, "both wait");

    // The user's choice: the startup entry is put back, Game Mode kept.
    let (ok, text) = choose_with(&user, &mut fx, "startup|RunUser|App", true);
    assert!(ok && text.contains("starts with Windows again"), "{text}");
    assert_eq!(fx.startup_calls, vec!["RunUser|App".to_string()]);
    let (ok, _) = choose_with(&user, &mut fx, GAME_MODE_KEY, false);
    assert!(ok);
    assert_eq!(fx.reg.writes, 0, "keeping changes nothing");
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(1)));
    assert!(!lpath.exists());
    assert!(run_with(&user, &mut fx).is_none());
}

/// Review F2: a restore succeeds and is recorded, but saving the reduced file
/// fails. The next start neither writes again nor records or reports the item
/// a second time; it only finishes the clean-up.
#[test]
fn a_save_failure_after_success_is_not_reported_again() {
    let _d = crate::util::scratch_data_dir("pre07-save-fails");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    quarantine(&user).unwrap();
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));

    // The user chose Game Mode: it is restored, then the save fails.
    let mut file = load_legacy(&lpath).unwrap().unwrap();
    let n = process(&mut file, &mut fx, |_| Err("disk full".into()), Pick::One(GAME_MODE_KEY));
    assert!(n.retry && n.undone.len() == 1, "{n:?}");
    assert_eq!(fx.records.len(), 1);
    assert_eq!(fx.reg.writes, 1);
    let kept = load_legacy(&lpath).unwrap().unwrap();
    assert_eq!(items(&kept).len(), 3, "the file still lists the restored item");

    // Next start: the restored item is only dropped, never written or reported again.
    let n = run_with(&user, &mut fx).unwrap();
    assert_eq!(fx.registry_calls, vec!["game_mode:AutoGameModeEnabled".to_string()]);
    assert_eq!(fx.reg.writes, 1, "game mode never again");
    let game_mode = fx.records.iter().filter(|(t, _, _)| t == "game_mode").count();
    assert_eq!(game_mode, 1, "no second History entry: {:?}", fx.records);
    assert!(!n.undone.iter().chain(&n.left).any(|l| l.contains("Game Mode")), "not reported again: {n:?}");

    // The user's choice finishes it; an item already recorded isn't repeated.
    let (ok, _) = choose_with(&user, &mut fx, HAGS_KEY, true);
    assert!(ok);
    assert!(!lpath.exists());
    write(&user, V06_BACKUP);
    let mut fx2 = FakeFx { records: fx.records.clone(), ..Default::default() };
    let n = run_with(&user, &mut fx2);
    assert!(n.is_none_or(|n| !n.should_show()), "nothing new to show");
    assert_eq!(fx2.records.len(), fx.records.len(), "nothing recorded again");
    assert!(fx2.registry_calls.is_empty() && fx2.reg.writes == 0);
    assert!(!lpath.exists(), "the clean-up still finishes");
}

/// Two network adapters changed by an older version: each record is its own.
/// Dealing with the first (restored or kept) must not drop the second one,
/// whose original would be lost without a word.
#[test]
fn the_same_setting_on_two_adapters_is_two_records() {
    let _d = crate::util::scratch_data_dir("pre07-two-adapters");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    let class =
        |n: &str| format!(r"SYSTEM\CurrentControlSet\Control\Class\{{4d36e972-e325-11ce-bfc1-08002be10318}}\{n}");
    let ip = |g: &str| format!(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{g}");
    let (g1, g2) = ("{00000000-0000-0000-0000-0000000000A1}", "{00000000-0000-0000-0000-0000000000A2}");
    let cases = [
        ("nic_eee_off", "*EEE", class("0001"), class("0002"), RegValue::Sz("0".into()), Some(RegValue::Sz("1".into()))),
        ("nagle_off", "TcpAckFrequency", ip(g1), ip(g2), RegValue::Dword(1), None),
    ];
    for (id, name, one, two, wardens, original) in cases {
        for restore_first in [true, false] {
            let mut f = LegacyFile { version: LEGACY_VERSION, set_aside_at: 5, ..Default::default() };
            let entries = [&one, &two].map(|p| entry("HKLM", p, name, original.clone())).to_vec();
            f.tweaks.insert(id.into(), entries);
            save_legacy(&lpath, &f).unwrap();
            let keys: Vec<String> = items(&f).iter().map(item_key).collect();
            let mut fx = FakeFx::default();
            for p in [&one, &two] {
                fx.reg.set("HKLM", p, name, wardens.clone());
            }

            let (ok, text) = choose_with(&user, &mut fx, &keys[0], restore_first);
            assert!(ok, "{text}");
            // The next start: the second one still waits.
            let n = run_with(&user, &mut fx).expect("something is still waiting");
            assert_eq!(n.waiting.len(), 1, "{id}: {n:?}");
            let left = load_legacy(&lpath).unwrap().unwrap();
            assert_eq!(items(&left).iter().map(item_key).collect::<Vec<_>>(), [keys[1].clone()]);

            let (ok, text) = choose_with(&user, &mut fx, &keys[1], true);
            assert!(ok, "{text}");
            assert_eq!(fx.reg.get("HKLM", &two, name), original, "{id}: the second adapter's original is back");
            let first = if restore_first { original.clone() } else { Some(wardens.clone()) };
            assert_eq!(fx.reg.get("HKLM", &one, name), first);
            assert!(!lpath.exists(), "all done");
        }
    }
}

/// A result 0.9.0 recorded, under the name both adapters shared, doesn't
/// count for the adapter still waiting after the update.
#[test]
fn a_result_recorded_by_0_9_0_drops_no_other_adapter() {
    let path = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}\0002";
    let mut f = LegacyFile::default();
    f.tweaks.insert("nic_eee_off".into(), vec![entry("HKLM", path, "*EEE", None)]);
    let shared = format!("{} (*EEE)", tweak_label("nic_eee_off"));
    let mut fx = FakeFx::default();
    fx.records.push(("nic_eee_off".into(), shared, Outcome::Restored("set back".into())));
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::Nothing);
    assert_eq!(n.waiting.len(), 1, "{n:?}");
    assert_eq!(items(&f).len(), 1);
}

/// "Revert everything" leaves a game priority whose record doesn't say what
/// Warden set: it may be the user's own. Choosing that game removes it.
#[test]
fn revert_everything_leaves_priorities_warden_cant_tell_from_the_users() {
    let mut f = LegacyFile { game_priorities: vec!["old.exe".into()], ..Default::default() };
    let mut fx = FakeFx::default();
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::All);
    assert_eq!((n.waiting.len(), n.undone.len()), (1, 0), "{n:?}");
    assert_eq!(items(&f).len(), 1);
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::One("priority|old.exe"));
    assert_eq!(n.waiting.len(), 0, "{n:?}");
    assert!(items(&f).is_empty());
}

/// Two older DNS records can carry the same connection name.
#[test]
fn two_dns_records_with_one_name_are_both_handled() {
    let mut f = LegacyFile::default();
    let other = LegacyDns { guid: "{00000000-0000-0000-0000-0000000000CD}".into(), ..dns_record(&[]) };
    f.dns = vec![dns_record(&[]), other];
    let mut fx = FakeFx::default();
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::One(DNS_KEY));
    assert_eq!(n.undone.len(), 1);
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::Nothing);
    assert_eq!(n.waiting, ["DNS servers (Ethernet)"], "the other one still waits");
    let n = process(&mut f, &mut fx, |_| Ok(()), Pick::All);
    assert_eq!((n.undone.len(), fx.dns_calls.len()), (1, 2));
    assert!(items(&f).is_empty());
}

/// History's side of review F2: only the migration's own final results count,
/// a failure doesn't, and a later failure entry for the same tweak never
/// marks an earlier failed one as handled.
#[test]
fn history_knows_which_older_records_are_done() {
    let _d = crate::util::scratch_data_dir("pre07-history-done");
    let since = 100;
    let resolved = |name: &str| crate::history::migration_resolved(ChangeKind::Tweak, "hags", name, since);
    assert!(!resolved("HAGS (HwSchMode)"));
    let fail = Outcome::Failed("access denied".into());
    let mut live = Live::default();
    live.record(ChangeKind::Tweak, "hags", "HAGS (HwSchMode)", "", &fail, since);
    live.record(ChangeKind::Tweak, "hags", "HAGS (Other)", "", &fail, since);
    assert!(!resolved("HAGS (HwSchMode)"), "a failure is retried");
    live.record(ChangeKind::Tweak, "hags", "HAGS (HwSchMode)", "", &Outcome::Restored("set back to 1".into()), since);
    assert!(resolved("HAGS (HwSchMode)"));
    assert!(!resolved("HAGS (Other)"), "still failed, never marked handled by a later entry");
    assert!(!crate::history::migration_resolved(ChangeKind::Tweak, "hags", "HAGS (HwSchMode)", u64::MAX), "older run");
}

#[test]
fn an_upgrade_from_0_7_changes_nothing() {
    let _d = crate::util::scratch_data_dir("pre07-from-07");
    let user = crate::backup::backup_path();
    crate::backup::ensure_store().unwrap();
    // 0.7's per-user file: format 2, a per-user record with what Warden wrote.
    let text = r#"{"version":2,"tweaks":{"game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0},"written":{"Dword":1}}]}}"#;
    write(&user, text);
    let machine = std::fs::read(crate::backup::machine_file_path()).unwrap();
    let mut fx = FakeFx::default();
    assert!(run_with(&user, &mut fx).is_none());
    assert!(!pending());
    assert_eq!(std::fs::read_to_string(&user).unwrap(), text, "untouched");
    assert_eq!(std::fs::read(crate::backup::machine_file_path()).unwrap(), machine);
    assert!(!user.with_file_name(LEGACY_FILE).exists());
    assert!(fx.records.is_empty() && fx.reg.writes == 0);
    assert!(Backup::load().has("game_mode"), "still managed as before");
}

#[test]
fn an_older_file_is_never_saved_over_before_it_is_set_aside() {
    let _d = crate::util::scratch_data_dir("pre07-guard");
    let user = crate::backup::backup_path();
    write(&user, V06_BACKUP);
    let mut b = Backup::load();
    b.extras.insert("startup_approved:RunUser|x".into(), "absent".into());
    assert_eq!(b.save_split(&user, false).unwrap_err(), NOT_SET_ASIDE);
    assert_eq!(std::fs::read_to_string(&user).unwrap(), V06_BACKUP);
}

// ---------------------------------------------------------------------------
// Item 7: records 0.7.0 moved into the protected store; provenance (M2)
// ---------------------------------------------------------------------------

#[test]
fn moved_records_get_the_same_checks_before_a_revert() {
    let mut b = Backup::default();
    let mut written = entry("HKLM", GD, "HwSchMode", Some(RegValue::Dword(0x41)));
    written.written = Some(RegValue::Dword(2));
    b.tweaks.insert("hags".into(), vec![entry("HKLM", GD, "HwSchMode", Some(RegValue::Dword(0x41)))]);
    // Live is still Warden's: the unknown original becomes the Windows default.
    let notes = screen_moved_records(&mut b, "hags", |_, _, _| Ok(Some(RegValue::Dword(2))));
    assert!(notes.is_empty());
    assert_eq!(b.tweaks["hags"][0].original, None);
    assert_eq!(b.tweaks["hags"][0].written, Some(RegValue::Dword(2)));
    // Changed since: dropped and named.
    b.tweaks.insert("hags".into(), vec![entry("HKLM", GD, "HwSchMode", Some(RegValue::Dword(1)))]);
    let notes = screen_moved_records(&mut b, "hags", |_, _, _| Ok(Some(RegValue::Dword(1))));
    assert_eq!(notes.len(), 1);
    assert!(!b.has("hags"));
    // A record 0.7 made itself (it says what Warden wrote) is left to the normal checks.
    b.tweaks.insert("hags".into(), vec![written]);
    assert!(screen_moved_records(&mut b, "hags", |_, _, _| Ok(Some(RegValue::Dword(2)))).is_empty());
    assert_eq!(b.tweaks["hags"][0].original, Some(RegValue::Dword(0x41)));
    assert!(b.extras.is_empty(), "nothing set aside so far");
}

/// Review M2: the origin decides, never a missing `written` alone. A record
/// this version made keeps its original whole for the Revert even when the
/// note of what Warden wrote couldn't be saved (no catalogue rule needed);
/// only records marked older get the migration's checks.
#[test]
fn provenance_decides_which_records_are_screened() {
    use crate::backup::classify_origin;
    assert_eq!(classify_origin(None, false), Origin::Older, "saved before 0.8.0, nothing noted");
    assert_eq!(classify_origin(None, true), Origin::Current);
    assert_eq!(classify_origin(Some(Origin::Current), false), Origin::Current, "this version, partial save");
    assert_eq!(classify_origin(Some(Origin::Older), true), Origin::Older);

    let dsh = r"SOFTWARE\Policies\Microsoft\Dsh";
    let mut mine = entry("HKLM", dsh, "AllowNewsAndInterests", Some(RegValue::Dword(1)));
    mine.origin = Some(Origin::Current);
    let mut b = Backup::default();
    b.tweaks.insert("policy_widgets".into(), vec![mine]);
    let notes = screen_moved_records(&mut b, "policy_widgets", |_, _, _| Ok(Some(RegValue::Dword(0))));
    assert!(notes.is_empty(), "{notes:?}");
    assert_eq!(b.tweaks["policy_widgets"][0].original, Some(RegValue::Dword(1)), "kept whole");
    assert!(b.extras.is_empty());

    // Records Backup::record_with makes (every Apply) carry the marker.
    let mut b = Backup::default();
    b.record_with("hags", &[("HKLM", GD, "HwSchMode")], |_, _, _| Ok(Some(RegValue::Dword(1)))).unwrap();
    assert_eq!(b.tweaks["hags"][0].origin, Some(Origin::Current));
    let json = serde_json::to_string(&b.tweaks["hags"][0]).unwrap();
    assert!(json.contains(r#""origin":"current""#), "{json}");
}

/// Review M2, existing data: a protected store saved before 0.8.0 is
/// classified when loaded (an entry without `written` as older, one with it
/// as this version's), without counting as a change; the next save keeps it.
#[test]
fn a_store_saved_before_0_8_is_classified_on_load() {
    let _d = crate::util::scratch_data_dir("pre07-classify");
    crate::backup::ensure_store().unwrap();
    let text = r#"{"version":2,"protected_store":true,"tweaks":{
      "hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1}}],
      "network_throttling":[{"root":"HKLM","path":"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile","name":"NetworkThrottlingIndex","original":{"Dword":10},"written":{"Dword":4294967295}}]}}"#;
    std::fs::write(crate::backup::machine_file_path(), text).unwrap();
    let b = Backup::load();
    assert_eq!(b.tweaks["hags"][0].origin, Some(Origin::Older));
    assert_eq!(b.tweaks["network_throttling"][0].origin, Some(Origin::Current));
    // Unelevated per-user save: the classification alone isn't a machine change.
    b.save_split(&crate::backup::backup_path(), false).unwrap();
    assert_eq!(std::fs::read_to_string(crate::backup::machine_file_path()).unwrap(), text, "untouched");
    // A save of the protected store writes the markers; they read back as they were.
    let mut b = Backup::load();
    b.extras.insert("x".into(), "y".into());
    b.save_split(&crate::backup::backup_path(), true).unwrap();
    let m = std::fs::read_to_string(crate::backup::machine_file_path()).unwrap();
    assert!(m.contains(r#""origin": "older""#) && m.contains(r#""origin": "current""#), "{m}");
    assert_eq!(Backup::load().tweaks["hags"][0].origin, Some(Origin::Older));
}

/// Review F1: what can't be checked never stays where a restore would use it.
#[test]
fn moved_records_that_cant_be_checked_are_set_aside_never_kept_for_a_restore() {
    let aside = |b: &Backup| b.extras.keys().filter(|k| k.starts_with(UNCHECKED_PREFIX)).count();
    // No catalogue rule for the value.
    let dsh = r"SOFTWARE\Policies\Microsoft\Dsh";
    let mut b = Backup::default();
    b.tweaks
        .insert("policy_widgets".into(), vec![entry("HKLM", dsh, "AllowNewsAndInterests", Some(RegValue::Dword(1)))]);
    let notes = screen_moved_records(&mut b, "policy_widgets", |_, _, _| Ok(Some(RegValue::Dword(0))));
    assert_eq!(notes.len(), 1, "named as unresolved");
    assert!(!b.has("policy_widgets") && aside(&b) == 1);
    let (k, v) = b.extras.iter().next().unwrap();
    assert_eq!(k, &format!(r"{UNCHECKED_PREFIX}policy_widgets|HKLM\{dsh}\AllowNewsAndInterests"));
    assert_eq!(v, "Older record: 1");

    // The live value can't be read.
    let mut b = Backup::default();
    b.tweaks.insert("hags".into(), vec![entry("HKLM", GD, "HwSchMode", Some(RegValue::Dword(1)))]);
    let notes = screen_moved_records(&mut b, "hags", |_, _, _| Err("access denied".into()));
    assert!(notes[0].contains("couldn't read"), "{notes:?}");
    assert!(!b.has("hags") && aside(&b) == 1);

    // An original Warden doesn't put back, and no Windows default (a driver setting).
    let class = format!(r"{}\0007", crate::hw::NET_CLASS);
    let mut b = Backup::default();
    b.tweaks.insert("nic_eee_off".into(), vec![entry("HKLM", &class, "*EEE", Some(RegValue::Sz("99".into())))]);
    let notes = screen_moved_records(&mut b, "nic_eee_off", |_, _, _| Ok(Some(RegValue::Sz("0".into()))));
    assert!(notes[0].contains("isn't a value Warden puts back"), "{notes:?}");
    assert!(!b.has("nic_eee_off") && aside(&b) == 1);

    // Set-aside records are saved in the protected store and come back as
    // they were, outside every tweak's records.
    {
        let _d = crate::util::scratch_data_dir("pre07-set-aside-saved");
        crate::backup::ensure_store().unwrap();
        let mut stored = Backup::load();
        stored.extras.extend(b.extras.clone());
        stored.save_split(&crate::backup::backup_path(), true).unwrap();
        let back = Backup::load();
        assert_eq!(aside(&back), 1);
        assert!(back.tweaks.is_empty());
        let m = std::fs::read_to_string(crate::backup::machine_file_path()).unwrap();
        assert!(m.contains(UNCHECKED_PREFIX), "{m}");
    }

    // Changed since: dropped (the later change is kept), not set aside.
    let mut b = Backup::default();
    b.tweaks.insert("hags".into(), vec![entry("HKLM", GD, "HwSchMode", Some(RegValue::Dword(1)))]);
    screen_moved_records(&mut b, "hags", |_, _, _| Ok(Some(RegValue::Dword(1))));
    assert!(!b.has("hags") && aside(&b) == 0);
}

#[test]
fn the_helper_operation_carries_no_lists_and_per_user_ones_stay_in_the_window() {
    let op = LegacyOp::Registry {
        id: "game_mode".into(),
        root: "HKCU".into(),
        path: GAMEBAR.into(),
        name: "AutoGameModeEnabled".into(),
        original: Some(RegValue::Dword(0)),
    };
    assert!(op.per_user());
    let dns = LegacyOp::DnsToAutomatic { guid: "{00000000-0000-0000-0000-0000000000AB}".into() };
    assert!(!dns.per_user());
    let prio = LegacyOp::GamePriority { exe: GAME.into(), wrote: Some(3), pending: None };
    assert!(!prio.per_user());
    for op in [dns, prio] {
        let json = serde_json::to_string(&op).unwrap();
        assert!(!json.contains('['), "{json}");
    }
}

#[test]
fn listed_servers_are_valid_addresses_only() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(
        listed_servers(&s(&["192.168.1.1", "x", "192.168.1.1"]), &s(&["fe80::1"])),
        vec!["192.168.1.1".to_string(), "fe80::1".to_string()]
    );
}

// ---------------------------------------------------------------------------
// Damaged files of an older version (B-018)
// ---------------------------------------------------------------------------

#[test]
fn a_damaged_older_dns_backup_is_kept_and_reported_once() {
    let _d = crate::util::scratch_data_dir("pre07-damaged-dns");
    let user = crate::backup::backup_path();
    let dir = user.parent().unwrap().to_path_buf();
    let dns = dir.join("dns_backup.json");
    let cut = r#"[{"if_index":7,"alias":"Ethernet","guid":"{0000"#;
    write(&dns, cut);
    // Readable records of an older version are still handled.
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));

    let n = run_with(&user, &mut fx).unwrap();
    let first = &n.needs_you[0];
    assert!(first.starts_with("Older DNS backup (dns_backup.json): the file is damaged"), "{n:?}");
    assert!(first.contains("kept as it is") && first.contains(&dir.display().to_string()), "{first}");
    assert!(first.contains("set them back to automatic"), "what the user can do: {first}");
    assert_eq!(n.waiting.len(), 2, "the readable records are still handled: {n:?}");
    assert_eq!(std::fs::read_to_string(&dns).unwrap(), cut, "kept exactly as it was, for recovery");
    let dns_records =
        |fx: &FakeFx| fx.records.iter().filter(|(t, n, _)| t == "dns" && n.contains("dns_backup")).count();
    assert_eq!(dns_records(&fx), 1, "listed in History");
    assert!(fx.dns_calls.is_empty(), "nothing from the damaged file is acted on");

    // The next start: the damaged file isn't reported again, and nothing is shown.
    let n = run_with(&user, &mut fx).unwrap();
    assert!(n.needs_you.iter().all(|l| !l.contains("dns_backup.json")), "{n:?}");
    assert!(n.undone.is_empty() && !n.should_show(), "{n:?}");
    assert_eq!(dns_records(&fx), 1);
    assert_eq!(std::fs::read_to_string(&dns).unwrap(), cut);
    assert!(damaged_older_files(&user).len() == 1, "still found, just not reported again");
}

#[test]
fn a_damaged_backup_file_of_an_older_format_is_kept_and_reported_once() {
    let _d = crate::util::scratch_data_dir("pre07-damaged-backup");
    let user = crate::backup::backup_path();
    let dir = user.parent().unwrap().to_path_buf();
    let cut = r#"{"version":1,"tweaks":{"hags":[{"root":"HKLM","path":"SYS"#;
    write(&user, cut);
    let mut fx = FakeFx::default();
    let n = run_with(&user, &mut fx).unwrap();
    assert_eq!(n.needs_you.len(), 1, "{n:?}");
    let line = &n.needs_you[0];
    assert!(line.starts_with("Warden's backup file (backup.json): the file is damaged"), "{line}");
    assert!(line.contains("backup.corrupt-*.json") && line.contains(&dir.display().to_string()), "{line}");
    assert!(line.contains("put it back") && line.contains("delete backup.json"), "{line}");
    assert_eq!(std::fs::read_to_string(&user).unwrap(), cut, "kept as it is");
    let copies = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
        .count();
    assert_eq!(copies, 1, "a recovery copy was saved");
    assert!(fx.registry_calls.is_empty() && fx.reg.writes == 0);
    assert_eq!(fx.records.len(), 1);
    assert!(run_with(&user, &mut fx).is_none(), "reported once");
    assert_eq!(fx.records.len(), 1);

    // Damaged in this version's format: not an older version's file, so the
    // migration says nothing (Warden's own checks report it).
    let _d = crate::util::scratch_data_dir("pre07-damaged-current");
    let user = crate::backup::backup_path();
    write(&user, r#"{ "version": 2, "tweaks": { "hags": [ { "root"#);
    assert!(damaged_older_files(&user).is_empty());
    assert!(run_with(&user, &mut FakeFx::default()).is_none());
}

#[test]
fn version_hints_in_damaged_text() {
    assert_eq!(version_hint(r#"{"version":1,"tweaks":{"#), Some(1));
    assert_eq!(version_hint(r#"{ "version" : 2, "tw"#), Some(2));
    assert_eq!(version_hint(r#"{"tweaks":{"hags""#), None);
    assert_eq!(version_hint(r#"{"version": "x""#), None);
    assert_eq!(version_hint(""), None);
}

#[test]
fn an_empty_or_readable_dns_backup_is_not_called_damaged() {
    let _d = crate::util::scratch_data_dir("pre07-dns-ok");
    let user = crate::backup::backup_path();
    let dns = user.with_file_name("dns_backup.json");
    write(&dns, "  ");
    assert!(damaged_older_files(&user).is_empty());
    write(&dns, "[]");
    assert!(damaged_older_files(&user).is_empty());
}

/// Review L-N1: the uninstaller's summary never sends the user to a screen
/// in the app being removed; it says the settings were left as they are and
/// that a reinstalled Warden can review them (the data is kept by default).
#[test]
fn the_uninstall_summary_names_no_screen_in_warden() {
    let n = Notice { waiting: vec!["HAGS (HwSchMode)".into()], ..Default::default() };
    let text = n.uninstall_text();
    assert!(!text.contains("History") && !text.contains("Restore older settings"), "{text}");
    assert!(text.contains("left as they are: HAGS (HwSchMode)"), "{text}");
    assert!(text.contains("install Warden again you can review"), "{text}");
    // The app's own summary (`--migrate-older`) still points to the screen.
    assert!(n.text().contains("History > Restore older settings"));
    // No waiting settings: no note about them.
    let n = Notice { left: vec!["x: y".into()], ..Default::default() };
    assert!(!n.uninstall_text().contains("install Warden again"));
    assert!(include_str!("../revert.rs").contains("n.uninstall_text()"), "--revert-all uses it");
}

/// Review L-N3: a record Warden 0.7.0 saved for its own change without a
/// note of what it wrote (a debloat policy) reads as older. Nothing in it
/// tells it apart from one moved in from a file other programs could change,
/// so the set-aside text claims neither and names the recorded value.
#[test]
fn a_07_record_without_a_written_note_is_set_aside_with_an_accurate_reason() {
    let dsh = r"SOFTWARE\Policies\Microsoft\Dsh";
    let mut b = Backup::default();
    b.tweaks
        .insert("policy_widgets".into(), vec![entry("HKLM", dsh, "AllowNewsAndInterests", Some(RegValue::Dword(1)))]);
    let notes = screen_moved_records(&mut b, "policy_widgets", |_, _, _| Ok(Some(RegValue::Dword(0))));
    assert_eq!(notes.len(), 1);
    let n = &notes[0];
    assert!(n.contains("saved this record without noting the value it wrote"), "{n}");
    assert!(n.contains("can't confirm the record"), "{n}");
    assert!(n.contains("The record lists 1 as the value before Warden's change"), "{n}");
    assert!(!b.has("policy_widgets"), "never restored");
}

/// The older version's set-aside records follow the same rule as the backup
/// (owner, 2026-12-17): a key twice with different values is damaged (file
/// kept as it is, one copy made, nothing planned from it); twice with the same
/// value loads once.
#[test]
fn set_aside_records_with_conflicting_duplicate_extras_are_damaged() {
    let _d = crate::util::scratch_data_dir("pre07-dup-extras");
    let user = crate::backup::backup_path();
    let p = legacy_path(&user);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let text = r#"{"version":1,"extras":{"power_plan.previous":"A","power_plan.previous":"B"}}"#;
    write(&p, text);
    assert!(load_legacy(&p).is_err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text, "kept as it is");
    let copies = std::fs::read_dir(p.parent().unwrap())
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("legacy-backup.corrupt-"))
        .count();
    assert_eq!(copies, 1, "a recovery copy was saved");

    let same = r#"{"version":1,"extras":{"power_plan.previous":"A","power_plan.previous":"A"}}"#;
    write(&p, same);
    let f = load_legacy(&p).unwrap().expect("loads");
    assert_eq!(f.extras.len(), 1);
    assert_eq!(f.extras["power_plan.previous"], "A");
}

/// Overview's "Revert everything" (the user's explicit request) undoes every
/// waiting older record, per-user and machine-wide, through the same checks
/// as History > Restore older settings: a value changed since is left, each
/// result goes to History, and a failed undo keeps its record.
#[test]
fn revert_everything_undoes_the_waiting_older_records_with_every_check() {
    let _d = crate::util::scratch_data_dir("pre07-revert-all");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(
        &user,
        r#"{"version":1,"tweaks":{
  "hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":1}}],
  "game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]},
  "extras":{"startup_approved:RunUser|App":"absent"}}"#,
    );
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(1)); // changed since: left
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));
    // Start-up first: everything waits.
    let n = run_with(&user, &mut fx).unwrap();
    assert_eq!(n.waiting.len(), 3, "{n:?}");
    assert!(fx.records.is_empty());

    let n = run_picking(&user, &mut fx, Pick::All).unwrap();
    assert_eq!(n.undone.len(), 2, "Game Mode and the startup entry: {n:?}");
    assert_eq!(n.left.len(), 1, "HAGS changed since, so left: {n:?}");
    assert!(n.waiting.is_empty() && n.failed.is_empty() && !n.retry, "{n:?}");
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(0)));
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(1)), "LeftChanged respected");
    assert_eq!(fx.startup_calls, vec!["RunUser|App".to_string()]);
    assert_eq!(fx.records.len(), 3, "each result in History: {:?}", fx.records);
    assert!(!lpath.exists(), "nothing left to wait for");
    assert!(run_picking(&user, &mut fx, Pick::All).is_none(), "nothing to do twice");
}

/// A failed undo during "Revert everything" (or the uninstaller's) keeps the
/// record, says so as a failure, and the record still waits for the user.
#[test]
fn a_failed_undo_from_revert_everything_keeps_the_record() {
    let _d = crate::util::scratch_data_dir("pre07-revert-all-fails");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));
    fx.reg.fail_writes_to = Some("AutoGameModeEnabled".into());

    let n = run_picking(&user, &mut fx, Pick::All).unwrap();
    assert!(n.retry && n.failed.len() == 1 && n.failed[0].contains("access denied"), "{n:?}");
    assert_eq!(n.undone.len(), 1, "HAGS undone: {n:?}");
    let f = load_legacy(&lpath).unwrap().expect("kept for the failed record");
    assert!(f.tweaks.contains_key("game_mode") && !f.tweaks.contains_key("hags"), "{f:?}");
    // It waits again at the next start, and is never tried on its own.
    fx.registry_calls.clear();
    let n = run_with(&user, &mut fx).unwrap();
    assert!(fx.registry_calls.is_empty() && n.waiting.len() == 1, "{n:?}");
}

/// The uninstaller's "undo all of them now" (`--revert-all`): this
/// account's per-user records are undone; machine-wide ones keep waiting,
/// as before, and the summary says they were left as they are.
#[test]
fn the_uninstallers_undo_all_undoes_per_user_records_only() {
    let _d = crate::util::scratch_data_dir("pre07-uninstall-undo");
    let user = crate::backup::backup_path();
    let lpath = user.with_file_name(LEGACY_FILE);
    write(&user, V06_BACKUP);
    let mut fx = FakeFx::default();
    fx.reg.set("HKLM", GD, "HwSchMode", RegValue::Dword(2));
    fx.reg.set("HKCU", GAMEBAR, "AutoGameModeEnabled", RegValue::Dword(1));

    let n = run_picking(&user, &mut fx, Pick::PerUser).unwrap();
    assert_eq!(fx.helper_requests(), 0, "nothing machine-wide sent: {:?}", fx.registry_calls);
    assert_eq!(fx.reg.get("HKCU", GAMEBAR, "AutoGameModeEnabled"), Some(RegValue::Dword(0)));
    assert_eq!(fx.reg.get("HKLM", GD, "HwSchMode"), Some(RegValue::Dword(2)));
    assert!(n.undone.iter().any(|l| l.contains("AutoGameModeEnabled")), "{n:?}");
    assert!(n.waiting.len() == 1 && n.waiting[0].contains("HwSchMode"), "{n:?}");
    assert!(!n.retry);
    let text = n.uninstall_text();
    assert!(text.contains("Undone: ") && text.contains("left as they are: Hardware-accelerated"), "{text}");
    let f = load_legacy(&lpath).unwrap().unwrap();
    assert!(f.tweaks.contains_key("hags") && !f.tweaks.contains_key("game_mode"));
    assert!(include_str!("../revert.rs").contains("crate::legacy::run_for_uninstall"), "--revert-all uses it");
}

/// The start-up notice's opening is built from what it lists.
#[test]
fn the_notice_intro_says_only_what_is_true() {
    let waiting_only = Notice { waiting: vec!["HAGS (HwSchMode)".into()], ..Default::default() };
    assert_eq!(
        waiting_only.intro(),
        "Warden changed nothing. Each setting waiting for your choice stays as it is until you undo it or keep it."
    );
    let left_only = Notice { left: vec!["x: y".into()], ..Default::default() };
    assert_eq!(left_only.intro(), "Warden changed nothing. Each result is also listed in History.");
    let both = Notice { left: vec!["x: y".into()], waiting: vec!["z".into()], ..Default::default() };
    assert!(both.intro().ends_with("The other results are also listed in History."), "{}", both.intro());
    // A problem that stopped the run isn't in History.
    let problem = Notice::problem(blocked_text("Warden's backup is damaged."));
    assert_eq!(problem.intro(), "Warden changed nothing.");
    // A failure of an item is.
    let mut failed = Notice { recorded: true, ..Default::default() };
    failed.add("HAGS (HwSchMode)", &Outcome::Failed("access denied".into()));
    assert!(failed.intro().ends_with("Each result is also listed in History."));
    assert!(!include_str!("../ui/mod.rs").contains("each setting waits for your choice"), "built, not fixed");
}

/// Warden's own backup can't be read whole: the notice says nothing changed,
/// the records are kept and checked again, and the user chooses.
#[test]
fn the_blocked_notice_says_nothing_changed_and_the_user_chooses() {
    let t = blocked_text("Warden's backup is damaged.");
    assert!(t.starts_with("Warden changed nothing"), "{t}");
    assert!(t.contains("kept") && t.contains("checks them again next time it starts"), "{t}");
    assert!(t.contains("You choose what to undo"), "{t}");
    assert!(!t.contains("didn't undo") && !t.contains("tries again"), "{t}");
}

/// Run as another account than the one signed in, a per-user value can't be
/// restored, so it isn't offered; machine-wide ones are unaffected.
#[test]
fn per_user_values_are_not_offered_as_another_account() {
    let hkcu = Item::Registry { id: "game_mode".into(), entry: entry("HKCU", GAMEBAR, "AutoGameModeEnabled", None) };
    let hklm = Item::Registry { id: "hags".into(), entry: entry("HKLM", GD, "HwSchMode", None) };
    assert!(per_user_value_refused(&hkcu, true));
    assert!(!per_user_value_refused(&hkcu, false));
    assert!(!per_user_value_refused(&hklm, true));
}
