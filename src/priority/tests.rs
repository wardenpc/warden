//! Operation tests on the in-memory registry: every ownership state, F1–F8,
//! rollback on injected failures and the migration bookkeeping. Nothing here
//! touches the real registry or Warden's data files.

use super::ownership::{HistStatus, HistoryEvidence};
use super::reg::mem::MemRegistry;
use super::*;

const EXE: &str = "game.exe";
const V3: &str = "CpuPriorityClass = 3 (High)";
const NOT_SET: &str = "CpuPriorityClass = (not set)";

#[derive(Default)]
struct MemStore {
    book: Book,
    /// Fail the n-th save (1-based).
    fail_save: Option<usize>,
    saves: usize,
}

impl Store for MemStore {
    fn load(&mut self) -> Result<Book, String> {
        Ok(self.book.clone())
    }
    fn save(&mut self, book: &Book) -> Result<(), String> {
        self.saves += 1;
        if self.fail_save == Some(self.saves) {
            return Err("injected save failure".into());
        }
        self.book = book.clone();
        Ok(())
    }
}

fn pk() -> String {
    perf_key(EXE)
}
fn ek() -> String {
    exe_key(EXE)
}
fn fresh() -> (MemRegistry, MemStore) {
    (MemRegistry::default().with_key(IFEO), MemStore::default())
}
fn state(reg: &MemRegistry, store: &mut MemStore) -> Vec<State> {
    list(reg, store).unwrap().into_iter().map(|l| l.state).collect()
}
fn live(reg: &MemRegistry) -> Option<Val> {
    reg.get(&pk(), CPU_PRIORITY)
}

// ---------------------------------------------------------------- add -----

#[test]
fn add_creates_keys_writes_and_records() {
    let (mut reg, mut st) = fresh();
    let a = set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    assert_eq!(a.original, NOT_SET);
    assert_eq!(a.new_value, V3);
    assert_eq!(live(&reg), Some(Val::Dword(3)));
    assert_eq!(state(&reg, &mut st), vec![State::Managed { value: 3 }]);
    let Entry::Record(r) = &st.book.entries[0] else { panic!() };
    assert_eq!(r.prior, Prior::Absent { exe_key_existed: false, perf_key_existed: false });
    assert_eq!(r.origin, Origin::V04);
}

#[test]
fn record_is_saved_before_any_registry_write() {
    let (mut reg, mut st) = fresh();
    st.fail_save = Some(1);
    assert!(set(&mut reg, &mut st, EXE, GamePriority::High).is_err());
    assert!(reg.log.is_empty(), "{:?}", reg.log);
    assert!(st.book.entries.is_empty());
}

#[test]
fn f1_existing_value_without_record_is_refused() {
    for v in [Val::Dword(3), Val::Dword(6), Val::Dword(2), Val::Other("REG_SZ".into())] {
        let (mut reg, mut st) = fresh();
        reg.put(&pk(), CPU_PRIORITY, v.clone());
        let e = set(&mut reg, &mut st, EXE, GamePriority::High).unwrap_err();
        assert!(e.contains("something other than Warden"), "{e}");
        assert_eq!(live(&reg), Some(v), "untouched");
        assert!(reg.log.is_empty() && st.book.entries.is_empty(), "not listed or managed");
    }
}

#[test]
fn f2_debugger_usefilter_or_other_perf_values_are_refused() {
    for (key, name) in [(ek(), "Debugger"), (ek(), "UseFilter"), (pk(), "IoPriority")] {
        let (mut reg, mut st) = fresh();
        reg.put(&key, name, Val::Dword(1));
        assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err(), "{name}");
        assert!(reg.log.is_empty() && st.book.entries.is_empty(), "{name}");
    }
}

#[test]
fn existing_empty_keys_are_used_and_kept() {
    let (mut reg, mut st) = fresh();
    reg.add_key(&pk());
    reg.put(&ek(), "MitigationOptions", Val::Dword(1)); // unrelated, foreign
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    remove(&mut reg, &mut st, EXE).unwrap();
    assert!(reg.has_key(&pk()) && reg.has_key(&ek()), "keys that existed are never deleted");
    assert_eq!(reg.get(&ek(), "MitigationOptions"), Some(Val::Dword(1)));
    assert_eq!(live(&reg), None);
}

#[test]
fn f3_read_errors_change_nothing() {
    for (op, target) in [
        ("key_exists", ek()),
        ("key_exists", pk()),
        ("read_value", format!(r"{}\Debugger", ek())),
        ("value_names", pk()),
    ] {
        let (mut reg, mut st) = fresh();
        reg.add_key(&pk()); // so every read is reached
        reg.fail_on(op, &target);
        assert!(set(&mut reg, &mut st, EXE, GamePriority::High).is_err(), "{op} {target}");
        assert!(reg.log.is_empty() && st.book.entries.is_empty(), "{op} {target}");
    }
}

