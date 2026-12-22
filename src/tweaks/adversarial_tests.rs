//! Adversarial tests for applying and reverting registry changes: power
//! lost after any number of writes, a crash between the backup and the
//! writes, reads refused or of the wrong type, a data folder that can't be
//! written, partial reverts, and output of Windows tools in other languages
//! or shapes. All of it runs on an in-memory registry and a throwaway data
//! folder: nothing on this PC is read or changed.

use super::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

const GB: &str = r"Software\Microsoft\GameBar";
const A: &str = "AutoGameModeEnabled";
const B: &str = "AllowAutoGameMode";

fn targets() -> Vec<RegTarget> {
    vec![t("HKCU", GB, A, RegValue::Dword(1)), t("HKCU", GB, B, RegValue::Dword(1))]
}

/// An in-memory registry with failure switches.
#[derive(Default)]
struct Reg {
    values: HashMap<String, RegValue>,
    /// Writes and deletes succeed this many times, then every one fails
    /// (power lost, the hive unloaded, the helper gone).
    ops_left: Option<usize>,
    /// Reads of these names fail (no access to the key or value).
    deny_read: Vec<&'static str>,
    /// Reads of these names report a type Warden can't restore exactly.
    odd_type: Vec<&'static str>,
    /// Writes of these names fail (access denied), other operations work.
    deny_write: Vec<&'static str>,
    /// Called before every write, to look at the disk at that moment.
    before_write: Option<Rc<dyn Fn()>>,
    log: Vec<String>,
}

impl Reg {
    fn with(values: &[(&str, RegValue)]) -> Reg {
        Reg { values: values.iter().map(|(n, v)| (n.to_string(), v.clone())).collect(), ..Default::default() }
    }
    fn spend(&mut self) -> Result<(), String> {
        match &mut self.ops_left {
            Some(0) => Err("the device is not ready".into()),
            Some(n) => {
                *n -= 1;
                Ok(())
            }
            None => Ok(()),
        }
    }
}

impl RegWrite for Reg {
    fn write(&mut self, _: &str, _: &str, name: &str, value: &RegValue) -> Result<(), String> {
        if let Some(f) = &self.before_write {
            f();
        }
        if self.deny_write.contains(&name) {
            return Err(format!("{name}: access denied"));
        }
        self.spend()?;
        self.log.push(format!("write {name}"));
        self.values.insert(name.into(), value.clone());
        Ok(())
    }
    fn delete(&mut self, _: &str, _: &str, name: &str) -> Result<(), String> {
        self.spend()?;
        self.log.push(format!("delete {name}"));
        self.values.remove(name);
        Ok(())
    }
}

impl RegIo for Reg {
    fn read(&mut self, root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
        if self.deny_read.contains(&name) {
            return Err(format!("{root}\\{path}\\{name}: Access is denied. (os error 5)"));
        }
        if self.odd_type.contains(&name) {
            return Err(format!("{root}\\{path}\\{name}: unexpected value type REG_BINARY; not modifying"));
        }
        Ok(self.values.get(name).cloned())
    }
    fn key_exists(&mut self, _: &str, _: &str) -> Result<bool, String> {
        Ok(true)
    }
}

fn game_mode() -> TweakInfo {
    apply_allowed("game_mode").expect("game_mode needs no administrator rights")
}

fn history_for(id: &str) -> Vec<history::HistoryEntry> {
    history::list().into_iter().filter(|e| e.target_id == id).collect()
}

// ---------------------------------------------------------------------------
// 4. Interrupted operations
// ---------------------------------------------------------------------------

