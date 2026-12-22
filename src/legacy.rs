//! Clean migration from Warden versions before 0.7.0 (maintainer design
//! 2026-12-14, replacing the 0.7.0 move of their records into the protected
//! store, A2-02).
//!
//! Warden 0.3 to 0.6 kept their records in the per-user folder
//! (`backup.json` with format version 0 or 1, and `dns_backup.json`), where
//! any program the user runs can edit them. They are never trusted for a
//! value to write. Instead:
//!
//! 1. **Set aside** ([`quarantine`]): their records are copied into
//!    `legacy-backup.json` (re-encoded, read back and compared) and only then
//!    removed from the files this version uses. Nothing of them reaches the
//!    protected store.
//! 2. **Undo, checked against the live system** ([`process`]): a registry
//!    value only while it still holds a value Warden writes, and only back to
//!    an original in the catalogue's allowed set
//!    ([`crate::tweaks::legacy_value_rule`]) or the Windows default; DNS only
//!    while the adapter still uses one of Warden's presets, and only back to
//!    automatic (the record's servers are never applied, only shown); the
//!    power plan only while Warden's plan is active; a per-game CPU priority
//!    only while it is still the value Warden wrote; per-user startup
//!    switches only while still as Warden set them. Never over a record this
//!    version keeps for the same setting ([`held_by`]). **Nothing is undone
//!    until the user chose it** ([`choices`], [`choose`]; release review A,
//!    M1), per-user records included (0.9.0: "nothing is applied without
//!    your say"): at start Warden only sets aside, checks the records that
//!    need no live write ([`precheck`]) and lists the rest as waiting.
//!    "Revert everything" ([`restore_all`]) and the uninstaller's "undo all
//!    of them now" ([`run_for_uninstall`], per-user only) are the user's
//!    choice too, through the same checks ([`Pick`]).
//!    Machine-wide ones go through the administrator helper ([`LegacyOp`]),
//!    which runs the same checks itself; per-user ones run in the window's
//!    own account. Every restored value is read back.
//! 3. **Record and clean up**: each record's result goes to History. Records
//!    that are done (restored, left by rule or by the user's choice, nothing
//!    to undo) are removed from `legacy-backup.json`; one whose restore
//!    failed keeps waiting for the user (never tried again at start). Only
//!    when none is left is the file deleted.
//! 4. **Tell the user once** ([`Notice`]), also about the settings waiting
//!    for a choice (then History's "Restore older settings"). A damaged older file
//!    (`dns_backup.json`, or a `backup.json` not in this version's format) is
//!    never used or removed: it is kept for recovery, and reported once in the
//!    notice and History with what the user can do ([`damaged_older_files`]).
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::backup::{describe_value, part_is_empty, Backup, Origin, RegEntry, RegValue};
use crate::history::{ChangeKind, HistoryStatus};

/// Where the set-aside records live (per-user folder, next to backup.json).
pub(crate) const LEGACY_FILE: &str = "legacy-backup.json";
const LEGACY_VERSION: u32 = 1;
/// Warden 0.6's per-user DNS backup.
const OLD_DNS_FILE: &str = "dns_backup.json";

/// Shown when a save would rewrite a file that still holds older records.
pub(crate) const NOT_SET_ASIDE: &str = "Warden is still taking care of changes made by an older version of Warden, so \
                                        nothing was changed. Close Warden, start it again and retry. If this keeps \
                                        happening, check that backup.json in Warden's folder isn't read-only or open \
                                        in another program.";

// ---------------------------------------------------------------------------
// Outcomes and catalogue rules
// ---------------------------------------------------------------------------

/// The result for one older record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    /// Put back and read back.
    Restored(String),
    /// The live state is no longer what Warden set: the user or another
    /// program changed it. Left as it is.
    LeftChanged(String),
    /// Warden can't check the record (or put back a value it knows), so the
    /// setting was left as it is.
    LeftUnverifiable(String),
    /// Nothing to undo (already as before, or the device is gone).
    NotApplicable(String),
    /// The user chose to leave the setting as it is.
    Kept(String),
    /// Tried and failed: the record is kept until the user tries again.
    Failed(String),
}

impl Outcome {
    pub fn resolved(&self) -> bool {
        !matches!(self, Outcome::Failed(_))
    }

    fn message(&self) -> &str {
        match self {
            Outcome::Restored(m)
            | Outcome::LeftChanged(m)
            | Outcome::LeftUnverifiable(m)
            | Outcome::NotApplicable(m)
            | Outcome::Kept(m)
            | Outcome::Failed(m) => m,
        }
    }

    fn message_mut(&mut self) -> &mut String {
        match self {
            Outcome::Restored(m)
            | Outcome::LeftChanged(m)
            | Outcome::LeftUnverifiable(m)
            | Outcome::NotApplicable(m)
            | Outcome::Kept(m)
            | Outcome::Failed(m) => m,
        }
    }

    fn history_status(&self) -> HistoryStatus {
        match self {
            Outcome::Restored(_) => HistoryStatus::Restored,
            Outcome::Failed(_) => HistoryStatus::RestoreFailed,
            _ => HistoryStatus::Inactive,
        }
    }
}

/// What the catalogue knows about one registry value (see
/// [`crate::tweaks::legacy_value_rule`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ValueRule {
    /// The whole value. `warden`: values Warden writes; `known`: originals
    /// Warden may put back (`None` = the value didn't exist); `default`:
    /// Windows' default, if the catalogue has one (`Some(None)` = absent).
    Whole {
        warden: Vec<RegValue>,
        known: Vec<Option<RegValue>>,
        default: Option<Option<RegValue>>,
        /// A network adapter's or interface's key: never recreated.
        per_device: bool,
    },
    /// One `key=value;` entry of a per-user settings string; the rest of the
    /// string is the user's and kept.
    Entry { key: &'static str, warden: &'static str, known: &'static [&'static str] },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum WholePlan {
    Changed,
    UnknownOriginal,
    Restore { target: Option<RegValue>, used_default: bool },
}

/// Pure: a whole registry value from an older record.
pub(crate) fn decide_whole(
    warden: &[RegValue],
    known: &[Option<RegValue>],
    default: Option<&Option<RegValue>>,
    live: Option<&RegValue>,
    recorded: Option<&RegValue>,
) -> WholePlan {
    if !live.is_some_and(|l| warden.contains(l)) {
        return WholePlan::Changed;
    }
    let recorded = recorded.cloned();
    if known.contains(&recorded) {
        return WholePlan::Restore { target: recorded, used_default: false };
    }
    match default {
        Some(d) => WholePlan::Restore { target: d.clone(), used_default: true },
        None => WholePlan::UnknownOriginal,
    }
}

/// Pure: one entry of a settings string. `Err(())`: Warden's entry isn't
/// there any more (changed). `Ok(None)`: delete the value (nothing else left
/// in it); `Ok(Some(s))`: write `s`.
#[allow(clippy::result_unit_err)]
pub(crate) fn decide_entry(
    key: &str,
    warden: &str,
    known: &[&str],
    live: Option<&RegValue>,
    recorded: Option<&RegValue>,
) -> Result<Option<String>, ()> {
    let Some(RegValue::Sz(cur)) = live else { return Err(()) };
    if crate::tweaks::kv_get(cur, key) != Some(warden) {
        return Err(());
    }
    let original = match recorded {
        Some(RegValue::Sz(s)) => crate::tweaks::kv_get(s, key).filter(|v| known.contains(v)),
        _ => None,
    };
    let new = crate::tweaks::kv_set(cur, key, original);
    Ok((!new.trim_matches(';').trim().is_empty()).then_some(new))
}

// ---------------------------------------------------------------------------
// Operations (the helper's part)
// ---------------------------------------------------------------------------

/// One restore of the migration, sent only after the user chose it on the
/// "Settings from an older version" screen (review M1). Machine-wide ones go
/// to the administrator helper as they are; only identifiers and the
/// record's claim travel, and the claim is used only if the catalogue's
/// allowed set for that setting lists it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum LegacyOp {
    Registry {
        id: String,
        root: String,
        path: String,
        name: String,
        original: Option<RegValue>,
    },
    PowerPlan {
        created: Option<String>,
        previous: Option<String>,
    },
    DnsToAutomatic {
        guid: String,
    },
    /// A per-game CPU priority of Warden 0.4 to 0.6 (review M3): removed only
    /// while the live value is one that version wrote (`wrote`/`pending`
    /// from the record, and only High or Above normal).
    GamePriority {
        exe: String,
        wrote: Option<u32>,
        pending: Option<u32>,
    },
}

impl LegacyOp {
    /// Runs in the window's own account, never in the helper.
    pub fn per_user(&self) -> bool {
        matches!(self, LegacyOp::Registry { root, .. } if root.eq_ignore_ascii_case("HKCU"))
    }
}

/// Run one operation on this PC, with all its checks.
pub(crate) fn exec(op: &LegacyOp) -> Outcome {
    if !op.per_user() {
        // Paused while Warden's own backup can't be read whole, and never
        // over a record this version keeps for the same setting (review M4),
        // checked here again in the helper.
        let b = Backup::load();
        if let Some(reason) = b.restore_blocker() {
            return Outcome::Failed(reason);
        }
        if op_item(op).is_some_and(|item| held_by(&b, &crate::net_dns::backup_guids(), &item)) {
            return Outcome::LeftUnverifiable(HELD.into());
        }
    }
    match op {
        LegacyOp::Registry { id, root, path, name, original } => {
            let root = root.to_ascii_uppercase();
            if root != "HKCU" && root != "HKLM" {
                return Outcome::LeftUnverifiable("not a registry location Warden changes".into());
            }
            if crate::tweaks::legacy_value_rule(id, &root, path, name).is_none() {
                return Outcome::LeftUnverifiable(
                    "not a value Warden can check for this change, so Warden left it alone".into(),
                );
            }
            if root == "HKLM" && !crate::util::is_admin() {
                return Outcome::Failed("Administrator rights are needed for this setting.".into());
            }
            restore_registry(&mut WinRegAccess, id, &root, path, name, original.as_ref())
        }
        LegacyOp::PowerPlan { created, previous } => {
            if !crate::util::is_admin() {
                return Outcome::Failed("Administrator rights are needed to change the power plan.".into());
            }
            restore_power_plan(&mut WinPower, created.as_deref(), previous.as_deref())
        }
        LegacyOp::DnsToAutomatic { guid } => crate::net_dns::older_record_to_automatic(guid),
        LegacyOp::GamePriority { exe, wrote, pending } => {
            if !crate::util::is_admin() {
                return Outcome::Failed("Administrator rights are needed to change a game's CPU priority.".into());
            }
            restore_game_priority(&mut crate::priority::reg::WinRegistry, exe, *wrote, *pending)
        }
    }
}