#[test]
fn f5_rollback_on_every_write_failure() {
    for (op, target) in [("create_key", ek()), ("create_key", pk()), ("set_dword", format!(r"{}\{CPU_PRIORITY}", pk()))]
    {
        let (mut reg, mut st) = fresh();
        reg.fail_on(op, &target);
        let e = set(&mut reg, &mut st, EXE, GamePriority::High).unwrap_err();
        assert!(e.contains("was undone"), "{op}: {e}");
        assert!(!reg.has_key(&ek()) && !reg.has_key(&pk()), "{op}: created keys removed");
        assert!(st.book.entries.is_empty(), "{op}: record removed");
    }
}

#[test]
fn f5_rollback_never_deletes_a_key_it_did_not_create() {
    // Exe key existed with foreign content; PerfOptions is created, write fails.
    let (mut reg, mut st) = fresh();
    reg.put(&ek(), "MitigationOptions", Val::Dword(1));
    reg.fail_on("set_dword", &format!(r"{}\{CPU_PRIORITY}", pk()));
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap_err();
    assert!(reg.has_key(&ek()) && !reg.has_key(&pk()));
}

#[test]
fn f6_read_back_mismatch_keeps_foreign_value_and_record() {
    let (mut reg, mut st) = fresh();
    reg.race_value = Some(1); // another program wrote Idle at the same moment
    let e = set(&mut reg, &mut st, EXE, GamePriority::High).unwrap_err();
    assert!(e.contains("couldn't be fully undone"), "{e}");
    assert_eq!(live(&reg), Some(Val::Dword(1)), "foreign value untouched");
    assert!(matches!(state(&reg, &mut st)[0], State::ChangedOutside { .. }));
}

#[test]
fn f6_read_back_failure_rolls_back() {
    let (mut reg, mut st) = fresh();
    // The post-write read fails once; the rollback read succeeds.
    reg.fail_on("read_value", &format!(r"{}\{CPU_PRIORITY}", pk()));
    // Pre-checks don't read CpuPriorityClass (value_names is used), so the
    // first read of it is the read-back. Clear the failure for the rollback
    // by making it one-shot through a wrapper registry.
    struct Once(MemRegistry, std::cell::Cell<bool>);
    impl Registry for Once {
        fn key_exists(&self, p: &str) -> Result<bool, String> {
            self.0.key_exists(p)
        }
        fn read_value(&self, p: &str, n: &str) -> Result<Option<Val>, String> {
            let r = self.0.read_value(p, n);
            if r.is_err() && !self.1.replace(true) {
                return r;
            }
            Ok(self.0.get(p, n))
        }
        fn value_names(&self, p: &str) -> Result<Vec<String>, String> {
            self.0.value_names(p)
        }
        fn create_key(&mut self, p: &str) -> Result<(), String> {
            self.0.create_key(p)
        }
        fn set_dword(&mut self, p: &str, n: &str, v: u32) -> Result<(), String> {
            self.0.set_dword(p, n, v)
        }
        fn delete_value(&mut self, p: &str, n: &str) -> Result<(), String> {
            self.0.delete_value(p, n)
        }
        fn delete_key_if_empty(&mut self, p: &str, c: &str) -> Result<bool, String> {
            self.0.delete_key_if_empty(p, c)
        }
    }
    let mut once = Once(reg, std::cell::Cell::new(false));
    let e = set(&mut once, &mut st, EXE, GamePriority::High).unwrap_err();
    assert!(e.contains("was undone"), "{e}");
    assert!(!once.0.has_key(&ek()) && st.book.entries.is_empty());
}

#[test]
fn f7_protected_names_refused_on_add_but_not_on_remove_or_forget() {
    let (mut reg, mut st) = fresh();
    for exe in ["lsass.exe", "LSASS.EXE", " explorer.exe ", "EasyAntiCheat.exe", "warden.exe"] {
        assert!(set(&mut reg, &mut st, exe, GamePriority::High).is_err(), "{exe}");
    }
    assert!(reg.log.is_empty());
    // A record for a protected name (e.g. migrated) can still be undone/forgotten.
    let exe = "explorer.exe";
    let mut book = Book::default();
    book.entries.push(Entry::Record(Record {
        exe: exe.into(),
        wrote: 6,
        pending: None,
        prior: Prior::Absent { exe_key_existed: false, perf_key_existed: false },
        origin: Origin::MigratedFromV03,
    }));
    st.book = book;
    reg.put(&perf_key(exe), CPU_PRIORITY, Val::Dword(6));
    remove(&mut reg, &mut st, exe).unwrap();
    assert!(!reg.has_key(&exe_key(exe)) && st.book.entries.is_empty());
}

