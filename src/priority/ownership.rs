//! Ownership records for per-game CPU priority, live-state classification and
//! the v0.3 → v0.4 migration. Pure: all registry access goes through the
//! `Registry` trait, all History access through `Evidence` values.
//! Spec: docs/design/v0.4-features.md section 2.G.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::reg::{Registry, Val};

/// `HKLM\` + this = the IFEO root (64-bit view).
pub const IFEO: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options";
pub const PERF_OPTIONS: &str = "PerfOptions";
pub const CPU_PRIORITY: &str = "CpuPriorityClass";
/// Values Warden may write: 3 = High, 6 = Above normal. Never Realtime.
pub const HIGH: u32 = 3;
pub const ABOVE_NORMAL: u32 = 6;

pub fn exe_key(exe: &str) -> String {
    format!(r"{IFEO}\{exe}")
}
pub fn perf_key(exe: &str) -> String {
    format!(r"{IFEO}\{exe}\{PERF_OPTIONS}")
}

/// Shape check for an executable file name (no paths, no wildcards). The
/// protected-component list is checked separately (on add only, F7).
pub fn valid_exe_name(exe: &str) -> bool {
    let exe = exe.trim();
    exe.len() > 4
        && exe.len() <= 100
        && exe.to_ascii_lowercase().ends_with(".exe")
        && !exe.contains(['\\', '/', ':', '"', '*', '?', '<', '>', '|'])
        && exe.is_ascii()
        && !exe.chars().any(|c| c.is_control())
        && exe != ".exe"
        && !exe.starts_with('.')
}

// ---------------------------------------------------------------------------
// Stored records (backup.json → "priority")
// ---------------------------------------------------------------------------

/// What existed before Warden first wrote the value.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Prior {
    /// No CpuPriorityClass value. Whether the two keys already existed decides
    /// which (empty) keys Warden may delete on removal.
    Absent { exe_key_existed: bool, perf_key_existed: bool },
    /// A DWORD value existed (only possible for migrated v0.3 records, which
    /// took over an existing value; v0.4 refuses that, F1). Never written back:
    /// Remove restores Normal by deleting the value (see `remove`).
    Value(u32),
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    V04,
    MigratedFromV03,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// As entered / stored; matched case-insensitively.
    pub exe: String,
    /// The value Warden last wrote and verified (3 or 6).
    pub wrote: u32,
    /// A change Warden started but has not confirmed yet (crash safety): the
    /// live value equal to `pending` is also Warden's own write.
    #[serde(default)]
    pub pending: Option<u32>,
    pub prior: Prior,
    pub origin: Origin,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub enum Entry {
    Record(Record),
    /// Warden can't establish what it wrote: it never changes the registry for
    /// this executable; the user can only Forget the entry.
    Unclear {
        exe: String,
        reason: String,
    },
}

impl Entry {
    pub fn exe(&self) -> &str {
        match self {
            Entry::Record(r) => &r.exe,
            Entry::Unclear { exe, .. } => exe,
        }
    }
}

/// Everything Warden knows about per-game priorities. Stored in backup.json.
/// Deserialized leniently (see `Deserialize` below): one damaged entry never
/// makes the rest of backup.json unreadable.
#[derive(Serialize, Clone, Debug, Default, PartialEq, Eq)]
pub struct Book {
    /// Set when any part was damaged and replaced by an Unclear entry: the
    /// backup loader then keeps a copy of the original file before anything
    /// can overwrite it (review V3). Never stored.
    #[serde(skip)]
    pub damaged: bool,
    pub version: u32,
    /// The v0.3 data has been converted (or there was none).
    pub migrated_v03: bool,
    pub entries: Vec<Entry>,
}

pub const BOOK_VERSION: u32 = 1;

/// A record Warden can't read becomes "Ownership unclear" (Forget only),
/// keeping whatever exe name can still be found in it (M3).
fn damaged_entry(v: &serde_json::Value, why: &str) -> Entry {
    let exe = ["/Record/exe", "/Unclear/exe", "/exe"]
        .iter()
        .find_map(|p| v.pointer(p).and_then(|s| s.as_str()))
        .map(str::to_string)
        .unwrap_or_else(|| "(unreadable record)".to_string());
    Entry::Unclear { exe, reason: format!("Warden's record for this executable is damaged ({why}).") }
}