/// Registry access (the real registry in Warden, a map in tests).
pub(crate) trait RegAccess {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String>;
    fn write(
        &mut self,
        root: &str,
        path: &str,
        name: &str,
        v: &RegValue,
        existing_key_only: bool,
    ) -> Result<(), String>;
    fn delete(&mut self, root: &str, path: &str, name: &str) -> Result<(), String>;
}

struct WinRegAccess;

impl RegAccess for WinRegAccess {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
        crate::backup::read_value_exact(root, path, name)
    }
    fn write(&mut self, root: &str, path: &str, name: &str, v: &RegValue, existing: bool) -> Result<(), String> {
        if existing {
            crate::backup::write_existing_value(root, path, name, v)
        } else {
            crate::backup::write_value(root, path, name, v)
        }
    }
    fn delete(&mut self, root: &str, path: &str, name: &str) -> Result<(), String> {
        crate::backup::delete_value(root, path, name)
    }
}

/// A read error that won't go away by trying again (a value type Warden
/// can't restore exactly).
fn permanent_read_error(e: &str) -> bool {
    e.contains("unexpected value type") || e.contains("malformed") || e.contains("expandable string")
}

/// What a registry restore would do (shown to the user before they choose).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RegPlan {
    pub live: Option<RegValue>,
    pub target: Option<RegValue>,
    pub per_device: bool,
    pub used_default: bool,
}

/// Pure over `io` (reads only): the checked restore of one registry value of
/// an older record, or the outcome when nothing is written.
pub(crate) fn plan_registry(
    io: &mut impl RegAccess,
    id: &str,
    root: &str,
    path: &str,
    name: &str,
    recorded: Option<&RegValue>,
) -> Result<RegPlan, Outcome> {
    let Some(rule) = crate::tweaks::legacy_value_rule(id, root, path, name) else {
        return Err(Outcome::LeftUnverifiable(
            "Warden can't check this older record against its list of settings, so it left the setting as it is".into(),
        ));
    };
    let live = match io.read(root, path, name) {
        Ok(v) => v,
        Err(e) if permanent_read_error(&e) => {
            return Err(Outcome::LeftUnverifiable(format!("the current value can't be checked ({e})")))
        }
        Err(e) => return Err(Outcome::Failed(e)),
    };
    let changed = || {
        Outcome::LeftChanged(format!(
            "it is {} now, not the value Warden set, so Warden left it as it is",
            describe_value(live.as_ref())
        ))
    };
    let (target, per_device, used_default) = match rule {
        ValueRule::Whole { warden, known, default, per_device } => {
            match decide_whole(&warden, &known, default.as_ref(), live.as_ref(), recorded) {
                WholePlan::Changed => return Err(changed()),
                WholePlan::UnknownOriginal => {
                    return Err(Outcome::LeftUnverifiable(
                        "the older record's original value isn't one Warden puts back and Windows has no fixed \
                         default for it, so Warden left it as it is"
                            .into(),
                    ))
                }
                WholePlan::Restore { target, used_default } => (target, per_device, used_default),
            }
        }
        ValueRule::Entry { key, warden, known } => match decide_entry(key, warden, known, live.as_ref(), recorded) {
            Err(()) => return Err(changed()),
            Ok(s) => (s.map(RegValue::Sz), false, false),
        },
    };
    if target == live {
        return Err(Outcome::NotApplicable(format!(
            "it is already {}, so there is nothing to undo",
            describe_value(live.as_ref())
        )));
    }
    Ok(RegPlan { live, target, per_device, used_default })
}

/// Restore one registry value of an older record, with every check, and read
/// it back.
pub(crate) fn restore_registry(
    io: &mut impl RegAccess,
    id: &str,
    root: &str,
    path: &str,
    name: &str,
    recorded: Option<&RegValue>,
) -> Outcome {
    let RegPlan { target, per_device, used_default, .. } = match plan_registry(io, id, root, path, name, recorded) {
        Ok(p) => p,
        Err(o) => return o,
    };
    let r = match &target {
        Some(v) => io.write(root, path, name, v, per_device),
        None => io.delete(root, path, name),
    };
    if let Err(e) = r {
        return Outcome::Failed(e);
    }
    match io.read(root, path, name) {
        Ok(now) if now == target => Outcome::Restored(format!(
            "set back to {}{}",
            describe_value(target.as_ref()),
            if used_default { " (Windows' default: the older record's value isn't one Warden puts back)" } else { "" }
        )),
        Ok(_) => Outcome::Failed("Windows reports a different value after the change".into()),
        Err(e) => Outcome::Failed(e),
    }
}

// ---------------------------------------------------------------------------
// Per-game CPU priority of Warden 0.4 to 0.6 (review M3)
// ---------------------------------------------------------------------------

/// Pure: the values the older record says Warden wrote, kept to the only two
/// Warden ever wrote (High, Above normal). No value in the record: either.
pub(crate) fn older_priority_values(wrote: Option<u32>, pending: Option<u32>) -> Vec<u32> {
    use crate::priority::ownership::{ABOVE_NORMAL, HIGH};
    let ok = |v: &u32| *v == HIGH || *v == ABOVE_NORMAL;
    if wrote.is_none() && pending.is_none() {
        return vec![HIGH, ABOVE_NORMAL];
    }
    let mut out: Vec<u32> = [wrote, pending].into_iter().flatten().filter(ok).collect();
    out.dedup();
    out
}

fn priority_text(v: &crate::priority::reg::Val) -> String {
    use crate::priority::reg::Val;
    match v {
        Val::Dword(d) => match crate::priority::GamePriority::from_value(*d) {
            Some(p) => format!("{} ({d})", p.label()),
            None => d.to_string(),
        },
        Val::Other(s) => s.clone(),
    }
}

/// Where the value lives, for the user.
pub(crate) fn priority_location(exe: &str) -> String {
    format!(r"HKLM\{}\CpuPriorityClass", shown(&crate::priority::ownership::perf_key(exe)))
}

/// Pure over `reg` (reads only): the live CPU priority of an older entry and
/// whether Warden may remove it, or the outcome when nothing is changed.
pub(crate) fn plan_game_priority(
    reg: &impl crate::priority::reg::Registry,
    exe: &str,
    wrote: Option<u32>,
    pending: Option<u32>,
) -> Result<String, Outcome> {
    use crate::priority::ownership::{perf_key, valid_exe_name, CPU_PRIORITY};
    use crate::priority::reg::Val;
    if !valid_exe_name(exe) {
        return Err(Outcome::LeftUnverifiable("the older record doesn't name a valid program file".into()));
    }
    let live = reg.read_value(&perf_key(exe), CPU_PRIORITY).map_err(Outcome::Failed)?;
    match live {
        None => Err(Outcome::NotApplicable("no CPU priority is set for it any more".into())),
        Some(Val::Dword(v)) if older_priority_values(wrote, pending).contains(&v) => Ok(priority_text(&Val::Dword(v))),
        Some(other) => Err(Outcome::LeftChanged(format!(
            "{} is {} now, not the value Warden set, so Warden left it as it is. If you don't want it, delete that \
             value in Registry Editor",
            priority_location(exe),
            priority_text(&other)
        ))),
    }
}

/// Remove an older per-game CPU priority: only the `CpuPriorityClass` value
/// (Windows' default is no value), and then only keys left completely empty.
/// Debugger, UseFilter and every other value are never touched.
pub(crate) fn restore_game_priority(
    reg: &mut impl crate::priority::reg::Registry,
    exe: &str,
    wrote: Option<u32>,
    pending: Option<u32>,
) -> Outcome {
    use crate::priority::ownership::{exe_key, perf_key, CPU_PRIORITY, IFEO, PERF_OPTIONS};
    if let Err(o) = plan_game_priority(reg, exe, wrote, pending) {
        return o;
    }
    let pk = perf_key(exe);
    if let Err(e) = reg.delete_value(&pk, CPU_PRIORITY) {
        return Outcome::Failed(e);
    }
    match reg.read_value(&pk, CPU_PRIORITY) {
        Ok(None) => {}
        Ok(Some(_)) => return Outcome::Failed("Windows still reports a CPU priority after the change".into()),
        Err(e) => return Outcome::Failed(e),
    }
    // Empty keys only (best effort: an empty key changes nothing).
    if reg.delete_key_if_empty(&exe_key(exe), PERF_OPTIONS).unwrap_or(false) {
        let _ = reg.delete_key_if_empty(IFEO, exe);
    }
    Outcome::Restored("removed: Windows starts it at normal priority again".into())
}

// ---------------------------------------------------------------------------
// Power plan
// ---------------------------------------------------------------------------

/// powercfg (the real one in Warden, a fake in tests).
pub(crate) trait PowerIo {
    fn active(&mut self) -> Result<String, String>;
    /// `powercfg /list` output.
    fn list(&mut self) -> Result<String, String>;
    /// The (possibly localized) name of Windows' Ultimate Performance plan.
    fn ultimate_name(&mut self) -> Option<String>;
    fn set_active(&mut self, guid: &str) -> Result<(), String>;
    fn delete(&mut self, guid: &str) -> Result<(), String>;
}

struct WinPower;

impl PowerIo for WinPower {
    fn active(&mut self) -> Result<String, String> {
        crate::tweaks::active_scheme()
    }
    fn list(&mut self) -> Result<String, String> {
        crate::tweaks::powercfg(&["/list"])
    }
    fn ultimate_name(&mut self) -> Option<String> {
        let q = crate::tweaks::powercfg(&["/query", crate::tweaks::ULTIMATE_GUID]).ok()?;
        crate::tweaks::plan_name_from_list(q.lines().next().unwrap_or_default(), crate::tweaks::ULTIMATE_GUID)
    }
    fn set_active(&mut self, guid: &str) -> Result<(), String> {
        crate::tweaks::powercfg(&["-setactive", guid]).map(drop)
    }
    fn delete(&mut self, guid: &str) -> Result<(), String> {
        crate::tweaks::powercfg(&["-delete", guid]).map(drop)
    }
}