#[test]
fn invalid_names_are_refused() {
    let (mut reg, mut st) = fresh();
    for exe in [r"..\x.exe", "a/b.exe", "c:x.exe", "*.exe", "game", ".exe", "", "x\u{0}.exe"] {
        assert!(set(&mut reg, &mut st, exe, GamePriority::High).is_err(), "{exe:?}");
    }
    assert!(reg.log.is_empty());
}

// ------------------------------------------------------------- change -----

#[test]
fn change_between_classes_and_repeat_is_a_no_op() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    let a = set(&mut reg, &mut st, "GAME.EXE", GamePriority::AboveNormal).unwrap();
    assert_eq!(a.original, NOT_SET, "original stays the pre-Warden state");
    assert_eq!(live(&reg), Some(Val::Dword(6)));
    assert_eq!(state(&reg, &mut st), vec![State::Managed { value: 6 }]);
    assert_eq!(st.book.entries.len(), 1);
    let writes = reg.log.len();
    set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).unwrap();
    assert_eq!(reg.log.len(), writes, "same value: no registry write");
}

#[test]
fn f4_change_refused_unless_managed() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(2)); // changed elsewhere
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(2)));
    reg.delete_value(&pk(), CPU_PRIORITY).unwrap(); // removed elsewhere
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert_eq!(live(&reg), None, "never re-created");
}

#[test]
fn change_crash_after_write_is_still_managed_via_pending() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    // Save #2 (pending) works, save #3 (final) fails: registry has 6, record
    // says wrote 3 + pending 6.
    st.saves = 0;
    st.fail_save = Some(2);
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(6)));
    assert_eq!(state(&reg, &mut st), vec![State::Managed { value: 6 }]);
    // Next change folds the pending value in and works normally.
    st.fail_save = None;
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    let Entry::Record(r) = &st.book.entries[0] else { panic!() };
    assert_eq!((r.wrote, r.pending), (3, None));
}

#[test]
fn change_write_failure_keeps_old_value_and_clears_pending() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.fail_on("set_dword", &format!(r"{}\{CPU_PRIORITY}", pk()));
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(3)));
    let Entry::Record(r) = &st.book.entries[0] else { panic!() };
    assert_eq!((r.wrote, r.pending), (3, None));
}

// ------------------------------------------------------------- remove -----

#[test]
fn remove_restores_absent_and_deletes_only_empty_created_keys() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    remove(&mut reg, &mut st, EXE).unwrap();
    assert!(!reg.has_key(&ek()) && !reg.has_key(&pk()));
    assert!(reg.has_key(IFEO), "IFEO root never touched");
    assert!(st.book.entries.is_empty());
}

#[test]
fn f8_cleanup_leaves_keys_that_gained_content() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.put(&ek(), "Debugger", Val::Other("REG_SZ".into())); // added later by another program
    remove(&mut reg, &mut st, EXE).unwrap();
    assert_eq!(live(&reg), None);
    assert!(!reg.has_key(&pk()), "empty PerfOptions removed");
    assert!(reg.has_key(&ek()), "exe key with foreign content kept");
    assert!(reg.get(&ek(), "Debugger").is_some());
}

#[test]
fn remove_of_an_older_record_restores_normal_and_never_writes_its_value() {
    // A previous value only comes from a v0.3 record, which Warden 0.7.0
    // moved in from a per-user file: Idle (1), Normal (2), Below normal (5)
    // or any other is never written. Normal comes back by deleting the value.
    for (prior, origin) in
        [(1, Origin::MigratedFromV03), (5, Origin::MigratedFromV03), (2, Origin::V04), (3, Origin::V04)]
    {
        let (mut reg, mut st) = fresh();
        st.book.entries.push(Entry::Record(Record {
            exe: EXE.into(),
            wrote: 3,
            pending: None,
            prior: Prior::Value(prior),
            origin,
        }));
        reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
        remove(&mut reg, &mut st, EXE).unwrap();
        assert_eq!(live(&reg), None, "prior {prior}: Normal, by deleting the value");
        assert!(!reg.log.iter().any(|l| l.starts_with("set_dword")), "prior {prior}: {:?}", reg.log);
        assert!(reg.has_key(&pk()), "the keys existed before");
        assert!(st.book.entries.is_empty());
    }
    // Only while the value is still Warden's: a value changed since stays.
    let (mut reg, mut st) = fresh();
    st.book.entries.push(Entry::Record(Record {
        exe: EXE.into(),
        wrote: 3,
        pending: None,
        prior: Prior::Value(1),
        origin: Origin::MigratedFromV03,
    }));
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(6));
    let before = reg.log.len();
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(6)));
    assert_eq!(reg.log.len(), before, "registry untouched");
    assert_eq!(st.book.entries.len(), 1);
}