impl<'de> Deserialize<'de> for Book {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v = serde_json::Value::deserialize(d)?;
        let Some(obj) = v.as_object() else {
            // migrated_v03 stays false: any v0.3 data still waiting is
            // converted later (duplicates are skipped) (review V3).
            return Ok(Book {
                damaged: true,
                version: BOOK_VERSION,
                migrated_v03: false,
                entries: vec![damaged_entry(&v, "the priority section isn't readable")],
            });
        };
        let version = obj.get("version").and_then(|x| x.as_u64()).unwrap_or(0).min(u32::MAX as u64) as u32;
        let migrated_v03 = obj.get("migrated_v03").and_then(|x| x.as_bool()).unwrap_or(false);
        let mut damaged = false;
        let entries = match obj.get("entries") {
            None | Some(serde_json::Value::Null) => Vec::new(),
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .map(|item| match serde_json::from_value::<Entry>(item.clone()) {
                    Ok(e) => e,
                    Err(e) => {
                        damaged = true;
                        damaged_entry(item, &e.to_string())
                    }
                })
                .collect(),
            Some(other) => {
                damaged = true;
                vec![damaged_entry(other, "the list of entries isn't readable")]
            }
        };
        Ok(Book { damaged, version, migrated_v03, entries })
    }
}

impl Book {
    pub fn find(&self, exe: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.exe().eq_ignore_ascii_case(exe.trim()))
    }
}

// ---------------------------------------------------------------------------
// Live classification
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// Live value is Warden's own write: may be changed or removed.
    Managed { value: u32 },
    /// Live value differs from what Warden wrote: never touched; Forget only.
    ChangedOutside { current: String },
    /// Live value is gone: never touched; Forget (plus cleanup of keys Warden
    /// created, only if completely empty).
    RemovedOutside,
    /// Ownership can't be established (damaged record, read error, v0.3 entry
    /// without matching History): never touched; Forget only.
    Unclear { reason: String },
}

pub fn describe(v: &Val) -> String {
    match v {
        Val::Dword(d) => d.to_string(),
        Val::Other(t) => format!("non-DWORD value ({t})"),
    }
}

/// Classify a record against the live `CpuPriorityClass` read.
pub fn classify(r: &Record, live: &Result<Option<Val>, String>) -> State {
    match live {
        Err(e) => State::Unclear { reason: format!("Couldn't read the current value: {e}") },
        Ok(None) => State::RemovedOutside,
        Ok(Some(Val::Dword(v))) if *v == r.wrote || r.pending == Some(*v) => State::Managed { value: *v },
        Ok(Some(v)) => State::ChangedOutside { current: describe(v) },
    }
}

/// Prior values a record may name: Idle 1, Normal 2, High 3, Below normal 5,
/// Above normal 6. Any other (e.g. Realtime 4) makes the record unclear. None
/// is ever written back: Remove restores Normal instead (see `super::remove`).
pub fn restorable_prior(v: u32) -> bool {
    matches!(v, 1 | 2 | 3 | 5 | 6)
}

/// Why a stored record can't be trusted, if it can't (L3).
pub fn record_problem(r: &Record) -> Option<&'static str> {
    if !valid_exe_name(&r.exe) {
        return Some("The stored executable name isn't valid.");
    }
    if !matches!(r.wrote, HIGH | ABOVE_NORMAL) || r.pending.is_some_and(|p| !matches!(p, HIGH | ABOVE_NORMAL)) {
        return Some("The stored record names a value Warden never writes.");
    }
    if let Prior::Value(v) = r.prior {
        if !restorable_prior(v) {
            return Some("The stored previous value is one Warden won't restore (e.g. Realtime).");
        }
    }
    None
}

pub fn classify_entry(e: &Entry, reg: &impl Registry) -> State {
    match e {
        Entry::Unclear { reason, .. } => State::Unclear { reason: reason.clone() },
        Entry::Record(r) => {
            if let Some(why) = record_problem(r) {
                return State::Unclear { reason: why.into() };
            }
            classify(r, &reg.read_value(&perf_key(&r.exe), CPU_PRIORITY))
        }
    }
}

// ---------------------------------------------------------------------------
// v0.3 → v0.4 migration
// ---------------------------------------------------------------------------