/// Power is lost after 0, 1 or 2 registry operations (every later write,
/// including the roll-back, fails). Whatever state the registry is left in,
/// the originals are on disk whenever anything was changed, and a later
/// Revert puts back exactly what was there before.
#[test]
fn power_lost_after_any_number_of_writes_leaves_a_restorable_state() {
    let originals = [(A, RegValue::Dword(0))]; // B didn't exist.
    for n in 0..=2usize {
        let _d = util::scratch_data_dir(&format!("adv-power-{n}"));
        let mut reg = Reg::with(&originals);
        let start = reg.values.clone();
        reg.ops_left = Some(n);
        let r = apply_targets(&mut reg, &game_mode(), &targets());
        let changed = reg.values != start;
        let b = Backup::load();
        if n < 2 {
            let e = r.expect_err("a cut-off apply is never reported as done");
            if changed {
                assert!(e.contains("couldn't be put back") && e.contains("Revert"), "{n}: {e}");
            } else {
                assert!(e.contains("nothing was changed"), "{n}: {e}");
            }
        } else {
            r.expect("all writes went through");
        }
        if changed {
            // The originals must be on disk: this is what Revert restores from.
            let saved = b.tweaks.get("game_mode").unwrap_or_else(|| panic!("{n}: backup missing"));
            assert!(saved.iter().any(|e| e.name == A && e.original == Some(RegValue::Dword(0))), "{n}");
            assert!(saved.iter().any(|e| e.name == B && e.original.is_none()), "{n}");
            // Power is back: Revert restores the exact values and types.
            let mut healthy = Reg { values: reg.values.clone(), ..Default::default() };
            revert_on(&mut healthy, "game_mode").unwrap_or_else(|e| panic!("{n}: {e}"));
            assert_eq!(healthy.values, start, "{n}: exactly as before");
            assert!(!Backup::load().has("game_mode"), "{n}");
        } else {
            assert!(!b.has("game_mode"), "{n}: nothing changed, nothing to revert");
        }
    }
}

/// A crash between saving the backup and writing: at the moment of every
/// registry write, backup.json on disk already holds the original of every
/// value about to change.
#[test]
fn the_backup_is_on_disk_before_the_first_write() {
    let _d = util::scratch_data_dir("adv-crash-order");
    let seen: Rc<RefCell<Vec<bool>>> = Rc::default();
    let s = seen.clone();
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    reg.before_write = Some(Rc::new(move || {
        let on_disk = Backup::load_from(&crate::backup::file_path());
        let ok = on_disk.tweaks.get("game_mode").is_some_and(|v| {
            v.iter().any(|e| e.name == A && e.original == Some(RegValue::Dword(0)))
                && v.iter().any(|e| e.name == B && e.original.is_none())
        });
        s.borrow_mut().push(ok);
    }));
    apply_targets(&mut reg, &game_mode(), &targets()).unwrap();
    assert_eq!(*seen.borrow(), [true, true], "originals on disk before each write");
}

/// The process dies after the first write (simulated: the apply is never
/// finished, so the note of what Warden wrote is missing). The next start
/// still reverts exactly from the backup.
#[test]
fn a_crash_after_the_first_write_is_reverted_exactly_on_the_next_start() {
    let _d = util::scratch_data_dir("adv-crash-mid");
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    let start = reg.values.clone();
    // What apply did before the crash: backup saved, one value written.
    let mut b = Backup::load();
    record_originals(&mut b, &mut reg, "game_mode", &targets()).unwrap();
    b.save().unwrap();
    reg.write("HKCU", GB, A, &RegValue::Dword(1)).unwrap();
    // Next start: Revert.
    revert_on(&mut reg, "game_mode").expect("revert");
    assert_eq!(reg.values, start);
    assert!(!Backup::load().has("game_mode"));
}