#[test]
fn f4_remove_refused_unless_managed_and_registry_untouched() {
    for drift in [Some(Val::Dword(6)), Some(Val::Dword(1)), Some(Val::Other("REG_SZ".into())), None] {
        let (mut reg, mut st) = fresh();
        set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
        match &drift {
            Some(v) => reg.put(&pk(), CPU_PRIORITY, v.clone()),
            None => reg.delete_value(&pk(), CPU_PRIORITY).unwrap(),
        }
        let before = reg.log.len();
        assert!(remove(&mut reg, &mut st, EXE).is_err(), "{drift:?}");
        assert_eq!(reg.log.len(), before, "{drift:?}: no registry change");
        assert_eq!(live(&reg), drift);
        assert_eq!(st.book.entries.len(), 1, "record kept for Forget");
    }
}

#[test]
fn remove_failures_keep_the_record() {
    // Value deletion fails.
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.fail_on("delete_value", &format!(r"{}\{CPU_PRIORITY}", pk()));
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert_eq!(st.book.entries.len(), 1);
    assert_eq!(state(&reg, &mut st), vec![State::Managed { value: 3 }]);
    // Key cleanup fails: value is gone, record kept → Removed outside → Forget.
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.fail_on("delete_key", &pk());
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert_eq!(state(&reg, &mut st), vec![State::RemovedOutside]);
    reg.fail.clear();
    forget(&mut reg, &mut st, EXE, true).unwrap();
    assert!(!reg.has_key(&ek()) && st.book.entries.is_empty());
}

#[test]
fn unclear_entries_are_never_changed_or_removed() {
    let (mut reg, mut st) = fresh();
    st.book.entries.push(Entry::Unclear { exe: EXE.into(), reason: "test".into() });
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert!(reg.log.is_empty());
    // Forget never touches the registry, even when asked to clean up.
    forget(&mut reg, &mut st, EXE, true).unwrap();
    assert!(reg.log.is_empty());
    assert_eq!(live(&reg), Some(Val::Dword(3)));
    assert!(st.book.entries.is_empty());
}

// ------------------------------------------------------------- forget -----

#[test]
fn forget_refused_while_managed() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    assert!(forget(&mut reg, &mut st, EXE, false).is_err());
    assert_eq!(st.book.entries.len(), 1);
}

#[test]
fn forget_changed_outside_leaves_registry_as_is() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(6));
    let before = reg.log.len();
    forget(&mut reg, &mut st, EXE, true).unwrap(); // cleanup ignored: not RemovedOutside
    assert_eq!(reg.log.len(), before);
    assert_eq!(live(&reg), Some(Val::Dword(6)));
    assert!(st.book.entries.is_empty());
    // Now it is someone else's value: adding is refused (F1).
    assert!(set(&mut reg, &mut st, EXE, GamePriority::High).is_err());
}

#[test]
fn forget_removed_outside_with_and_without_cleanup() {
    for cleanup in [false, true] {
        let (mut reg, mut st) = fresh();
        set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
        reg.delete_value(&pk(), CPU_PRIORITY).unwrap();
        forget(&mut reg, &mut st, EXE, cleanup).unwrap();
        assert_eq!(reg.has_key(&ek()), !cleanup);
        assert!(st.book.entries.is_empty());
    }
}

#[test]
fn forget_cleanup_keeps_keys_that_existed_before() {
    let (mut reg, mut st) = fresh();
    reg.add_key(&pk());
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.delete_value(&pk(), CPU_PRIORITY).unwrap();
    forget(&mut reg, &mut st, EXE, true).unwrap();
    assert!(reg.has_key(&pk()) && reg.has_key(&ek()));
}

#[test]
fn unknown_exe_errors() {
    let (mut reg, mut st) = fresh();
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert!(forget(&mut reg, &mut st, EXE, false).is_err());
}

// ---------------------------------------------------------- migration -----

fn legacy_backup() -> crate::backup::Backup {
    let mut b = crate::backup::Backup { game_priorities: vec![EXE.into(), "other.exe".into()], ..Default::default() };
    for exe in [EXE, "other.exe"] {
        b.extras.insert(format!("ifeo_created:{exe}"), "1".into());
        b.extras.insert(format!("ifeo_perf_created:{exe}"), "1".into());
    }
    b.extras.insert("power_plan.previous".into(), "keep-me".into());
    b
}

fn evidence() -> Result<HistoryEvidence, String> {
    Ok(HistoryEvidence {
        entries: vec![ownership::Evidence {
            id: 4,
            target: EXE.into(),
            status: HistStatus::Applied,
            original: NOT_SET.into(),
            new_value: V3.into(),
        }],
        next_id: 5,
    })
}