/// Status of a v0.3 History entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistStatus {
    Applied,
    Restored,
    RestoreFailed,
    Inactive,
}

/// One GamePriority History entry (read-only evidence).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Evidence {
    pub id: u64,
    pub target: String,
    pub status: HistStatus,
    pub original: String,
    pub new_value: String,
}

/// The History file as evidence: GamePriority entries plus its id counter.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HistoryEvidence {
    pub entries: Vec<Evidence>,
    pub next_id: u64,
}

/// v0.3 bookkeeping from backup.json.
#[derive(Clone, Debug, Default)]
pub struct Legacy {
    pub game_priorities: Vec<String>,
    pub extras: HashMap<String, String>,
}

fn extra<'a>(l: &'a Legacy, kind: &str, exe: &str) -> Option<&'a str> {
    l.extras.get(&format!("ifeo_{kind}:{}", exe.to_ascii_lowercase())).map(|s| s.as_str())
}

/// "CpuPriorityClass = 3 (High)" / "CpuPriorityClass = 6 (Above normal)" only.
pub fn parse_new_value(s: &str) -> Option<u32> {
    match s {
        "CpuPriorityClass = 3 (High)" => Some(HIGH),
        "CpuPriorityClass = 6 (Above normal)" => Some(ABOVE_NORMAL),
        _ => None,
    }
}

/// "CpuPriorityClass = (not set)" → Some(None); "CpuPriorityClass = N" → Some(Some(N)).
pub fn parse_original(s: &str) -> Option<Option<u32>> {
    let rest = s.strip_prefix("CpuPriorityClass = ")?;
    if rest == "(not set)" {
        return Some(None);
    }
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<u32>().ok().map(Some)
}

/// Convert v0.3 entries. Never writes the registry. Ownership is confirmed
/// only from Warden's own History (plan 2.G): the newest entry (highest id)
/// for the exe must be Applied with an exact 3/6 value and agree with the
/// backup; everything else becomes `Unclear`.
/// A registry read error aborts the whole migration (Err): a temporary error
/// must not decide ownership permanently; nothing is saved and migration is
/// retried on the next start (review L5).
pub fn migrate(
    legacy: &Legacy,
    history: &Result<HistoryEvidence, String>,
    reg: &impl Registry,
) -> Result<Vec<Entry>, String> {
    let mut out: Vec<Entry> = Vec::new();
    for raw in &legacy.game_priorities {
        let exe = raw.trim().to_string();
        if out.iter().any(|e| e.exe().eq_ignore_ascii_case(&exe)) {
            continue; // duplicate legacy line: one entry per exe
        }
        out.push(migrate_one(&exe, legacy, history, reg)?);
    }
    Ok(out)
}

fn unclear(exe: &str, reason: impl Into<String>) -> Entry {
    Entry::Unclear { exe: exe.to_string(), reason: reason.into() }
}

fn migrate_one(
    exe: &str,
    legacy: &Legacy,
    history: &Result<HistoryEvidence, String>,
    reg: &impl Registry,
) -> Result<Entry, String> {
    if !valid_exe_name(exe) {
        return Ok(unclear(exe, "The executable name stored by an older version of Warden isn't valid."));
    }
    // Classified from the evidence first; the registry is read last.
    let entry = classify_legacy(exe, legacy, history);
    if let Entry::Record(_) = entry {
        reg.read_value(&perf_key(exe), CPU_PRIORITY)
            .map_err(|e| format!("couldn't read {exe}'s current value ({e})"))?;
    }
    Ok(entry)
}