/// Re-applying over a half-applied change keeps the first originals: the
/// value Warden already wrote is never recorded as the user's original.
#[test]
fn reapplying_after_an_interruption_keeps_the_true_originals() {
    let _d = util::scratch_data_dir("adv-reapply");
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    reg.ops_left = Some(1);
    reg.deny_write = vec![]; // power: one write, then nothing (also no roll-back)
    assert!(apply_targets(&mut reg, &game_mode(), &targets()).is_err());
    assert_eq!(reg.values.get(A), Some(&RegValue::Dword(1)), "half-applied");
    reg.ops_left = None;
    apply_targets(&mut reg, &game_mode(), &targets()).expect("second apply");
    let saved = Backup::load().tweaks["game_mode"].clone();
    assert_eq!(saved.iter().find(|e| e.name == A).unwrap().original, Some(RegValue::Dword(0)));
    revert_on(&mut reg, "game_mode").unwrap();
    assert_eq!(reg.values.get(A), Some(&RegValue::Dword(0)));
    assert!(!reg.values.contains_key(B));
}

/// A partial Revert (one value refused): the error is reported, History
/// isn't marked restored, the refused value stays in the backup, and a
/// retry finishes exactly.
#[test]
fn a_partial_revert_keeps_what_failed_and_a_retry_finishes() {
    let _d = util::scratch_data_dir("adv-partial-revert");
    let mut reg = Reg::with(&[(A, RegValue::Dword(0)), (B, RegValue::Dword(0))]);
    let start = reg.values.clone();
    apply_targets(&mut reg, &game_mode(), &targets()).unwrap();
    reg.deny_write = vec![B];
    let e = revert_on(&mut reg, "game_mode").unwrap_err();
    assert!(e.contains(B), "{e}");
    assert_eq!(reg.values.get(A), Some(&RegValue::Dword(0)), "A restored");
    assert_eq!(reg.values.get(B), Some(&RegValue::Dword(1)), "B still Warden's");
    let left = Backup::load().tweaks["game_mode"].clone();
    assert_eq!(left.len(), 1);
    assert_eq!((left[0].name.as_str(), &left[0].original), (B, &Some(RegValue::Dword(0))));
    assert_ne!(history_for("game_mode")[0].status, history::HistoryStatus::Restored);
    reg.deny_write.clear();
    revert_on(&mut reg, "game_mode").expect("retry");
    assert_eq!(reg.values, start);
    assert_eq!(history_for("game_mode")[0].status, history::HistoryStatus::Restored);
}

// ---------------------------------------------------------------------------
// 2/3. Unexpected registry values and missing permissions
// ---------------------------------------------------------------------------

/// A value of a type Warden can't restore exactly, or one it can't read at
/// all: the apply stops before any write and leaves no backup or History.
#[test]
fn unreadable_or_odd_typed_values_stop_the_apply_before_any_write() {
    for (deny, odd) in [(vec![B], vec![]), (vec![], vec![B]), (vec![A], vec![]), (vec![], vec![A])] {
        let _d = util::scratch_data_dir("adv-odd-read");
        let mut reg = Reg { deny_read: deny.clone(), odd_type: odd.clone(), ..Reg::with(&[(A, RegValue::Dword(0))]) };
        let e = apply_targets(&mut reg, &game_mode(), &targets()).unwrap_err();
        assert!(e.contains("nothing was changed"), "{e}");
        assert!(reg.log.is_empty(), "no write: {:?}", reg.log);
        assert!(!Backup::load().has("game_mode"));
        assert!(history_for("game_mode").is_empty());
    }
}

/// Values already holding unexpected contents of a type Warden handles (a
/// string where a number is expected, out-of-range numbers): recorded and
/// restored exactly as they were, type included.
#[test]
fn unexpected_contents_are_restored_exactly_with_their_type() {
    for odd in [RegValue::Sz("1".into()), RegValue::Sz(String::new()), RegValue::Dword(u32::MAX), RegValue::Dword(7)] {
        let _d = util::scratch_data_dir("adv-odd-content");
        let mut reg = Reg::with(&[(A, odd.clone()), (B, RegValue::Sz("yes please".into()))]);
        let start = reg.values.clone();
        apply_targets(&mut reg, &game_mode(), &targets()).unwrap();
        assert_eq!(reg.values.get(A), Some(&RegValue::Dword(1)));
        revert_on(&mut reg, "game_mode").unwrap();
        assert_eq!(reg.values, start, "{odd:?}");
    }
}