#[test]
fn migration_converts_clears_legacy_and_keeps_other_data() {
    let (mut reg, _) = fresh();
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
    let mut b = legacy_backup();
    assert!(needs_migration(&b));
    let r = apply_migration(&mut b, &evidence(), &reg).unwrap();
    assert_eq!(r, MigrationReport { converted: 1, unclear: 1 });
    assert!(b.game_priorities.is_empty());
    assert!(!b.extras.keys().any(|k| k.starts_with("ifeo_")));
    assert_eq!(b.extras["power_plan.previous"], "keep-me");
    assert!(b.priority.migrated_v03 && !needs_migration(&b));
    assert!(reg.log.is_empty(), "registry read-only");
    let mut st = MemStore { book: b.priority.clone(), ..Default::default() };
    let states = state(&reg, &mut st);
    assert_eq!(states[0], State::Managed { value: 3 });
    assert!(matches!(states[1], State::Unclear { .. }), "no History for other.exe");
}

#[test]
fn migration_never_duplicates_or_overrides_v04_entries() {
    let (reg, _) = fresh();
    let mut b = legacy_backup();
    b.priority.entries.push(Entry::Unclear { exe: "GAME.EXE".into(), reason: "already known".into() });
    apply_migration(&mut b, &evidence(), &reg).unwrap();
    let n = b.priority.entries.iter().filter(|e| e.exe().eq_ignore_ascii_case(EXE)).count();
    assert_eq!(n, 1);
    assert!(matches!(&b.priority.entries[0], Entry::Unclear { reason, .. } if reason == "already known"));
}

#[test]
fn no_legacy_data_means_no_migration() {
    let b = crate::backup::Backup::default();
    assert!(!needs_migration(&b));
}

#[test]
fn v03_backup_json_with_priorities_loads_and_round_trips() {
    // A real v0.3-shaped file: the new `priority` section defaults to empty
    // and the legacy fields survive until migration clears them.
    let json = r#"{"tweaks":{},"extras":{"ifeo_created:game.exe":"1","ifeo_perf_created:game.exe":"1"},
                  "game_priorities":["game.exe"]}"#;
    let b: crate::backup::Backup = serde_json::from_str(json).unwrap();
    assert_eq!(b.priority, Book::default());
    assert!(needs_migration(&b));
    let again: crate::backup::Backup = serde_json::from_str(&serde_json::to_string(&b).unwrap()).unwrap();
    assert_eq!(again.game_priorities, b.game_priorities);
}

#[test]
fn book_round_trips_through_json() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    st.book.entries.push(Entry::Unclear { exe: "x.exe".into(), reason: "r".into() });
    let json = serde_json::to_string(&st.book).unwrap();
    assert_eq!(serde_json::from_str::<Book>(&json).unwrap(), st.book);
}

// ------------------------------------------------- review fixes (M1-L5) ---

/// Wraps MemRegistry: the first `read_value` of CpuPriorityClass after
/// `arm()` fails once (a transient read error right after a write).
struct FlakyRead {
    reg: MemRegistry,
    armed: std::cell::Cell<bool>,
}
impl FlakyRead {
    fn arm(&self) {
        self.armed.set(true);
    }
}
impl Registry for FlakyRead {
    fn key_exists(&self, p: &str) -> Result<bool, String> {
        self.reg.key_exists(p)
    }
    fn read_value(&self, p: &str, n: &str) -> Result<Option<Val>, String> {
        if n.eq_ignore_ascii_case(CPU_PRIORITY) && self.armed.replace(false) {
            return Err("transient read error".into());
        }
        self.reg.read_value(p, n)
    }
    fn value_names(&self, p: &str) -> Result<Vec<String>, String> {
        self.reg.value_names(p)
    }
    fn create_key(&mut self, p: &str) -> Result<(), String> {
        self.reg.create_key(p)
    }
    fn set_dword(&mut self, p: &str, n: &str, v: u32) -> Result<(), String> {
        let r = self.reg.set_dword(p, n, v);
        self.arm(); // the read-back right after this write fails once
        r
    }
    fn delete_value(&mut self, p: &str, n: &str) -> Result<(), String> {
        self.reg.delete_value(p, n)
    }
    fn delete_key_if_empty(&mut self, p: &str, c: &str) -> Result<bool, String> {
        self.reg.delete_key_if_empty(p, c)
    }
}