fn classify_legacy(exe: &str, legacy: &Legacy, history: &Result<HistoryEvidence, String>) -> Entry {
    // --- Backup evidence (v0.3 extras) ---
    let orig = match extra(legacy, "orig", exe) {
        None => None,
        Some(s) => match s.parse::<u32>() {
            Ok(v) => Some(v),
            Err(_) => {
                return unclear(exe, "The record of the original value from an older version of Warden is unreadable.")
            }
        },
    };
    let flag = |kind: &str| -> Result<bool, ()> {
        match extra(legacy, kind, exe) {
            None => Ok(false),
            Some("1") => Ok(true),
            Some(_) => Err(()),
        }
    };
    let (Ok(created), Ok(perf_created)) = (flag("created"), flag("perf_created")) else {
        return unclear(exe, "The record of which registry keys an older version of Warden created is unreadable.");
    };
    if created && !perf_created {
        return unclear(
            exe,
            "The records from an older version of Warden are inconsistent (exe key created but not PerfOptions).",
        );
    }
    if orig.is_some() && perf_created {
        return unclear(
            exe,
            "The records from an older version of Warden are inconsistent (an original value in a key it created).",
        );
    }
    if orig.is_some_and(|v| !restorable_prior(v)) {
        return unclear(
            exe,
            "The previous value an older version of Warden recorded is one Warden won't restore (e.g. Realtime).",
        );
    }

    // --- History evidence ---
    let hist = match history {
        Ok(h) => h,
        Err(e) => return unclear(exe, format!("Warden's History couldn't be read ({e}).")),
    };
    let mine: Vec<&Evidence> = hist.entries.iter().filter(|e| e.target.trim().eq_ignore_ascii_case(exe)).collect();
    let Some(latest) = mine.iter().max_by_key(|e| e.id) else {
        return unclear(exe, "Warden's History has no record of this change, so the value Warden wrote is unknown.");
    };
    let mut ids: Vec<u64> = mine.iter().map(|e| e.id).collect();
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) || latest.id == 0 || latest.id >= hist.next_id.max(1) {
        return unclear(exe, "Warden's History for this change is inconsistent.");
    }
    if latest.status != HistStatus::Applied {
        return unclear(
            exe,
            "Warden's latest History entry for this change isn't an active change, so the value in the registry \
             can't be confirmed as Warden's.",
        );
    }
    let Some(wrote) = parse_new_value(&latest.new_value) else {
        return unclear(exe, "Warden's History doesn't state the exact value Warden wrote.");
    };
    let Some(hist_orig) = parse_original(&latest.original) else {
        return unclear(exe, "Warden's History doesn't state the original value.");
    };
    if hist_orig != orig {
        return unclear(exe, "Warden's History and backup disagree about the original value.");
    }

    let prior = match orig {
        Some(v) => Prior::Value(v),
        None => Prior::Absent { exe_key_existed: !created, perf_key_existed: !perf_created },
    };
    // Changed/removed-outside states are derived live from this record.
    Entry::Record(Record { exe: exe.to_string(), wrote, pending: None, prior, origin: Origin::MigratedFromV03 })
}

#[cfg(test)]
mod tests {
    use super::super::reg::mem::MemRegistry;
    use super::*;

    const EXE: &str = "game.exe";

    fn ev(id: u64, status: HistStatus, original: &str, new_value: &str) -> Evidence {
        Evidence { id, target: EXE.into(), status, original: original.into(), new_value: new_value.into() }
    }
    const NOT_SET: &str = "CpuPriorityClass = (not set)";
    const V3: &str = "CpuPriorityClass = 3 (High)";
    const V6: &str = "CpuPriorityClass = 6 (Above normal)";

    fn hist(entries: Vec<Evidence>) -> Result<HistoryEvidence, String> {
        let next_id = entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        Ok(HistoryEvidence { entries, next_id })
    }

    /// v0.3 legacy where Warden created both keys.
    fn legacy_created() -> Legacy {
        let mut l = Legacy { game_priorities: vec![EXE.into()], ..Default::default() };
        l.extras.insert(format!("ifeo_created:{EXE}"), "1".into());
        l.extras.insert(format!("ifeo_perf_created:{EXE}"), "1".into());
        l
    }

    fn reg_with(v: Option<u32>) -> MemRegistry {
        let mut r = MemRegistry::default().with_key(IFEO);
        if let Some(v) = v {
            r.put(&perf_key(EXE), CPU_PRIORITY, Val::Dword(v));
        }
        r
    }

    fn one(l: &Legacy, h: &Result<HistoryEvidence, String>, r: &MemRegistry) -> (Entry, State) {
        let e = migrate(l, h, r).unwrap().pop().unwrap();
        let s = classify_entry(&e, r);
        (e, s)
    }

    fn assert_unclear(s: &State) {
        assert!(matches!(s, State::Unclear { .. }), "expected Unclear, got {s:?}");
    }

    // --- Required sequences (plan 2.G "Required tests") ---