/// A plain lower-case GUID, or None.
fn plan_guid(s: &str) -> Option<String> {
    let s = s.trim().trim_start_matches('{').trim_end_matches('}');
    match crate::tweaks::extract_guids(s).as_slice() {
        [g] if g.len() == s.len() => Some(g.clone()),
        _ => None,
    }
}

/// Pure (tested): (plan to activate, Warden's copy to delete afterwards), or
/// the outcome when nothing is done. `created`/`previous` come from the older
/// record and are checked against the live list.
pub(crate) fn plan_decision(
    active: &str,
    list: &str,
    ultimate_name: Option<&str>,
    created: Option<&str>,
    previous: Option<&str>,
) -> Result<(String, Option<String>), Outcome> {
    use crate::tweaks::{BALANCED_GUID, HIGH_PERF_GUID, POWER_SAVER_GUID, ULTIMATE_GUID};
    let active = plan_guid(active).unwrap_or_default();
    let created = match created {
        Some(c) => Some(plan_guid(c).ok_or_else(|| {
            Outcome::LeftUnverifiable("the older record doesn't name a valid power plan, so Warden left it".into())
        })?),
        None => None,
    };
    let wardens = created.clone().unwrap_or_else(|| HIGH_PERF_GUID.to_string());
    if active != wardens {
        return Err(Outcome::LeftChanged(
            "the active power plan isn't the one Warden set, so Warden left it as it is".into(),
        ));
    }
    if let Some(c) = &created {
        // Warden's copy of Ultimate Performance carries that plan's name.
        if !crate::tweaks::is_ultimate_copy(list, ultimate_name, c) {
            return Err(Outcome::LeftUnverifiable(
                "the active power plan can't be confirmed as Warden's copy of Ultimate Performance, so Warden left \
                 it as it is"
                    .into(),
            ));
        }
    }
    let listed = crate::tweaks::extract_guids(list);
    let builtin = [BALANCED_GUID, HIGH_PERF_GUID, POWER_SAVER_GUID, ULTIMATE_GUID];
    let target = previous
        .and_then(plan_guid)
        .filter(|p| *p != wardens && (builtin.contains(&p.as_str()) || listed.contains(p)))
        .unwrap_or_else(|| BALANCED_GUID.to_string());
    Ok((target, created))
}

pub(crate) fn restore_power_plan(io: &mut impl PowerIo, created: Option<&str>, previous: Option<&str>) -> Outcome {
    let (active, list) = match (io.active(), io.list()) {
        (Ok(a), Ok(l)) => (a, l),
        (Err(e), _) | (_, Err(e)) => return Outcome::Failed(e),
    };
    let ultimate = io.ultimate_name();
    let (target, copy) = match plan_decision(&active, &list, ultimate.as_deref(), created, previous) {
        Ok(d) => d,
        Err(o) => return o,
    };
    if let Err(e) = io.set_active(&target) {
        return Outcome::Failed(e);
    }
    match io.active().map(|a| plan_guid(&a)) {
        Ok(Some(a)) if a == target => {}
        Ok(_) => return Outcome::Failed("Windows reports another active power plan after the change".into()),
        Err(e) => return Outcome::Failed(e),
    }
    let name = crate::tweaks::plan_name_from_list(&list, &target).unwrap_or_else(|| target.clone());
    let mut msg = format!("switched back to the {name} power plan");
    if let Some(c) = copy {
        if io.delete(&c).is_err() {
            msg.push_str(
                "; Warden's copy of Ultimate Performance couldn't be removed (you can delete it in Power Options)",
            );
        } else {
            msg.push_str(" and removed Warden's copy of Ultimate Performance");
        }
    }
    Outcome::Restored(msg)
}

// ---------------------------------------------------------------------------
// Records set aside
// ---------------------------------------------------------------------------

/// A DNS record of Warden 0.6 (only what the migration looks at).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LegacyDns {
    pub guid: String,
    pub alias: String,
    pub v4_static: Vec<String>,
    pub v6_static: Vec<String>,
}

/// `legacy-backup.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct LegacyFile {
    pub version: u32,
    /// When the records were first set aside (unix seconds).
    pub set_aside_at: u64,
    pub tweaks: BTreeMap<String, Vec<RegEntry>>,
    /// A key twice with different values makes the file damaged (kept as it
    /// is, a copy made), never "last one wins" (owner, 2026-12-17).
    #[serde(deserialize_with = "crate::backup::unique_extras_sorted")]
    pub extras: BTreeMap<String, String>,
    pub game_priorities: Vec<String>,
    pub priority: crate::priority::Book,
    pub dns: Vec<LegacyDns>,
    /// Machine-wide records the user was already told about once (review
    /// L2): they wait for the user's choice without a notice at every start.
    /// Only decides whether a notice is shown; never what is written.
    pub asked: Vec<String>,
    /// Older records set aside because this version keeps its own record for
    /// the same setting (review L-N2). Kept for reference only: never
    /// processed, restored or offered, and never a reason to ask the user.
    pub set_aside: Vec<SetAside>,
}

/// An older record kept for reference (see [`LegacyFile::set_aside`]).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct SetAside {
    pub key: String,
    pub name: String,
    /// The original the older record listed, as text.
    pub original: String,
    /// When it was set aside (unix seconds).
    pub at: u64,
}

impl LegacyFile {
    /// Keep an item's description for reference (review L-N2).
    fn keep_for_reference(&mut self, item: &Item) {
        let key = item_key(item);
        if self.set_aside.iter().any(|s| s.key == key) {
            return;
        }
        let (_, _, name, original) = describe_in(self, item);
        self.set_aside.push(SetAside { key, name, original, at: crate::util::now() });
    }

    /// Nothing left in the file: no record to deal with and none kept for
    /// reference.
    fn is_done(&self) -> bool {
        items(self).is_empty() && self.set_aside.is_empty()
    }
    /// Add records not already here (an earlier set-aside wins).
    fn absorb(&mut self, b: &Backup, dns: Vec<LegacyDns>) {
        for (id, entries) in &b.tweaks {
            let t = self.tweaks.entry(id.clone()).or_default();
            for e in entries {
                if !t.iter().any(|x| x.same_target(&e.root, &e.path, &e.name)) {
                    t.push(e.clone());
                }
            }
        }
        for (k, v) in &b.extras {
            self.extras.entry(k.clone()).or_insert_with(|| v.clone());
        }
        for g in &b.game_priorities {
            if !self.game_priorities.iter().any(|x| x.eq_ignore_ascii_case(g)) {
                self.game_priorities.push(g.clone());
            }
        }
        for e in &b.priority.entries {
            if !self.priority.entries.iter().any(|x| x.exe().eq_ignore_ascii_case(e.exe())) {
                self.priority.entries.push(e.clone());
            }
        }
        for d in dns {
            if !self.dns.iter().any(|x| x.guid.eq_ignore_ascii_case(&d.guid)) {
                self.dns.push(d);
            }
        }
    }
}

fn legacy_path(user_path: &Path) -> PathBuf {
    user_path.with_file_name(LEGACY_FILE)
}

fn old_dns_path(user_path: &Path) -> PathBuf {
    user_path.with_file_name(OLD_DNS_FILE)
}

fn load_legacy(path: &Path) -> Result<Option<LegacyFile>, String> {
    let bytes = match crate::safe_fs::read_user_file(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Warden couldn't read {} ({e})", path.display())),
    };
    let text = crate::backup::strip_bom(String::from_utf8_lossy(&bytes).into_owned());
    if crate::backup::file_version(&text).is_some_and(|v| v > LEGACY_VERSION as u64) {
        return Err(format!("{} was written by a newer version of Warden, so it was left as it is", path.display()));
    }
    // Not valid UTF-8: damaged like unparsable JSON. Read lossily, its records
    // would be saved back altered.
    let parsed = match std::str::from_utf8(&bytes) {
        Ok(_) => serde_json::from_str(&text).map_err(|_| ()),
        Err(_) => Err(()),
    };
    parsed.map(Some).map_err(|_| {
        crate::backup::preserve_damaged_once(path, &bytes);
        format!(
            "Warden's copy of the records of an older version ({}) is damaged, so it was left as it is. A copy \
             was kept next to it (legacy-backup.corrupt-*.json). To let Warden go on, rename or delete the file; the \
             settings it listed are then left as they are",
            path.display()
        )
    })
}

/// Replace the file, then read it back and compare.
fn save_legacy(path: &Path, f: &LegacyFile) -> Result<(), String> {
    let json = serde_json::to_string_pretty(f).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(path, json.as_bytes())
        .map_err(|e| format!("couldn't save {}: {e}", path.display()))?;
    let back = load_legacy(path)?.ok_or("the file disappeared after saving")?;
    let same = serde_json::to_value(&back).ok() == serde_json::to_value(f).ok();
    if same {
        Ok(())
    } else {
        Err(format!("{} didn't read back as written", path.display()))
    }
}

/// Read 0.6's per-user DNS backup. `Ok(None)`: none, or damaged (then it is
/// left where it is, untouched).
fn read_old_dns(path: &Path) -> Result<Option<Vec<LegacyDns>>, String> {
    let bytes = match crate::safe_fs::read_user_file(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("Warden couldn't read {} ({e})", path.display())),
    };
    Ok(parse_old_dns(&bytes))
}

fn parse_old_dns(bytes: &[u8]) -> Option<Vec<LegacyDns>> {
    let text = crate::backup::strip_bom(String::from_utf8_lossy(bytes).into_owned());
    serde_json::from_str(&text).ok()
}

// ---------------------------------------------------------------------------
// Damaged files of an older version
// ---------------------------------------------------------------------------

/// A file of an older Warden version that can't be read. It is kept where it
/// is for recovery; the migration reports it once (History remembers it).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DamagedFile {
    pub kind: ChangeKind,
    pub target: &'static str,
    pub name: &'static str,
    pub message: String,
}