#[test]
fn m1_change_read_back_error_keeps_ownership_of_both_values() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    let mut flaky = FlakyRead { reg, armed: std::cell::Cell::new(false) };
    let e = set(&mut flaky, &mut st, EXE, GamePriority::AboveNormal).unwrap_err();
    assert!(e.contains("couldn't be confirmed"), "{e}");
    assert_eq!(live(&flaky.reg), Some(Val::Dword(6)));
    assert_eq!(state(&flaky.reg, &mut st), vec![State::Managed { value: 6 }], "still Warden's: removable");
    remove(&mut flaky.reg, &mut st, EXE).unwrap();
    assert!(!flaky.reg.has_key(&ek()) && st.book.entries.is_empty());
}

#[test]
fn m1_change_read_back_mismatch_shows_changed_outside() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.race_value = Some(1);
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert!(matches!(state(&reg, &mut st)[0], State::ChangedOutside { .. }));
    assert!(remove(&mut reg, &mut st, EXE).is_err(), "a foreign value is never removed");
    assert_eq!(live(&reg), Some(Val::Dword(1)));
}

#[test]
fn l1_add_rollback_never_deletes_a_raced_in_value() {
    // Another program creates the exe key with CpuPriorityClass = 3 between
    // Warden's checks and its create: create_key fails, nothing was written.
    struct RaceOnCreate(MemRegistry);
    impl Registry for RaceOnCreate {
        fn key_exists(&self, p: &str) -> Result<bool, String> {
            self.0.key_exists(p)
        }
        fn read_value(&self, p: &str, n: &str) -> Result<Option<Val>, String> {
            self.0.read_value(p, n)
        }
        fn value_names(&self, p: &str) -> Result<Vec<String>, String> {
            self.0.value_names(p)
        }
        fn create_key(&mut self, p: &str) -> Result<(), String> {
            self.0.put(&perf_key(EXE), CPU_PRIORITY, Val::Dword(3));
            self.0.create_key(p) // now fails: already exists
        }
        fn set_dword(&mut self, p: &str, n: &str, v: u32) -> Result<(), String> {
            self.0.set_dword(p, n, v)
        }
        fn delete_value(&mut self, p: &str, n: &str) -> Result<(), String> {
            self.0.delete_value(p, n)
        }
        fn delete_key_if_empty(&mut self, p: &str, c: &str) -> Result<bool, String> {
            self.0.delete_key_if_empty(p, c)
        }
    }
    let (reg, mut st) = fresh();
    let mut r = RaceOnCreate(reg);
    assert!(set(&mut r, &mut st, EXE, GamePriority::High).is_err());
    assert_eq!(live(&r.0), Some(Val::Dword(3)), "the other program's value survives");
    assert!(r.0.has_key(&ek()), "its key survives");
    // V1: Warden wrote nothing, so it must not claim (and later remove) it.
    assert!(st.book.entries.is_empty(), "no record for a value Warden never wrote");
    assert!(remove(&mut r, &mut st, EXE).is_err());
    assert_eq!(live(&r.0), Some(Val::Dword(3)));
    // Adding again now sees it as someone else's value (F1).
    assert!(set(&mut r.0, &mut st, EXE, GamePriority::High).is_err());

    // W2: the same race, and the rollback's save fails once (save 2): the
    // pre-write record is replaced by Unclear on the retry, never Managed.
    let (reg, mut st) = fresh();
    st.fail_save = Some(2);
    let mut r = RaceOnCreate(reg);
    assert!(set(&mut r, &mut st, EXE, GamePriority::High).is_err());
    assert!(matches!(&st.book.entries[..], [Entry::Unclear { .. }]), "{:?}", st.book.entries);
    assert!(remove(&mut r, &mut st, EXE).is_err());
    assert_eq!(live(&r.0), Some(Val::Dword(3)));

    // X2: both rollback saves fail. The error must warn against Remove.
    let (reg, mut st) = fresh();
    let mut r = RaceOnCreate(reg);
    struct FailFrom2(MemStore);
    impl Store for FailFrom2 {
        fn load(&mut self) -> Result<Book, String> {
            self.0.load()
        }
        fn save(&mut self, b: &Book) -> Result<(), String> {
            if self.0.saves >= 1 {
                self.0.saves += 1;
                return Err("injected save failure".into());
            }
            self.0.save(b)
        }
    }
    let mut fs = FailFrom2(std::mem::take(&mut st));
    let e = set(&mut r, &mut fs, EXE, GamePriority::High).unwrap_err();
    assert!(e.contains("don't use Remove"), "{e}");
    assert_eq!(live(&r.0), Some(Val::Dword(3)), "foreign value untouched");
}