/// The key disappears between apply and revert (another program deleted
/// it): the values are no longer what Warden wrote, so they are left as they
/// are (never recreated) and the revert says so instead of claiming a restore.
#[test]
fn a_key_removed_after_apply_is_handled_on_revert() {
    let _d = util::scratch_data_dir("adv-missing-key");
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    apply_targets(&mut reg, &game_mode(), &targets()).unwrap();
    reg.values.clear(); // GameBar key deleted by another program.
    let r = revert_on(&mut reg, "game_mode");
    // Both values were changed since Warden's write (now absent): kept as
    // they are, and the revert says so rather than claiming a restore.
    let e = r.unwrap_err();
    assert!(e.contains("changed after Warden"), "{e}");
    assert!(reg.values.is_empty(), "nothing recreated over the other program's choice");
    assert!(!Backup::load().has("game_mode"), "Warden stops managing them");
}

/// The data folder can't be written (backup.json is read-only, or a folder
/// stands where it should be): the backup can't be saved, so nothing is
/// written to the registry.
#[test]
fn an_unwritable_backup_means_no_registry_write() {
    let d = util::scratch_data_dir("adv-ro-backup");
    let p = d.0.join("backup.json");
    Backup::default().save().unwrap();
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&p, perm.clone()).unwrap();
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    let e = apply_targets(&mut reg, &game_mode(), &targets()).unwrap_err();
    assert!(e.contains("backup save"), "{e}");
    assert!(reg.log.is_empty(), "{:?}", reg.log);
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&p, perm).unwrap();

    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    let e = apply_targets(&mut reg, &game_mode(), &targets()).unwrap_err();
    assert!(e.contains("couldn't read"), "{e}");
    assert!(reg.log.is_empty());
    assert!(p.is_dir());
}

/// A locked backup file (held open without sharing): no write, and once
/// it's released the apply works normally.
#[test]
fn a_locked_backup_blocks_the_apply_until_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = util::scratch_data_dir("adv-locked");
    let p = d.0.join("backup.json");
    Backup::default().save().unwrap();
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
    let mut reg = Reg::with(&[(A, RegValue::Dword(0))]);
    assert!(apply_targets(&mut reg, &game_mode(), &targets()).is_err());
    assert!(reg.log.is_empty());
    drop(lock);
    apply_targets(&mut reg, &game_mode(), &targets()).unwrap();
    assert!(Backup::load().has("game_mode"));
}

/// The administrator helper is unavailable (the prompt declined, or it
/// can't start): a machine-wide change fails with an error, nothing is
/// recorded as applied and no backup is written in this process.
#[test]
fn an_unavailable_helper_fails_cleanly_and_records_nothing() {
    if util::is_admin() {
        return;
    }
    let _d = util::scratch_data_dir("adv-helper");
    assert!(crate::elevated::apply_tweak("hags").is_err());
    assert!(crate::elevated::revert_tweak("hags").is_err());
    assert!(history_for("hags").is_empty());
    assert!(!Backup::load().has("hags"));
}

// ---------------------------------------------------------------------------
// 5. Windows tool output in other languages and shapes
// ---------------------------------------------------------------------------