/// Pure: the top-level format version a damaged backup file still shows, if
/// any. Warden writes `version` first, so the first `"version": <n>` in the
/// text is taken.
fn version_hint(text: &str) -> Option<u64> {
    let rest = &text[text.find("\"version\"")? + "\"version\"".len()..];
    let rest = rest.trim_start().strip_prefix(':')?.trim_start();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Damaged files of an older version next to `user_path` (backup.json):
/// `dns_backup.json` (only older versions wrote it) and a damaged
/// `backup.json` that doesn't show this version's format (it may hold an
/// older version's records). Both are left exactly where they are.
pub(crate) fn damaged_older_files(user_path: &Path) -> Vec<DamagedFile> {
    let folder = user_path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    let mut out = Vec::new();
    let dns_path = old_dns_path(user_path);
    if let Ok(bytes) = crate::safe_fs::read_user_file(&dns_path) {
        if !String::from_utf8_lossy(&bytes).trim().is_empty() && parse_old_dns(&bytes).is_none() {
            out.push(DamagedFile {
                kind: ChangeKind::Dns,
                target: "dns",
                name: "Older DNS backup (dns_backup.json)",
                message: format!(
                    "the file is damaged, so Warden couldn't read which DNS servers an older version of Warden \
                     changed, and changed nothing. The file is kept as it is in {folder}. Check your DNS servers in \
                     Windows Settings > Network & internet and set them back to automatic if you don't use the ones \
                     shown there. After that you can delete dns_backup.json"
                ),
            });
        }
    }
    let b = Backup::load_from(user_path);
    if b.damaged {
        let current = crate::safe_fs::read_user_file(user_path)
            .ok()
            .and_then(|bytes| version_hint(&String::from_utf8_lossy(&bytes)))
            .is_some_and(|v| v >= crate::backup::BACKUP_VERSION as u64);
        if !current {
            out.push(DamagedFile {
                kind: ChangeKind::Tweak,
                target: "backup.json",
                name: "Warden's backup file (backup.json)",
                message: format!(
                    "the file is damaged, so Warden can't tell whether it holds changes an older version of Warden \
                     made, and changed nothing. The file is kept as it is in {folder}, and a copy was saved there as \
                     backup.corrupt-*.json. If you have an earlier backup.json (for example from a file backup), put \
                     it back there and start Warden again. Otherwise check the settings on the Windows and Network \
                     pages, then delete backup.json to start a new backup"
                ),
            });
        }
    }
    out
}

/// Report each damaged file once: in History, and as lines for the notice.
/// A file History already has a result for is not reported again.
fn report_damaged(files: Vec<DamagedFile>, fx: &mut impl Effects) -> Vec<String> {
    let mut lines = Vec::new();
    for f in files {
        // Not tied to a set-aside time: one report per file, ever.
        if fx.already_recorded(f.kind, f.target, f.name, 0) {
            continue;
        }
        let outcome = Outcome::LeftUnverifiable(f.message);
        fx.record(f.kind, f.target, f.name, "", &outcome, 0);
        lines.push(format!("{}: {}", f.name, outcome.message()));
    }
    lines
}

/// Set aside the records of Warden versions before 0.7.0 found next to
/// `user_path` (backup.json): a whole file of format version 0 or 1;
/// machine-wide records while the protected store isn't set up (a 0.7.0
/// that never got administrator rights kept them there); and
/// `dns_backup.json`. They are written to `legacy-backup.json` and read back
/// before they are removed from where they were. Damaged, locked or newer
/// files are left alone. Idempotent.
pub(crate) fn quarantine(user_path: &Path) -> Result<(), String> {
    // The administrator helper refused the per-user folder before sealing
    // (it isn't a real folder inside its account's profile): there is
    // nothing it may read, so nothing to set aside.
    if user_path.starts_with(crate::helper::SEALED_DATA_DIR) {
        return Ok(());
    }
    let b = Backup::load_from(user_path);
    let mut take = Backup::default();
    let mut keep: Option<Backup> = None;
    let mut remove_user_file = false;
    if b.from_file && !(b.damaged || b.unreadable || b.read_only) {
        if b.older_records {
            take = b.clone();
            remove_user_file = true;
        } else if matches!(crate::protected::store_state(), Ok(false)) {
            let (u, m) = b.split();
            if !part_is_empty(&m) {
                take = m;
                keep = Some(u);
            }
        }
    }
    let dns_path = old_dns_path(user_path);
    let dns = read_old_dns(&dns_path)?;
    if part_is_empty(&take) && dns.is_none() {
        return Ok(());
    }
    let lpath = legacy_path(user_path);
    let mut file = load_legacy(&lpath)?.unwrap_or_default();
    file.absorb(&take, dns.clone().unwrap_or_default());
    file.version = LEGACY_VERSION;
    if file.set_aside_at == 0 {
        file.set_aside_at = crate::util::now();
    }
    save_legacy(&lpath, &file)?;
    if remove_user_file {
        crate::safe_fs::delete_plain_file(user_path)
            .map_err(|e| format!("couldn't remove the older {}: {e}", user_path.display()))?;
    } else if let Some(u) = keep {
        u.save_to(user_path)?;
    }
    if dns.is_some() {
        crate::safe_fs::delete_plain_file(&dns_path)
            .map_err(|e| format!("couldn't remove the older {}: {e}", dns_path.display()))?;
    }
    Ok(())
}

/// Records of an older Warden version are waiting (read-only check, for the
/// uninstaller).
pub fn pending() -> bool {
    let p = crate::backup::backup_path();
    if old_dns_path(&p).exists() || legacy_has_records(&legacy_path(&p)) {
        return true;
    }
    let b = Backup::load_from(&p);
    b.older_records || (matches!(crate::protected::store_state(), Ok(false)) && !part_is_empty(&b.split().1))
}

/// Does another account's Warden folder hold records of changes? For an
/// uninstaller running as a different administrator, which can't undo that
/// account's changes. Read-only: nothing is written there. A file that can't
/// be read or understood counts.
pub fn folder_has_records(dir: &Path) -> bool {
    // Held while it is read, so the folder can't be swapped for a link.
    let _held = match crate::safe_fs::lock_chain(dir) {
        Ok(h) => h,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    let p = dir.join("backup.json");
    let own = match crate::safe_fs::read_user_file(&p) {
        Ok(b) if b.is_empty() => false,
        Ok(b) => String::from_utf8(b)
            .ok()
            .and_then(|t| serde_json::from_str::<Backup>(&crate::backup::strip_bom(t)).ok())
            .is_none_or(|b| !part_is_empty(&b)),
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    };
    // Never through a link: any entry of that name counts.
    own || std::fs::symlink_metadata(old_dns_path(&p)).is_ok() || legacy_has_records(&legacy_path(&p))
}

/// `legacy-backup.json` holds records still to deal with. Read-only (no copy
/// of a damaged file is made). A file that can't be read or understood
/// counts, so nothing it may hold is overlooked; one holding only records
/// kept for reference ([`LegacyFile::set_aside`]) doesn't.
fn legacy_has_records(path: &Path) -> bool {
    let bytes = match crate::safe_fs::read_user_file(path) {
        Ok(b) => b,
        Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
    };
    if std::str::from_utf8(&bytes).is_err() {
        return true;
    }
    let text = crate::backup::strip_bom(String::from_utf8_lossy(&bytes).into_owned());
    if crate::backup::file_version(&text).is_some_and(|v| v > LEGACY_VERSION as u64) {
        return true;
    }
    serde_json::from_str::<LegacyFile>(&text).map_or(true, |f| !items(&f).is_empty())
}

// ---------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------

const STARTUP_PREFIX: &str = "startup_approved:";
const STARTUP_WRITTEN_PREFIX: &str = "startup_written:";

#[derive(Clone, Debug)]
pub(crate) enum Item {
    Registry {
        id: String,
        entry: RegEntry,
    },
    Startup {
        id: String,
        recorded: String,
    },
    PowerPlan {
        created: Option<String>,
        previous: Option<String>,
    },
    Dns(LegacyDns),
    Correction {
        id: String,
    },
    /// `wrote`/`pending`: what the older record says Warden 0.4 to 0.6 wrote
    /// (none for a 0.3 list entry).
    GamePriority {
        exe: String,
        wrote: Option<u32>,
        pending: Option<u32>,
    },
}

fn is_power_or_pagefile(id: &str) -> bool {
    crate::corrections::is_power_value(id) || id == crate::corrections::PAGEFILE
}

/// Every record in the file, in a fixed order.
pub(crate) fn items(f: &LegacyFile) -> Vec<Item> {
    use crate::priority::Entry;
    use crate::tweaks::{EXTRA_CREATED_PLAN, EXTRA_PREV_PLAN};
    let mut out = Vec::new();
    for (id, entries) in &f.tweaks {
        for e in entries {
            out.push(Item::Registry { id: id.clone(), entry: e.clone() });
        }
    }
    if f.tweaks.contains_key("power_plan")
        || f.extras.contains_key(EXTRA_PREV_PLAN)
        || f.extras.contains_key(EXTRA_CREATED_PLAN)
    {
        out.push(Item::PowerPlan {
            created: f.extras.get(EXTRA_CREATED_PLAN).cloned(),
            previous: f.extras.get(EXTRA_PREV_PLAN).cloned(),
        });
    }
    for id in crate::corrections::ALL.iter().filter(|id| is_power_or_pagefile(id)) {
        let has_entries = f.tweaks.get(*id).is_some_and(|e| !e.is_empty());
        if !has_entries && (f.tweaks.contains_key(*id) || f.extras.contains_key(&format!("correction.{id}"))) {
            out.push(Item::Correction { id: id.to_string() });
        }
    }
    for (k, v) in &f.extras {
        if let Some(id) = k.strip_prefix(STARTUP_PREFIX) {
            out.push(Item::Startup { id: id.to_string(), recorded: v.clone() });
        }
    }
    let mut games: Vec<(String, Option<u32>, Option<u32>)> = Vec::new();
    let mut add = |exe: &str, wrote: Option<u32>, pending: Option<u32>| {
        if !exe.is_empty() && !games.iter().any(|(x, ..)| x.eq_ignore_ascii_case(exe)) {
            games.push((exe.to_string(), wrote, pending));
        }
    };
    for e in &f.priority.entries {
        match e {
            Entry::Record(r) => add(&r.exe, Some(r.wrote), r.pending),
            Entry::Unclear { exe, .. } => add(exe, None, None),
        }
    }
    f.game_priorities.iter().for_each(|g| add(g, None, None));
    f.extras
        .keys()
        .filter_map(|k| k.strip_prefix("ifeo_").and_then(|r| r.split_once(':')))
        .for_each(|(_, e)| add(e, None, None));
    out.extend(games.into_iter().map(|(exe, wrote, pending)| Item::GamePriority { exe, wrote, pending }));
    out.extend(f.dns.iter().cloned().map(Item::Dns));
    out
}

/// A stable name for one item, to find it again when the user chooses.
pub(crate) fn item_key(item: &Item) -> String {
    match item {
        Item::Registry { id, entry } => {
            format!("reg|{id}|{}\\{}\\{}", entry.root, entry.path, entry.name).to_ascii_lowercase()
        }
        Item::Startup { id, .. } => format!("startup|{id}"),
        Item::PowerPlan { .. } => "power_plan".into(),
        Item::Dns(d) => format!("dns|{}", d.guid.to_ascii_lowercase()),
        Item::Correction { id } => format!("correction|{id}"),
        Item::GamePriority { exe, .. } => format!("priority|{}", exe.to_ascii_lowercase()),
    }
}

/// Undoing it needs the administrator helper (restoring it asks for
/// administrator permission). Like every older record, it is undone only
/// after the user chose it (review M1).
pub(crate) fn machine_wide(item: &Item) -> bool {
    match item {
        Item::Registry { entry, .. } => !entry.root.eq_ignore_ascii_case("HKCU"),
        Item::PowerPlan { .. } | Item::Dns(_) | Item::GamePriority { .. } => true,
        Item::Startup { .. } | Item::Correction { .. } => false,
    }
}

/// Remove a finished item's records.
fn remove_item(f: &mut LegacyFile, item: &Item) {
    use crate::tweaks::{EXTRA_CREATED_PLAN, EXTRA_PENDING_PLAN, EXTRA_PREV_PLAN};
    match item {
        Item::Registry { id, entry } => {
            if let Some(v) = f.tweaks.get_mut(id) {
                v.retain(|e| !e.same_target(&entry.root, &entry.path, &entry.name));
                if v.is_empty() {
                    f.tweaks.remove(id);
                }
            }
        }
        Item::Startup { id, .. } => {
            f.extras.remove(&format!("{STARTUP_PREFIX}{id}"));
            f.extras.remove(&format!("{STARTUP_WRITTEN_PREFIX}{id}"));
        }
        Item::PowerPlan { .. } => {
            f.tweaks.remove("power_plan");
            for k in [EXTRA_PREV_PLAN, EXTRA_CREATED_PLAN, EXTRA_PENDING_PLAN] {
                f.extras.remove(k);
            }
        }
        Item::Dns(d) => f.dns.retain(|x| !x.guid.eq_ignore_ascii_case(&d.guid)),
        Item::Correction { id } => {
            f.tweaks.remove(id);
            f.extras.remove(&format!("correction.{id}"));
        }
        Item::GamePriority { exe, .. } => {
            f.priority.entries.retain(|e| !e.exe().eq_ignore_ascii_case(exe));
            f.game_priorities.retain(|g| !g.eq_ignore_ascii_case(exe));
            f.extras.retain(|k, _| {
                !k.strip_prefix("ifeo_")
                    .and_then(|r| r.split_once(':'))
                    .is_some_and(|(_, e)| e.eq_ignore_ascii_case(exe))
            });
        }
    }
    let key = item_key(item);
    f.asked.retain(|k| *k != key);
}

/// Text from a record, safe to show: no control characters, bounded length.
fn shown(s: &str) -> String {
    let clean: String = s.chars().filter(|c| !c.is_control()).collect();
    if clean.chars().count() > 120 {
        clean.chars().take(117).collect::<String>() + "..."
    } else {
        clean
    }
}

/// The valid IP addresses of an older DNS record (at most eight), for the
/// user to see. Never applied.
pub(crate) fn listed_servers(v4: &[String], v6: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in v4.iter().chain(v6) {
        if let Ok(ip) = s.trim().parse::<std::net::IpAddr>() {
            let ip = ip.to_string();
            if !out.contains(&ip) && out.len() < 8 {
                out.push(ip);
            }
        }
    }
    out
}

fn tweak_label(id: &str) -> String {
    if let Some(p) = crate::gpu_pref::path_of(id) {
        return format!("Graphics preference for {}", shown(p));
    }
    crate::tweaks::display_name(id).map(str::to_string).unwrap_or_else(|| shown(id))
}

/// Which network adapter (or power plan) a registry value belongs to, when
/// the same setting is kept once for each. Part of the item's name: without
/// it, two adapters' records had the same name, and once one was done the
/// other counted as done too and was dropped.
fn device_tag(path: &str) -> Option<String> {
    let last = path.rsplit('\\').next().unwrap_or("");
    if last.len() == 4 && last.bytes().all(|b| b.is_ascii_digit()) {
        return Some(format!("adapter {last}"));
    }
    path.split('\\').find(|p| crate::tweaks::is_braced_guid(p)).map(str::to_ascii_uppercase)
}

/// The adapter's name for the user to recognise it by (reads only).
fn device_name(path: &str) -> Option<String> {
    let tag = device_tag(path)?;
    let (key, value) = if tag.starts_with('{') {
        let net = r"SYSTEM\CurrentControlSet\Control\Network\{4d36e972-e325-11ce-bfc1-08002be10318}";
        (format!(r"{net}\{tag}\Connection"), "Name")
    } else {
        (path.to_string(), "DriverDesc")
    };
    match crate::backup::read_value_exact("HKLM", &key, value) {
        Ok(Some(RegValue::Sz(s))) if !s.trim().is_empty() => Some(shown(s.trim())),
        _ => None,
    }
}

/// [`describe`], with a name no other record in the file has: two older DNS
/// records can both be called "Ethernet".
fn describe_in(f: &LegacyFile, item: &Item) -> (ChangeKind, String, String, String) {
    let mut d = describe(item);
    if let Item::Dns(this) = item {
        let same = |x: &&LegacyDns| describe(&Item::Dns((*x).clone())).2 == d.2;
        if f.dns.iter().filter(same).count() > 1 {
            d.2 = format!("{} {}", d.2, shown(&this.guid));
        }
    }
    d
}

/// (History kind, target id, name, the record's original as text). The name
/// identifies the record in History (see [`process`]), so it must differ
/// between two records of the same setting.
fn describe(item: &Item) -> (ChangeKind, String, String, String) {
    match item {
        Item::Registry { id, entry } => (
            ChangeKind::Tweak,
            id.clone(),
            match device_tag(&entry.path) {
                Some(tag) => format!("{} ({}, {tag})", tweak_label(id), shown(&entry.name)),
                None => format!("{} ({})", tweak_label(id), shown(&entry.name)),
            },
            format!("Older record: {}", describe_value(entry.original.as_ref())),
        ),
        Item::Startup { id, .. } => {
            let name = id.split_once('|').map(|(_, n)| n).unwrap_or(id);
            (ChangeKind::Startup, id.clone(), format!("Startup: {}", shown(name)), String::new())
        }
        Item::PowerPlan { .. } => (ChangeKind::Tweak, "power_plan".into(), tweak_label("power_plan"), String::new()),
        Item::Dns(d) => {
            let label = if d.alias.is_empty() { shown(&d.guid) } else { shown(&d.alias) };
            let listed = listed_servers(&d.v4_static, &d.v6_static);
            let original = if listed.is_empty() {
                "Older record: automatic (DHCP)".to_string()
            } else {
                format!("Older record: {}", listed.join(", "))
            };
            (ChangeKind::Dns, "dns".into(), format!("DNS servers ({label})"), original)
        }
        Item::Correction { id } => (ChangeKind::Tweak, id.clone(), tweak_label(id), String::new()),
        Item::GamePriority { exe, .. } => {
            (ChangeKind::GamePriority, exe.clone(), format!("CPU priority for {}", shown(exe)), String::new())
        }
    }
}

// ---------------------------------------------------------------------------
// This version's own records for the same setting (review M4)
// ---------------------------------------------------------------------------

/// Why an older record is set aside when this version keeps its own record.
/// The older record is kept for reference only ([`LegacyFile::set_aside`],
/// review L-N2).
const HELD: &str = "this version of Warden keeps its own record for this setting, from a change made after the \
                    upgrade. Revert (or Restore) for this setting puts back the value it had before this version of \
                    Warden changed it, not the one in the older record. The older record was set aside for \
                    reference in legacy-backup.json and won't be used";

/// The outcome says this version keeps its own record ([`HELD`]).
fn is_held(o: &Outcome) -> bool {
    matches!(o, Outcome::LeftUnverifiable(m) if m == HELD)
}

/// Pure: does this version hold a record for the same setting? `dns`: the
/// adapters in this version's DNS backup. Then the older record must never
/// be used: it would overwrite what this version restores (review M4).
pub(crate) fn held_by(b: &Backup, dns: &[String], item: &Item) -> bool {
    use crate::tweaks::{EXTRA_CREATED_PLAN, EXTRA_PREV_PLAN};
    match item {
        Item::Registry { entry, .. } => {
            b.tweaks.values().flatten().any(|e| e.same_target(&entry.root, &entry.path, &entry.name))
        }
        Item::Startup { id, .. } => b.extras.contains_key(&format!("{STARTUP_PREFIX}{id}")),
        Item::PowerPlan { .. } => {
            b.has("power_plan") || b.extras.contains_key(EXTRA_PREV_PLAN) || b.extras.contains_key(EXTRA_CREATED_PLAN)
        }
        Item::Dns(d) => {
            let g = d.guid.trim().trim_start_matches('{').trim_end_matches('}');
            dns.iter().any(|x| x.trim().trim_start_matches('{').trim_end_matches('}').eq_ignore_ascii_case(g))
        }
        Item::Correction { .. } => false,
        Item::GamePriority { exe, .. } => b.priority.entries.iter().any(|e| e.exe().eq_ignore_ascii_case(exe)),
    }
}

/// The item an operation is about (for the helper's own check).
fn op_item(op: &LegacyOp) -> Option<Item> {
    Some(match op {
        LegacyOp::Registry { id, root, path, name, original } => Item::Registry {
            id: id.clone(),
            entry: RegEntry {
                device: None,
                root: root.clone(),
                path: path.clone(),
                name: name.clone(),
                original: original.clone(),
                written: None,
                origin: None,
            },
        },
        LegacyOp::PowerPlan { created, previous } => {
            Item::PowerPlan { created: created.clone(), previous: previous.clone() }
        }
        LegacyOp::DnsToAutomatic { guid } => Item::Dns(LegacyDns { guid: guid.clone(), ..Default::default() }),
        LegacyOp::GamePriority { exe, wrote, pending } => {
            Item::GamePriority { exe: exe.clone(), wrote: *wrote, pending: *pending }
        }
    })
}

// ---------------------------------------------------------------------------
// Processing
// ---------------------------------------------------------------------------

/// Everything the migration does to the PC or to History (the real thing in
/// Warden, fakes in tests).
pub(crate) trait Effects {
    fn registry(&mut self, id: &str, e: &RegEntry) -> Outcome;
    fn startup(&mut self, id: &str, recorded: &str) -> Outcome;
    fn power_plan(&mut self, created: Option<&str>, previous: Option<&str>) -> Outcome;
    fn dns(&mut self, guid: &str) -> Outcome;
    fn game_priority(&mut self, exe: &str, wrote: Option<u32>, pending: Option<u32>) -> Outcome;
    /// This version keeps its own record for the item's setting ([`held_by`]).
    fn held_now(&mut self, item: &Item) -> bool;
    fn record(&mut self, kind: ChangeKind, target: &str, name: &str, original: &str, outcome: &Outcome, since: u64);
    /// A final result (not a failure) was already recorded for this record
    /// since `since` (review F2).
    fn already_recorded(&mut self, kind: ChangeKind, target: &str, name: &str, since: u64) -> bool;
}

/// The real effects. Once the administrator helper can't be reached (for
/// example the user declined Windows' prompt), the remaining machine-wide
/// records fail at once with the same reason instead of asking again for each.
#[derive(Default)]
struct Live {
    unreachable: Option<String>,
    /// This version's records, read once per run.
    held: Option<(Backup, Vec<String>)>,
}

impl Live {
    fn send(&mut self, op: LegacyOp) -> Outcome {
        if let Some(e) = &self.unreachable {
            return Outcome::Failed(e.clone());
        }
        match crate::elevated::legacy_restore(op) {
            Ok(o) => o,
            Err(e) => {
                self.unreachable = Some(e.clone());
                Outcome::Failed(e)
            }
        }
    }
}

impl Effects for Live {
    fn registry(&mut self, id: &str, e: &RegEntry) -> Outcome {
        self.send(LegacyOp::Registry {
            id: id.into(),
            root: e.root.to_ascii_uppercase(),
            path: e.path.clone(),
            name: e.name.clone(),
            original: e.original.clone(),
        })
    }
    fn startup(&mut self, id: &str, recorded: &str) -> Outcome {
        if crate::util::runs_as_other_account() {
            return Outcome::Failed(crate::util::OTHER_ACCOUNT.into());
        }
        crate::startup::older_record_restore_user(id, recorded)
    }
    fn power_plan(&mut self, created: Option<&str>, previous: Option<&str>) -> Outcome {
        self.send(LegacyOp::PowerPlan { created: created.map(str::to_string), previous: previous.map(str::to_string) })
    }
    fn dns(&mut self, guid: &str) -> Outcome {
        self.send(LegacyOp::DnsToAutomatic { guid: guid.into() })
    }
    fn game_priority(&mut self, exe: &str, wrote: Option<u32>, pending: Option<u32>) -> Outcome {
        self.send(LegacyOp::GamePriority { exe: exe.into(), wrote, pending })
    }
    fn held_now(&mut self, item: &Item) -> bool {
        let (b, dns) = self.held.get_or_insert_with(|| (Backup::load(), crate::net_dns::backup_guids()));
        held_by(b, dns, item)
    }
    fn record(&mut self, kind: ChangeKind, target: &str, name: &str, original: &str, outcome: &Outcome, since: u64) {
        crate::history::record_migration(
            kind,
            target,
            name,
            original,
            outcome.message(),
            outcome.history_status(),
            since,
        );
    }
    fn already_recorded(&mut self, kind: ChangeKind, target: &str, name: &str, since: u64) -> bool {
        crate::history::migration_resolved(kind, target, name, since)
    }
}

/// The outcome for one item that needs nothing but the record (and this
/// version's own records) to decide, so a record outside Warden's catalogue
/// never reaches the registry or the helper. `None`: it must be checked
/// against the live system.
fn precheck(item: &Item, fx: &mut impl Effects) -> Option<Outcome> {
    match item {
        Item::Registry { id, entry } => {
            let root = entry.root.to_ascii_uppercase();
            if !crate::tweaks::restore_target_allowed(id, &root, &entry.path, &entry.name) {
                return Some(Outcome::LeftUnverifiable(format!(
                    "{} isn't a value this Warden change ever writes, so Warden left it alone",
                    shown(&format!("{}\\{}\\{}", entry.root, entry.path, entry.name))
                )));
            }
            if crate::tweaks::legacy_value_rule(id, &root, &entry.path, &entry.name).is_none() {
                return Some(Outcome::LeftUnverifiable(
                    "Warden can't check this older record safely, so it left the setting as it is".into(),
                ));
            }
        }
        Item::Startup { id, .. } => {
            if crate::startup::is_machine_id(id) {
                return Some(Outcome::LeftUnverifiable(
                    "a startup entry of all users; Warden left it as it is. Check it in Task Manager > Startup apps \
                     if you want to change it"
                        .into(),
                ));
            }
        }
        Item::Correction { .. } => {
            return Some(Outcome::LeftUnverifiable(
                "Warden can't check this older record, so the setting was left as it is. Check it on the Windows page"
                    .into(),
            ))
        }
        Item::GamePriority { exe, .. } => {
            if !crate::priority::ownership::valid_exe_name(exe) {
                return Some(Outcome::LeftUnverifiable(
                    "the older record doesn't name a valid program file, so Warden left it".into(),
                ));
            }
        }
        Item::PowerPlan { .. } | Item::Dns(_) => {}
    }
    fx.held_now(item).then(|| Outcome::LeftUnverifiable(HELD.into()))
}

/// Undo one item on the live system (after [`precheck`]).
fn act(item: &Item, fx: &mut impl Effects) -> Outcome {
    match item {
        Item::Registry { id, entry } => fx.registry(id, entry),
        Item::Startup { id, recorded } => fx.startup(id, recorded),
        Item::PowerPlan { created, previous } => fx.power_plan(created.as_deref(), previous.as_deref()),
        Item::Dns(d) => fx.dns(&d.guid),
        Item::GamePriority { exe, wrote, pending } => fx.game_priority(exe, *wrote, *pending),
        Item::Correction { .. } => Outcome::LeftUnverifiable("Warden can't check this older record".into()),
    }
}

/// The once-only summary for the user.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notice {
    pub undone: Vec<String>,
    pub left: Vec<String>,
    pub needs_you: Vec<String>,
    /// Machine-wide settings waiting for the user's choice (never undone
    /// without it, review M1).
    pub waiting: Vec<String>,
    /// Some of `waiting` weren't shown to the user before (review L2).
    pub ask: bool,
    /// Something failed: the records are kept.
    pub retry: bool,
    /// The failures among `needs_you` (the rest are notes, such as DNS
    /// servers an older record listed).
    pub(crate) failed: Vec<String>,
    /// Some result here was recorded in History (the waiting settings and
    /// a problem that stopped the run aren't).
    pub(crate) recorded: bool,
    waiting_keys: Vec<String>,
}

impl Notice {
    fn problem(msg: String) -> Notice {
        Notice { needs_you: vec![msg.clone()], failed: vec![msg], retry: true, ..Default::default() }
    }

    /// Saving the reduced file failed: stop, keep the records.
    fn save_failed(&mut self, e: &str) {
        let line = format!("Warden couldn't save its progress ({e}); it tries again next start");
        self.retry = true;
        self.failed.push(line.clone());
        self.needs_you.push(line);
    }

    fn add(&mut self, name: &str, o: &Outcome) {
        let line = format!("{name}: {}", o.message());
        match o {
            Outcome::Restored(_) => self.undone.push(line),
            Outcome::Failed(_) => {
                self.retry = true;
                self.failed.push(line.clone());
                self.needs_you.push(line);
            }
            _ => self.left.push(line),
        }
    }

    /// Nothing to tell the user.
    pub fn is_empty(&self) -> bool {
        self.undone.is_empty()
            && self.left.is_empty()
            && self.needs_you.is_empty()
            && self.waiting.is_empty()
            && !self.retry
    }

    /// Worth showing in the window at start-up: a result, or a choice the
    /// user hasn't been told about yet. Choices already shown stay on
    /// History's "Restore older settings" without a notice (review L2).
    pub fn should_show(&self) -> bool {
        !(self.undone.is_empty() && self.left.is_empty() && self.needs_you.is_empty() && !self.retry) || self.ask
    }

    /// The start-up notice's opening, built from what it lists. Nothing is
    /// changed at start, so it always says so; it mentions the choice only
    /// when something waits for one, and History only for results that are
    /// really in it.
    pub fn intro(&self) -> String {
        let mut out = vec!["Warden changed nothing."];
        if !self.waiting.is_empty() {
            out.push("Each setting waiting for your choice stays as it is until you undo it or keep it.");
        }
        let in_history = !self.undone.is_empty() || !self.left.is_empty() || self.recorded;
        if in_history {
            out.push(if self.waiting.is_empty() {
                "Each result is also listed in History."
            } else {
                "The other results are also listed in History."
            });
        }
        out.join(" ")
    }

    /// Plain text (command-line summary, `--migrate-older`).
    pub fn text(&self) -> String {
        self.text_with("Waiting for your choice in Warden (History > Restore older settings)", None)
    }

    /// Plain text for the uninstaller (`--revert-all`). Warden is being
    /// removed, so the settings waiting for a choice aren't pointed to a
    /// screen in it (review L-N1).
    pub fn uninstall_text(&self) -> String {
        self.text_with(
            "Changed by an older version of Warden and left as they are",
            Some(
                "Warden's data is kept unless you delete it, so if you install Warden again you can review these \
                 settings there. You can also change them in Windows yourself.",
            ),
        )
    }

    fn text_with(&self, waiting_title: &str, waiting_note: Option<&str>) -> String {
        let mut out = vec!["Warden checked the changes an older version of Warden made.".to_string()];
        for (title, lines) in [
            ("Undone", &self.undone),
            ("Left as they are", &self.left),
            ("Needs your attention", &self.needs_you),
            (waiting_title, &self.waiting),
        ] {
            if !lines.is_empty() {
                out.push(format!("{title}: {}", lines.join("; ")));
            }
        }
        if let Some(note) = waiting_note.filter(|_| !self.waiting.is_empty()) {
            out.push(note.to_string());
        }
        out.join("\r\n")
    }
}

/// Which waiting records a run may undo. Every one but [`Pick::Nothing`] is
/// the user's own explicit request; each item still goes through every check
/// ([`precheck`], then the live checks of the restore itself).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pick<'a> {
    /// Start-up and `--migrate-older`: nothing on the PC is changed.
    Nothing,
    /// The one item the user chose on the "Settings from an older version"
    /// screen (History > Restore older settings).
    One(&'a str),
    /// The uninstaller's "undo all of them now" (`--revert-all`): every
    /// per-user record of the account it runs as; machine-wide ones keep
    /// waiting, as before.
    PerUser,
    /// Overview's "Revert everything": every record, except game priorities
    /// Warden can't tell from the user's own.
    All,
}

impl Pick<'_> {
    /// This run undoes `item` (once [`precheck`] left it to the live checks).
    fn acts_on(self, item: &Item) -> bool {
        match self {
            Pick::Nothing => false,
            Pick::One(_) => true,
            // The record doesn't say what Warden set, so the priority there
            // now may be the user's own: only their own choice of this one
            // game removes it.
            Pick::All => !matches!(item, Item::GamePriority { wrote: None, pending: None, .. }),
            Pick::PerUser => !machine_wide(item),
        }
    }
}