#[test]
fn w3_failed_key_cleanup_keeps_a_record() {
    // Nothing written (creating PerfOptions fails) and the exe key Warden
    // created can't be deleted: the record becomes Unclear, not dropped.
    let (mut reg, mut st) = fresh();
    reg.fail_on("create_key", &pk());
    reg.fail_on("delete_key", &ek());
    assert!(set(&mut reg, &mut st, EXE, GamePriority::High).is_err());
    assert!(reg.has_key(&ek()), "left behind");
    assert!(matches!(&st.book.entries[..], [Entry::Unclear { .. }]));

    // Value written then deleted, keys can't be deleted: the record stays and
    // reads as RemovedOutside, so Forget can clean up the keys later.
    let (mut reg, mut st) = fresh();
    reg.race_value = Some(1); // read-back mismatch -> rollback
    reg.fail_on("delete_key", &pk());
    assert!(set(&mut reg, &mut st, EXE, GamePriority::High).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(1)), "foreign value untouched");
}

#[test]
fn n1_drift_during_a_change_is_detected_by_read_back() {
    // Warden changes High to Above normal, but another program writes 1 at
    // that moment: the read-back catches it and the record is kept.
    // (Remove never writes a value any more, so the race is shown on a change.)
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    reg.race_value = Some(1);
    assert!(set(&mut reg, &mut st, EXE, GamePriority::AboveNormal).is_err());
    assert_eq!(st.book.entries.len(), 1);
    assert!(matches!(state(&reg, &mut st)[0], State::ChangedOutside { .. }));
}

#[test]
fn removal_that_cant_delete_the_value_keeps_the_record() {
    let (mut reg, mut st) = fresh();
    st.book.entries.push(Entry::Record(Record {
        exe: EXE.into(),
        wrote: 3,
        pending: None,
        prior: Prior::Value(5),
        origin: Origin::MigratedFromV03,
    }));
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
    reg.fail_on("delete_value", &format!(r"{}\{CPU_PRIORITY}", pk()));
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(3)), "nothing else written");
    assert_eq!(st.book.entries.len(), 1);
}

#[test]
fn rollback_store_failure_keeps_the_record_and_reports_it() {
    let (mut reg, mut st) = fresh();
    reg.fail_on("set_dword", &format!(r"{}\{CPU_PRIORITY}", pk()));
    st.fail_save = Some(2); // the rollback's save
    let e = set(&mut reg, &mut st, EXE, GamePriority::High).unwrap_err();
    assert!(e.contains("couldn't be fully undone"), "{e}");
    assert!(!reg.has_key(&ek()), "registry rolled back");
    // Nothing was written (W2): the record is kept as Unclear, never Managed.
    assert!(matches!(state(&reg, &mut st)[0], State::Unclear { .. }), "record kept, Forget is offered");
}

#[test]
fn l3_unrestorable_prior_is_never_written() {
    let (mut reg, mut st) = fresh();
    st.book.entries.push(Entry::Record(Record {
        exe: EXE.into(),
        wrote: 3,
        pending: None,
        prior: Prior::Value(4),
        origin: Origin::MigratedFromV03,
    }));
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
    assert!(matches!(state(&reg, &mut st)[0], State::Unclear { .. }));
    assert!(remove(&mut reg, &mut st, EXE).is_err());
    assert_eq!(live(&reg), Some(Val::Dword(3)));
    assert!(reg.log.is_empty());
}

#[test]
fn l4_listed_knows_when_forget_needs_cleanup() {
    let (mut reg, mut st) = fresh();
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    assert!(list(&reg, &mut st).unwrap()[0].created_keys);
    let (mut reg, mut st) = fresh();
    reg.add_key(&pk());
    set(&mut reg, &mut st, EXE, GamePriority::High).unwrap();
    assert!(!list(&reg, &mut st).unwrap()[0].created_keys);
}

#[test]
fn migration_read_error_saves_nothing() {
    let (mut reg, _) = fresh();
    reg.put(&pk(), CPU_PRIORITY, Val::Dword(3));
    reg.fail_on("read_value", &format!(r"{}\{CPU_PRIORITY}", pk()));
    let mut b = legacy_backup();
    let before = serde_json::to_string(&b).unwrap();
    assert!(apply_migration(&mut b, &evidence(), &reg).is_err());
    // apply_migration may not have touched `b` before failing.
    assert_eq!(serde_json::to_string(&b).unwrap(), before);
    assert!(needs_migration(&b), "retried next start");
}