    #[test]
    fn apply3_then_migrate_is_managed_3() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        let (e, s) = one(&legacy_created(), &h, &reg_with(Some(3)));
        assert_eq!(s, State::Managed { value: 3 });
        let Entry::Record(r) = e else { panic!() };
        assert_eq!(r.prior, Prior::Absent { exe_key_existed: false, perf_key_existed: false });
        assert_eq!(r.origin, Origin::MigratedFromV03);
    }

    #[test]
    fn apply3_change6_then_migrate_is_managed_6() {
        let h = hist(vec![ev(1, HistStatus::Inactive, NOT_SET, V3), ev(2, HistStatus::Applied, NOT_SET, V6)]);
        assert_eq!(one(&legacy_created(), &h, &reg_with(Some(6))).1, State::Managed { value: 6 });
        // The superseded 3 is never treated as Warden's current value.
        assert!(matches!(one(&legacy_created(), &h, &reg_with(Some(3))).1, State::ChangedOutside { .. }));
    }

    #[test]
    fn apply3_restore_then_migrate_is_unclear_even_if_registry_holds_3() {
        let h = hist(vec![ev(1, HistStatus::Restored, NOT_SET, V3)]);
        for live in [Some(3), Some(6), None] {
            assert_unclear(&one(&legacy_created(), &h, &reg_with(live)).1);
        }
    }

    #[test]
    fn apply3_restore_reapply6_is_managed_6() {
        let h = hist(vec![ev(1, HistStatus::Restored, NOT_SET, V3), ev(2, HistStatus::Applied, NOT_SET, V6)]);
        assert_eq!(one(&legacy_created(), &h, &reg_with(Some(6))).1, State::Managed { value: 6 });
    }

    #[test]
    fn apply3_change6_restore_is_unclear() {
        let h = hist(vec![ev(1, HistStatus::Restored, NOT_SET, V3), ev(2, HistStatus::Restored, NOT_SET, V6)]);
        for live in [Some(3), Some(6)] {
            assert_unclear(&one(&legacy_created(), &h, &reg_with(live)).1);
        }
    }

    #[test]
    fn restore_failed_is_unclear() {
        let h = hist(vec![ev(1, HistStatus::RestoreFailed, NOT_SET, V6)]);
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(6))).1);
    }

    #[test]
    fn entries_out_of_order_highest_id_wins() {
        let h = hist(vec![ev(5, HistStatus::Applied, NOT_SET, V6), ev(2, HistStatus::Inactive, NOT_SET, V3)]);
        assert_eq!(one(&legacy_created(), &h, &reg_with(Some(6))).1, State::Managed { value: 6 });
        // Reverse case: an older Applied must never win over a newer Restored.
        let h = hist(vec![ev(9, HistStatus::Restored, NOT_SET, V3), ev(4, HistStatus::Applied, NOT_SET, V3)]);
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn lower_id_applied_after_restored_is_ignored() {
        // Restored entry id 7, a hand-made Applied entry with a lower id.
        let h = hist(vec![ev(7, HistStatus::Restored, NOT_SET, V3), ev(3, HistStatus::Applied, NOT_SET, V3)]);
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn duplicate_ids_are_unclear() {
        let h = hist(vec![ev(2, HistStatus::Applied, NOT_SET, V3), ev(2, HistStatus::Applied, NOT_SET, V3)]);
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn id_beyond_counter_is_unclear() {
        let h = Ok(HistoryEvidence { entries: vec![ev(10, HistStatus::Applied, NOT_SET, V3)], next_id: 5 });
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn other_exe_never_affects_this_one() {
        let mut h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]).unwrap();
        h.entries.push(Evidence { target: "other.exe".into(), ..ev(2, HistStatus::Restored, NOT_SET, V6) });
        h.next_id = 3;
        assert_eq!(one(&legacy_created(), &Ok(h), &reg_with(Some(3))).1, State::Managed { value: 3 });
        // Case-insensitive match on the exe only.
        let h = Ok(HistoryEvidence {
            entries: vec![Evidence { target: "GAME.EXE".into(), ..ev(1, HistStatus::Applied, NOT_SET, V3) }],
            next_id: 2,
        });
        assert_eq!(one(&legacy_created(), &h, &reg_with(Some(3))).1, State::Managed { value: 3 });
    }

    // --- Live value never confers ownership on its own ---

    #[test]
    fn live_3_or_6_without_history_is_unclear() {
        for v in [3, 6] {
            assert_unclear(&one(&legacy_created(), &hist(vec![]), &reg_with(Some(v))).1);
            assert_unclear(&one(&legacy_created(), &Err("unreadable".into()), &reg_with(Some(v))).1);
        }
    }

    #[test]
    fn confirmed_history_with_drifted_or_missing_value() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        assert!(matches!(one(&legacy_created(), &h, &reg_with(Some(6))).1, State::ChangedOutside { .. }));
        assert!(matches!(one(&legacy_created(), &h, &reg_with(Some(1))).1, State::ChangedOutside { .. }));
        assert_eq!(one(&legacy_created(), &h, &reg_with(None)).1, State::RemovedOutside);
    }

    #[test]
    fn unparsable_history_values_are_unclear() {
        for (orig, newv) in [
            (NOT_SET, "CpuPriorityClass = 3"),
            (NOT_SET, "CpuPriorityClass = 4 (Realtime)"),
            (NOT_SET, ""),
            ("CpuPriorityClass = ", V3),
            ("CpuPriorityClass = -1", V3),
            ("garbage", V3),
        ] {
            let h = hist(vec![ev(1, HistStatus::Applied, orig, newv)]);
            assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
        }
    }

    #[test]
    fn history_and_backup_must_agree_on_original() {
        // v0.3 took over an existing value 2 (the old F1 problem).
        let mut l = Legacy { game_priorities: vec![EXE.into()], ..Default::default() };
        l.extras.insert(format!("ifeo_orig:{EXE}"), "2".into());
        let ok = hist(vec![ev(1, HistStatus::Applied, "CpuPriorityClass = 2", V3)]);
        let (e, s) = one(&l, &ok, &reg_with(Some(3)));
        assert_eq!(s, State::Managed { value: 3 });
        let Entry::Record(r) = e else { panic!() };
        assert_eq!(r.prior, Prior::Value(2), "kept in the record");
        // Disagreements.
        let bad = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        assert_unclear(&one(&l, &bad, &reg_with(Some(3))).1);
        let bad = hist(vec![ev(1, HistStatus::Applied, "CpuPriorityClass = 5", V3)]);
        assert_unclear(&one(&l, &bad, &reg_with(Some(3))).1);
        // History says an original existed but the backup has none.
        let h = hist(vec![ev(1, HistStatus::Applied, "CpuPriorityClass = 2", V3)]);
        assert_unclear(&one(&legacy_created(), &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn damaged_backup_extras_are_unclear() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        let mut l = legacy_created();
        l.extras.insert(format!("ifeo_orig:{EXE}"), "two".into());
        assert_unclear(&one(&l, &h, &reg_with(Some(3))).1);
        let mut l = legacy_created();
        l.extras.insert(format!("ifeo_created:{EXE}"), "yes".into());
        assert_unclear(&one(&l, &h, &reg_with(Some(3))).1);
        let mut l = legacy_created();
        l.extras.remove(&format!("ifeo_perf_created:{EXE}"));
        assert_unclear(&one(&l, &h, &reg_with(Some(3))).1); // created without perf_created
    }

    #[test]
    fn keys_that_existed_are_recorded() {
        // Neither created flag: both keys existed before Warden.
        let l = Legacy { game_priorities: vec![EXE.into()], ..Default::default() };
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V6)]);
        let (e, s) = one(&l, &h, &reg_with(Some(6)));
        assert_eq!(s, State::Managed { value: 6 });
        let Entry::Record(r) = e else { panic!() };
        assert_eq!(r.prior, Prior::Absent { exe_key_existed: true, perf_key_existed: true });
    }

    #[test]
    fn registry_read_error_aborts_migration() {
        // L5: a read error must not decide ownership permanently.
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        let mut r = reg_with(Some(3));
        r.fail_on("read_value", &format!(r"{}\{CPU_PRIORITY}", perf_key(EXE)));
        assert!(migrate(&legacy_created(), &h, &r).is_err());
    }

    #[test]
    fn non_ascii_names_and_unrestorable_priors_are_unclear() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        let l = Legacy { game_priorities: vec!["spiel-ä.exe".into()], ..Default::default() };
        assert_unclear(&classify_entry(&migrate(&l, &h, &reg_with(None)).unwrap()[0], &reg_with(None)));
        // v0.3 took over a Realtime (4) value: never restored.
        let mut l = Legacy { game_priorities: vec![EXE.into()], ..Default::default() };
        l.extras.insert(format!("ifeo_orig:{EXE}"), "4".into());
        let h = hist(vec![ev(1, HistStatus::Applied, "CpuPriorityClass = 4", V3)]);
        assert_unclear(&one(&l, &h, &reg_with(Some(3))).1);
    }

    #[test]
    fn hand_edited_records_are_unclear() {
        let base = Record {
            exe: EXE.into(),
            wrote: 3,
            pending: None,
            prior: Prior::Absent { exe_key_existed: false, perf_key_existed: false },
            origin: Origin::V04,
        };
        for bad in [
            Record { wrote: 4, ..base.clone() },
            Record { pending: Some(4), ..base.clone() },
            Record { prior: Prior::Value(4), ..base.clone() },
            Record { prior: Prior::Value(0x80), ..base.clone() },
        ] {
            let reg = reg_with(Some(bad.wrote));
            assert_unclear(&classify_entry(&Entry::Record(bad), &reg));
        }
    }

    #[test]
    fn damaged_entries_become_unclear_and_keep_the_rest() {
        let json = r#"{"version":1,"migrated_v03":true,"entries":[
            {"Record":{"exe":"good.exe","wrote":3,"prior":{"Absent":{"exe_key_existed":false,"perf_key_existed":false}},"origin":"V04"}},
            {"Record":{"exe":"bad.exe","wrote":"3"}},
            42
        ]}"#;
        let b: Book = serde_json::from_str(json).unwrap();
        assert_eq!(b.entries.len(), 3);
        assert!(matches!(&b.entries[0], Entry::Record(r) if r.exe == "good.exe"));
        assert!(matches!(&b.entries[1], Entry::Unclear { exe, .. } if exe == "bad.exe"));
        assert!(matches!(&b.entries[2], Entry::Unclear { .. }));
        // The whole backup.json still loads with a damaged priority section.
        let whole = r#"{"version":1,"tweaks":{},"extras":{"k":"v"},"priority":"garbage"}"#;
        let bk: crate::backup::Backup = serde_json::from_str(whole).unwrap();
        assert_eq!(bk.extras["k"], "v");
        assert!(matches!(&bk.priority.entries[0], Entry::Unclear { .. }));
    }

    #[test]
    fn invalid_or_duplicate_legacy_names() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        let l = Legacy { game_priorities: vec![r"..\evil.exe".into()], ..Default::default() };
        assert_unclear(&classify_entry(&migrate(&l, &h, &reg_with(None)).unwrap()[0], &reg_with(None)));
        let mut l = legacy_created();
        l.game_priorities.push("GAME.exe".into());
        assert_eq!(migrate(&l, &h, &reg_with(Some(3))).unwrap().len(), 1);
    }

    #[test]
    fn migration_never_writes_the_registry() {
        let h = hist(vec![ev(1, HistStatus::Applied, NOT_SET, V3)]);
        for live in [None, Some(3), Some(6), Some(1)] {
            let r = reg_with(live);
            let _ = migrate(&legacy_created(), &h, &r);
            assert!(r.log.is_empty(), "{:?}", r.log);
        }
    }

    #[test]
    fn pending_value_counts_as_managed() {
        let r = Record {
            exe: EXE.into(),
            wrote: 3,
            pending: Some(6),
            prior: Prior::Absent { exe_key_existed: false, perf_key_existed: false },
            origin: Origin::V04,
        };
        assert_eq!(classify(&r, &Ok(Some(Val::Dword(6)))), State::Managed { value: 6 });
        assert_eq!(classify(&r, &Ok(Some(Val::Dword(3)))), State::Managed { value: 3 });
        assert!(matches!(classify(&r, &Ok(Some(Val::Dword(1)))), State::ChangedOutside { .. }));
        assert!(matches!(classify(&r, &Ok(Some(Val::Other("REG_SZ".into())))), State::ChangedOutside { .. }));
    }
}