/// Process the items: act, record in History, and drop finished items from
/// the file (saved after each, so a second run never repeats or re-reports
/// one). Stops if the file can't be saved. A failed restore keeps its record.
///
/// `Pick::Nothing` (start-up and `--migrate-older`): nothing on the PC is
/// changed. Items settled by [`precheck`] alone (left by rule, held by this
/// version) are recorded; every other item, per-user or machine-wide, is only
/// listed as waiting for the user's choice (review M1). The other picks undo
/// what the user asked for ([`Pick`]); the rest is listed as waiting.
///
/// Result recording is idempotent across retries (review F2): if an earlier
/// run already recorded a final result for an item but couldn't save the
/// file without it, the item is only dropped now: not acted on, recorded or
/// reported again.
pub(crate) fn process(
    file: &mut LegacyFile,
    fx: &mut impl Effects,
    mut save: impl FnMut(&LegacyFile) -> Result<(), String>,
    pick: Pick,
) -> Notice {
    let mut notice = Notice::default();
    let since = file.set_aside_at;
    for item in items(file) {
        let key = item_key(&item);
        if matches!(pick, Pick::One(k) if k != key) {
            continue;
        }
        let (kind, target, name, original) = describe_in(file, &item);
        if fx.already_recorded(kind, &target, &name, since) {
            if fx.held_now(&item) {
                file.keep_for_reference(&item);
            }
            remove_item(file, &item);
            if let Err(e) = save(file) {
                notice.save_failed(&e);
                break;
            }
            continue;
        }
        let mut outcome = match precheck(&item, fx) {
            Some(o) => o,
            None if !pick.acts_on(&item) => {
                notice.waiting.push(name);
                notice.waiting_keys.push(key);
                continue;
            }
            None => act(&item, fx),
        };
        let held = is_held(&outcome);
        // Whatever happened to the adapter (set to automatic, left, gone,
        // failed), the user is told which servers the older record listed:
        // only valid addresses, shown, never applied (review F3).
        if let Item::Dns(d) = &item {
            let listed = listed_servers(&d.v4_static, &d.v6_static);
            if !listed.is_empty() {
                outcome.message_mut().push_str(&format!(
                    ". The older record listed these DNS servers: {}. Warden never puts servers from an older record \
                     back because the record can't be trusted; if you used them, enter them again in Windows Settings",
                    listed.join(", ")
                ));
                notice.needs_you.push(format!(
                    "{name}: the older record listed {}. If you used these servers, enter them again in Windows \
                     Settings > Network & internet.",
                    listed.join(", ")
                ));
            }
        }
        fx.record(kind, &target, &name, &original, &outcome, since);
        notice.recorded = true;
        notice.add(&name, &outcome);
        if held {
            file.keep_for_reference(&item);
        }
        if outcome.resolved() {
            remove_item(file, &item);
            if let Err(e) = save(file) {
                notice.save_failed(&e);
                break;
            }
        }
    }
    notice
}