#[test]
fn m4_v03_copy_is_never_overwritten() {
    let dir = std::env::temp_dir().join(format!("warden-test-prio-copy-{}", crate::ident::Uuid::new_v4().unwrap()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("backup.json");
    assert_eq!(free_copy_name(&path), dir.join("backup.v0.3.json"));
    std::fs::write(dir.join("backup.v0.3.json"), b"first").unwrap();
    let second = free_copy_name(&path);
    assert_ne!(second, dir.join("backup.v0.3.json"));
    assert!(second.file_name().unwrap().to_string_lossy().starts_with("backup.v0.3-"));
    std::fs::write(&second, b"x").unwrap();
    assert_ne!(free_copy_name(&path), second);
    assert_eq!(std::fs::read(dir.join("backup.v0.3.json")).unwrap(), b"first");
    let _ = std::fs::remove_dir_all(&dir); // this test's own unique temp folder
}

// ------------------------------------------- downgrade detection (maintainer) ---

fn ledger_with(exes: &[&str]) -> Book {
    let mut b = Book { version: 1, migrated_v03: true, ..Default::default() };
    for e in exes {
        b.entries.push(Entry::Record(Record {
            exe: (*e).into(),
            wrote: 3,
            pending: None,
            prior: Prior::Absent { exe_key_existed: false, perf_key_existed: false },
            origin: Origin::V04,
        }));
    }
    b
}

#[test]
fn downgrade_is_detected_only_when_an_older_version_rewrote_the_file() {
    let ledger = Some(ledger_with(&[EXE]));
    // Saved by v0.3 after v0.4 wrote records: version 0.
    let v03_saved = crate::backup::Backup { from_file: true, unversioned: true, ..Default::default() };
    assert!(rewritten_by_older(&v03_saved, &ledger));
    // Saved by v0.4: version 1.
    let v04_saved = crate::backup::Backup { version: 1, from_file: true, ..Default::default() };
    assert!(!rewritten_by_older(&v04_saved, &ledger));
    // A missing, unreadable or damaged file loads as a fallback: never a
    // downgrade, so it is never saved over (W1).
    let fallback = crate::backup::Backup::default();
    assert!(!rewritten_by_older(&fallback, &ledger));
    let unreadable = crate::backup::Backup { unreadable: true, ..Default::default() };
    assert!(!rewritten_by_older(&unreadable, &ledger));
    let mut b = fallback.clone();
    assert_eq!(reconcile_downgrade(&mut b, ledger.clone(), true), 0, "re-checked on its own load");
    // No ledger / empty ledger (never had records): nothing to detect.
    assert!(!rewritten_by_older(&v03_saved, &None));
    assert!(!rewritten_by_older(&v03_saved, &Some(Book::default())));
}

#[test]
fn downgrade_restores_dropped_records_as_unclear_only() {
    let (reg, _) = fresh();
    let mut b = crate::backup::Backup { from_file: true, unversioned: true, ..Default::default() };
    let ledger = ledger_with(&[EXE, "other.exe"]);
    let rewritten = rewritten_by_older(&b, &Some(ledger.clone()));
    assert_eq!(reconcile_downgrade(&mut b, Some(ledger), rewritten), 2);
    assert!(b.priority.entries.iter().all(|e| matches!(e, Entry::Unclear { .. })), "never Managed");
    assert!(reg.log.is_empty(), "registry untouched");
    // A record the older version made (converted from v0.3 just before) wins.
    let mut b = crate::backup::Backup { version: 1, from_file: true, ..Default::default() };
    b.priority.entries.push(Entry::Record(Record {
        exe: "GAME.exe".into(),
        wrote: 6,
        pending: None,
        prior: Prior::Absent { exe_key_existed: true, perf_key_existed: true },
        origin: Origin::MigratedFromV03,
    }));
    assert_eq!(reconcile_downgrade(&mut b, Some(ledger_with(&[EXE, "other.exe"])), true), 1);
    assert!(matches!(&b.priority.entries[0], Entry::Record(r) if r.wrote == 6));
    // Not rewritten: nothing happens.
    let mut b = crate::backup::Backup { version: 1, ..Default::default() };
    assert_eq!(reconcile_downgrade(&mut b, Some(ledger_with(&[EXE])), false), 0);
    assert!(b.priority.entries.is_empty());
}

/// The anti-cheat note reassures without promising: it says what Warden does
/// (a Windows option, no game files or memory), claims no compatibility, and
/// keeps the advice to remove the entry if a game objects.
#[test]
fn the_anti_cheat_note_reassures_without_promising() {
    let n = ANTI_CHEAT_NOTE.to_lowercase();
    assert!(n.contains("remove its entry"), "keeps the remove-entry advice");
    assert!(n.contains("objects"));
    assert!(n.contains("no game files, memory or anti-cheat software"));
    for promise in ["guarantee", "safe", "every anti-cheat", "all anti-cheat", "compatible", "never be banned"] {
        assert!(!n.contains(promise), "no promise: {promise}");
    }
}

/// Records that can't be read are an error, never an empty list.
#[test]
fn unreadable_records_are_not_an_empty_list() {
    let reg = MemRegistry::default();
    assert!(list_from(Default::default(), &reg).unwrap().is_empty());
    let b = crate::backup::Backup { machine_blocked: Some("damaged".into()), ..Default::default() };
    assert_eq!(list_from(b, &reg).unwrap_err(), "damaged");
}