/// powercfg labels are translated; only the GUIDs and hex values are read.
#[test]
fn powercfg_output_in_other_languages_is_read_by_numbers_only() {
    let de = "GUID des Energieschemas: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (Höchstleistung)\r\n\
              Untergruppen-GUID: 54533251-82be-4824-96c1-47b60b740d00  (Prozessorenergieverwaltung)\r\n\
              Mindestwert für mögliche Einstellung: 0x00000000\r\n\
              Höchstwert für mögliche Einstellung: 0x00000064\r\n\
              Inkrement für mögliche Einstellungen: 0x00000001\r\n\
              Index der aktuellen Wechselstromeinstellung: 0x00000064\r\n\
              Index der aktuellen Gleichstromeinstellung: 0x00000005\r\n";
    assert_eq!(min_state_is_full(de), Some(true));
    let ja = "電源設定の GUID: 893dee8e-2bef-41e0-89c6-b55d0929964c  (最小のプロセッサの状態)\r\n\
              現在の AC 電源設定のインデックス: 0x00000005\r\n現在の DC 電源設定のインデックス: 0x00000005\r\n";
    assert_eq!(min_state_is_full(ja), Some(false));
    // Nothing numeric (an error message in any language): no guess.
    assert_eq!(min_state_is_full("Fehler: Ungültige Parameter."), None);
    assert_eq!(min_state_is_full(""), None);
    assert_eq!(min_state_is_full("0xZZ 0x"), None);
    // GUIDs are found in any language, never inside longer hex runs.
    let list = "Energieschema-GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Ausbalanciert) *\r\n\
                電源設定の GUID: 8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c  (高パフォーマンス)\r\n";
    assert_eq!(extract_guids(list).len(), 2);
    assert_eq!(plan_name_from_list(list, "8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C").as_deref(), Some("高パフォーマンス"));
    assert_eq!(plan_name_from_list(list, "381b4222-f694-41f0-9685-ff5bb260df2e").as_deref(), Some("Ausbalanciert"));
}

/// Odd plan lines never panic and never yield a made-up name.
#[test]
fn malformed_plan_lists_yield_no_name() {
    let g = "381b4222-f694-41f0-9685-ff5bb260df2e";
    for line in [
        g.to_string(),
        format!("{g} )Name("),
        format!("{g} ()"),
        format!("{g} (   )"),
        format!("{g} (Name"),
        format!("x){g}("),
        "é".repeat(50),
        String::new(),
    ] {
        let n = plan_name_from_list(&line, g);
        assert!(n.as_deref().is_none_or(|n| !n.trim().is_empty()), "{line:?} -> {n:?}");
    }
    assert_eq!(extract_guids("381b4222-f694-41f0-9685-ff5bb260df2"), Vec::<String>::new(), "cut short");
    assert_eq!(extract_guids(&"é".repeat(100)), Vec::<String>::new());
    // A recovery of an interrupted plan copy only adopts an unambiguous one.
    let two_new = format!(
        "{g} (Ultimate Performance)\r\n11111111-1111-1111-1111-111111111111 (Ultimate Performance)\r\n\
         22222222-2222-2222-2222-222222222222 (Ultimate Performance)"
    );
    assert_eq!(orphan_copy(g, &two_new, Some("Ultimate Performance")), None);
    assert_eq!(orphan_copy(g, &two_new, None), None, "the plan's name couldn't be read: nothing adopted");
}

/// Multiple network adapters with the same GUID in different letter cases,
/// none connected, or only a VPN connected: only connected interfaces are
/// in use, each once per configured entry, never one that isn't configured.
#[test]
fn adapters_in_use_with_odd_configurations() {
    let eth = "{AAAAAAAA-0000-0000-0000-000000000001}";
    let vpn = "{BBBBBBBB-0000-0000-0000-000000000002}";
    assert!(in_use(vec![], &[eth.into()]).is_empty(), "no adapters configured");
    assert!(in_use(vec![eth.into()], &[]).is_empty(), "no network at all");
    assert_eq!(in_use(vec![eth.to_lowercase(), vpn.into()], &[vpn.to_lowercase()]), vec![vpn.to_string()], "VPN only");
    assert_eq!(in_use(vec![eth.into()], &[eth.to_lowercase(), eth.into()]), vec![eth.to_string()], "listed twice");
    assert_eq!(adapter_status(&[], &[], Status::Unknown), Status::Unknown, "nothing to judge: no guess");
}