/// The whole migration for the records next to `user_path`. `None`: there
/// was nothing to do (every upgrade from 0.7.0 or later). A damaged file of
/// an older version is kept as it is and reported once, first in the notice.
pub(crate) fn run_with(user_path: &Path, fx: &mut impl Effects) -> Option<Notice> {
    run_picking(user_path, fx, Pick::Nothing)
}

/// [`run_with`], undoing the records `pick` names (the user's explicit
/// request: "Revert everything", or the uninstaller's "undo all of them").
pub(crate) fn run_picking(user_path: &Path, fx: &mut impl Effects, pick: Pick) -> Option<Notice> {
    let damaged = report_damaged(damaged_older_files(user_path), fx);
    let notice = run_records(user_path, fx, pick);
    if damaged.is_empty() {
        return notice;
    }
    let mut notice = notice.unwrap_or_default();
    notice.recorded = true;
    notice.needs_you.splice(0..0, damaged);
    Some(notice)
}

/// The migration of the readable records (see [`run_with`]).
fn run_records(user_path: &Path, fx: &mut impl Effects, pick: Pick) -> Option<Notice> {
    if let Err(e) = quarantine(user_path) {
        return Some(Notice::problem(format!(
            "Warden couldn't set aside the records of an older version ({e}). Nothing was changed; Warden tries \
             again next time it starts."
        )));
    }
    let lpath = legacy_path(user_path);
    let mut file = match load_legacy(&lpath) {
        Ok(Some(f)) => f,
        Ok(None) => return None,
        Err(e) => return Some(Notice::problem(e)),
    };
    let had_items = !items(&file).is_empty();
    // Warden's own backup can't be read whole (damaged, missing, newer):
    // restores are paused, this migration's included. The older records are
    // kept and checked again at the next start.
    if had_items {
        if let Some(reason) = crate::backup::restores_blocked() {
            return Some(Notice::problem(blocked_text(&reason)));
        }
    }
    let mut notice = process(&mut file, fx, |f| save_legacy(&lpath, f), pick);
    // Ask once (review L2): choices the user was told about don't bring the
    // notice back at every start.
    let new: Vec<String> = notice.waiting_keys.iter().filter(|k| !file.asked.contains(k)).cloned().collect();
    if !new.is_empty() {
        notice.ask = true;
        file.asked.extend(new);
        // Best effort: if it isn't saved, the user is only told again.
        let _ = save_legacy(&lpath, &file);
    }
    if file.is_done() {
        // Everything is done: the older records are no longer needed.
        if let Err(e) = crate::safe_fs::delete_plain_file(&lpath) {
            notice.needs_you.push(format!("Warden couldn't remove {} ({e})", lpath.display()));
        }
    }
    (had_items && !notice.is_empty()).then_some(notice)
}

/// What the user is told when Warden's own backup can't be read whole, so
/// the older records can't be checked.
fn blocked_text(reason: &str) -> String {
    format!(
        "Warden changed nothing for the settings an older version of Warden changed: {reason} Their records are \
         kept, and Warden checks them again next time it starts. You choose what to undo."
    )
}

static NOTICE: Mutex<Option<Notice>> = Mutex::new(None);

/// Run the migration (window start-up and the command-line options). It
/// never undoes a setting, per-user or machine-wide, and never asks for
/// administrator rights: every older change waits for the user's choice.
pub fn run() -> Option<Notice> {
    run_with(&crate::backup::backup_path(), &mut Live::default())
}

/// The uninstaller's "undo all of them now" (`--revert-all`, the user's
/// explicit choice): the migration, then every waiting per-user record of
/// this account is undone with the same checks as the user's own choice.
/// Machine-wide ones keep waiting, as before. Run as another account than
/// the one signed in (threat model B2), nothing per-user is undone: it
/// would be that account's settings, not the user's. A record whose undo
/// fails is kept.
pub fn run_for_uninstall() -> Option<Notice> {
    let pick = if crate::util::runs_as_other_account() { Pick::Nothing } else { Pick::PerUser };
    run_picking(&crate::backup::backup_path(), &mut Live::default(), pick)
}

/// Overview's "Revert everything" (the user's explicit request): every
/// waiting older record is undone, with the same checks as History > Restore
/// older settings (checked against the live value, left if it changed since,
/// each result in History). A record whose undo fails is kept.
pub fn restore_all() -> Option<Notice> {
    run_picking(&crate::backup::backup_path(), &mut Live::default(), Pick::All)
}

/// Start-up: run it and keep the notice for the window, if it has anything
/// the user hasn't seen.
pub fn run_at_startup() {
    let n = run().filter(Notice::should_show);
    *NOTICE.lock().unwrap_or_else(|p| p.into_inner()) = n;
}

/// The notice, once.
pub fn take_notice() -> Option<Notice> {
    NOTICE.lock().unwrap_or_else(|p| p.into_inner()).take()
}

// ---------------------------------------------------------------------------
// The user's choice (review M1)
// ---------------------------------------------------------------------------

/// One setting from an older record, as the user sees it before choosing:
/// what it is now and what Warden would write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub key: String,
    pub name: String,
    pub now: String,
    pub would_write: String,
    pub note: String,
    /// Restore would change something (otherwise only "Leave as it is").
    pub can_restore: bool,
    /// Restoring it asks for administrator permission (a setting for the
    /// whole PC).
    pub needs_admin: bool,
}

/// Number of older records waiting for the user's choice (a read of one
/// small file).
pub fn waiting_count() -> usize {
    match load_legacy(&legacy_path(&crate::backup::backup_path())) {
        Ok(Some(f)) => items(&f).len(),
        _ => 0,
    }
}

/// The waiting settings with their live values (read-only; run it off the
/// UI thread: it reads the registry and runs powercfg).
pub fn choices() -> Vec<Choice> {
    let Ok(Some(f)) = load_legacy(&legacy_path(&crate::backup::backup_path())) else {
        return Vec::new();
    };
    let (b, dns) = (Backup::load(), crate::net_dns::backup_guids());
    items(&f)
        .into_iter()
        .map(|item| {
            let mut c = preview(&item, &b, &dns);
            c.name = describe_in(&f, &item).2;
            // Which adapter this is, by the name Windows shows.
            if let Item::Registry { entry, .. } = &item {
                if let Some(n) = device_name(&entry.path) {
                    c.note = if c.note.is_empty() { format!("On {n}") } else { format!("On {n}. {}", c.note) };
                }
            }
            c
        })
        .collect()
}

/// A per-user registry value can't be restored: Warden runs as another
/// account than the one signed in (`elevated::legacy_restore` refuses it),
/// so it isn't offered. Per-user startup switches check this in
/// [`crate::startup::older_record_preview_user`].
fn per_user_value_refused(item: &Item, other_account: bool) -> bool {
    other_account && matches!(item, Item::Registry { .. }) && !machine_wide(item)
}

/// What restoring `item` would do on this PC now (reads only).
fn preview(item: &Item, b: &Backup, dns: &[String]) -> Choice {
    let (_, _, name, _) = describe(item);
    let mut c = Choice {
        key: item_key(item),
        name,
        now: "unknown".into(),
        would_write: "nothing: Warden leaves it as it is".into(),
        note: String::new(),
        can_restore: false,
        needs_admin: machine_wide(item),
    };
    if held_by(b, dns, item) {
        c.note = HELD.into();
        return c;
    }
    if per_user_value_refused(item, crate::util::runs_as_other_account()) {
        c.note = crate::util::OTHER_ACCOUNT.into();
        return c;
    }
    // (now, would write, note) or why nothing would be written.
    let plan: Result<(String, String, String), Outcome> = match item {
        Item::Registry { id, entry } => {
            let mut io = WinRegAccess;
            let root = entry.root.to_ascii_uppercase();
            c.now = describe_value(io.read(&root, &entry.path, &entry.name).ok().flatten().as_ref());
            plan_registry(&mut io, id, &root, &entry.path, &entry.name, entry.original.as_ref()).map(|p| {
                let would = match &p.target {
                    Some(v) => describe_value(Some(v)),
                    None => "no value (removed, so Windows decides)".into(),
                };
                let note = if p.used_default {
                    "Windows' default: the older record's value isn't one Warden puts back".to_string()
                } else {
                    String::new()
                };
                (describe_value(p.live.as_ref()), would, note)
            })
        }
        Item::PowerPlan { created, previous } => {
            let mut io = WinPower;
            match (io.active(), io.list()) {
                (Ok(active), Ok(list)) => {
                    let label = |g: &str| crate::tweaks::plan_name_from_list(&list, g).unwrap_or_else(|| g.to_string());
                    c.now = plan_guid(&active).map(|g| label(&g)).unwrap_or_default();
                    let ultimate = io.ultimate_name();
                    plan_decision(&active, &list, ultimate.as_deref(), created.as_deref(), previous.as_deref()).map(
                        |(target, copy)| {
                            let note = if copy.is_some() {
                                "Warden's copy of Ultimate Performance is deleted afterwards".to_string()
                            } else {
                                String::new()
                            };
                            (c.now.clone(), format!("the {} power plan", label(&target)), note)
                        },
                    )
                }
                (Err(e), _) | (_, Err(e)) => Err(Outcome::Failed(e)),
            }
        }
        Item::Dns(d) => {
            let listed = listed_servers(&d.v4_static, &d.v6_static);
            let never = if listed.is_empty() {
                String::new()
            } else {
                format!(
                    "The older record listed {}; Warden never puts servers from an older record back",
                    listed.join(", ")
                )
            };
            match crate::net_dns::older_record_preview(&d.guid) {
                Ok((now, true)) => Ok((now, "automatic (DHCP)".into(), never)),
                Ok((now, false)) => {
                    c.now = now;
                    Err(Outcome::LeftChanged(
                        format!("DNS isn't set to one of Warden's presets now, so Warden leaves it as it is. {never}")
                            .trim_end()
                            .to_string(),
                    ))
                }
                Err(e) => Err(Outcome::Failed(e)),
            }
        }
        Item::GamePriority { exe, wrote, pending } => {
            let reg = crate::priority::reg::WinRegistry;
            plan_game_priority(&reg, exe, *wrote, *pending)
                .map(|now| (now, "no value: normal priority (Windows' default)".into(), priority_location(exe)))
        }
        Item::Startup { id, recorded } => crate::startup::older_record_preview_user(id, recorded),
        Item::Correction { .. } => Err(Outcome::LeftUnverifiable(
            "Warden can't check this older record, so it leaves the setting as it is".into(),
        )),
    };
    match plan {
        Ok((now, would, note)) => {
            c.now = now;
            c.would_write = would;
            c.note = note;
            c.can_restore = true;
        }
        Err(o) => c.note = o.message().to_string(),
    }
    c
}

/// The user chose, for the waiting setting `key`: restore it (through the
/// administrator helper, with every check) or leave it as it is. Either way
/// the result goes to History; a failure keeps it waiting. `(ok, message)`.
pub fn choose(key: &str, restore: bool) -> (bool, String) {
    choose_with(&crate::backup::backup_path(), &mut Live::default(), key, restore)
}

pub(crate) fn choose_with(user_path: &Path, fx: &mut impl Effects, key: &str, restore: bool) -> (bool, String) {
    let lpath = legacy_path(user_path);
    let mut file = match load_legacy(&lpath) {
        Ok(Some(f)) => f,
        Ok(None) => return (true, "Nothing from an older version of Warden is waiting.".into()),
        Err(e) => return (false, e),
    };
    let Some(item) = items(&file).into_iter().find(|i| item_key(i) == key) else {
        return (true, "This older record was already dealt with.".into());
    };
    if let Some(reason) = crate::backup::restores_blocked() {
        return (false, format!("Nothing was changed: {reason}"));
    }
    let (ok, text) = if restore {
        let n = process(&mut file, fx, |f| save_legacy(&lpath, f), Pick::One(key));
        let text = n.undone.iter().chain(&n.left).chain(&n.needs_you).cloned().collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            (!n.retry, "This older record was already dealt with.".to_string())
        } else {
            (!n.retry, text)
        }
    } else {
        let (kind, target, name, original) = describe_in(&file, &item);
        let o = Outcome::Kept("left as it is, as you chose. Warden won't change it".into());
        fx.record(kind, &target, &name, &original, &o, file.set_aside_at);
        remove_item(&mut file, &item);
        match save_legacy(&lpath, &file) {
            Ok(()) => (true, format!("{name}: {}", o.message())),
            Err(e) => (false, format!("{name}: Warden couldn't save its progress ({e})")),
        }
    };
    if file.is_done() {
        let _ = crate::safe_fs::delete_plain_file(&lpath);
    }
    (ok, text)
}

// ---------------------------------------------------------------------------
// Item 7: records 0.7.0 moved into the protected store
// ---------------------------------------------------------------------------

/// `extras` key prefix of a set-aside record (see [`screen_moved_records`]):
/// `older_record_unchecked:<tweak id>|<root>\<path>\<name>`, valued with the
/// record's claimed original as text. Kept for reference only: nothing ever
/// restores from it (no restore path reads `extras` keys with this prefix).
pub(crate) const UNCHECKED_PREFIX: &str = "older_record_unchecked:";

/// In the result of an undo that set such a record aside.
pub(crate) const SET_ASIDE: &str = "Warden set this record aside and won't restore it";

/// Before a Revert (or a new Apply) of `id`: machine-wide registry entries of
/// [`Origin::Older`] (saved by Warden 0.7 or earlier without a record of what
/// Warden wrote; Warden 0.7.0 moved such entries in from an
/// older version's per-user file, and saved some of its own this way when a
/// change failed, which can't be told apart: review L-N3) get the migration's checks, and only
/// entries that pass them stay in the backup:
/// - live value still Warden's and the original one the catalogue knows (or
///   a Windows default exists): kept, with the original replaced by that
///   checked value and Warden's value noted, so the restore that follows
///   writes only that;
/// - live value no longer Warden's: dropped (the later change is kept, as in
///   audit C3) and named in the result;
/// - anything Warden can't check (no catalogue rule for the value, the live
///   value can't be read, or an original Warden doesn't know with no Windows
///   default): set aside under [`UNCHECKED_PREFIX`] in `extras`, never
///   restored, and named in the result as unresolved.
///
/// So no unchecked original of such an entry can reach a restore (review F1).
/// Records this version made ([`Origin::Current`], review M2) and
/// per-user entries are left to the normal checks.
pub(crate) fn screen_moved_records(
    b: &mut Backup,
    id: &str,
    mut read: impl FnMut(&str, &str, &str) -> Result<Option<RegValue>, String>,
) -> Vec<String> {
    let Some(entries) = b.tweaks.get_mut(id) else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    let mut set_aside: Vec<(String, String)> = Vec::new();
    entries.retain_mut(|e| {
        let older = crate::backup::classify_origin(e.origin, e.written.is_some()) == Origin::Older;
        if !older || !e.root.eq_ignore_ascii_case("HKLM") {
            return true;
        }
        let shown_target = shown(&format!("{}\\{}\\{}", e.root, e.path, e.name));
        let mut aside = |why: &str| {
            notes.push(format!(
                "{shown_target} ({why}; {SET_ASIDE}, so the setting stays \
                 as it is now. The record lists {} as the value before Warden's change. Check the setting yourself \
                 if you want to change it)",
                shown(&describe_value(e.original.as_ref()))
            ));
            set_aside.push((
                format!("{UNCHECKED_PREFIX}{id}|{}\\{}\\{}", e.root, e.path, e.name),
                format!("Older record: {}", describe_value(e.original.as_ref())),
            ));
            false
        };
        let Some(ValueRule::Whole { warden, known, default, .. }) =
            crate::tweaks::legacy_value_rule(id, &e.root, &e.path, &e.name)
        else {
            // Review L-N3: this is also where a record Warden 0.7.0 saved for
            // its own change lands when it couldn't note what it wrote (its
            // failure paths). Nothing in the record tells that apart from one
            // moved in from a file other programs could change, so the text
            // says what is known and claims neither.
            return aside(
                "an older version of Warden saved this record without noting the value it wrote, so Warden can't \
                 confirm the record and has no safe value to check it against",
            );
        };
        let live = match read(&e.root, &e.path, &e.name) {
            Ok(v) => v,
            Err(_) => return aside("Warden couldn't read its current value to check this record"),
        };
        match decide_whole(&warden, &known, default.as_ref(), live.as_ref(), e.original.as_ref()) {
            WholePlan::Changed => {
                notes.push(format!("{shown_target} (changed since Warden's change)"));
                false
            }
            WholePlan::UnknownOriginal => aside("its recorded original isn't a value Warden puts back"),
            // Already as it should be: nothing to undo.
            WholePlan::Restore { target, .. } if target == live => false,
            WholePlan::Restore { target, .. } => {
                e.original = target;
                e.written = live;
                true
            }
        }
    });
    if entries.is_empty() {
        b.tweaks.remove(id);
    }
    for (k, v) in set_aside {
        b.extras.entry(k).or_insert(v);
    }
    notes
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod adversarial_tests;
