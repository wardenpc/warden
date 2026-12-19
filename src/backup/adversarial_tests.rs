//! Adversarial tests for the backup store: damaged, oversized, locked and
//! read-only files; registry values of unexpected types; values that change
//! between Warden's read and its write; failed writes and deletes part-way
//! through a restore. Every test works on throwaway folders and in-memory
//! registries: nothing on this PC is read or changed.

use super::*;
use std::path::{Path, PathBuf};

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("warden-adv-backup-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn corrupt_copies(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
        .map(|e| e.path())
        .collect()
}

fn entry(name: &str, original: Option<RegValue>) -> RegEntry {
    RegEntry {
        root: "HKCU".into(),
        path: r"Software\Microsoft\GameBar".into(),
        name: name.into(),
        original,
        written: None,
        origin: Some(Origin::Current),
    }
}

/// A backup with one record of each value shape, saved the way Warden saves.
fn saved_backup(p: &Path) -> String {
    let mut b = Backup::default();
    b.tweaks.insert(
        "game_mode".into(),
        vec![
            entry("AutoGameModeEnabled", Some(RegValue::Dword(0))),
            entry("AllowAutoGameMode", None),
            entry("Label", Some(RegValue::Sz("x \" \\ \u{e9}".into()))),
        ],
    );
    b.extras.insert("startup_approved:RunUser|App".into(), "020000".into());
    b.save_to(p).unwrap();
    std::fs::read_to_string(p).unwrap()
}

/// Every refusal leaves the file exactly as it was.
fn assert_never_saved_over(p: &Path, before: &[u8]) {
    let b = Backup::load_from(p);
    let mut changed = b.clone();
    changed.tweaks.insert("hags".into(), vec![entry("HwSchMode", Some(RegValue::Dword(1)))]);
    assert!(changed.save_to(p).is_err(), "a save over a file Warden couldn't read must be refused");
    assert!(b.restore_blocker_for(p).is_some(), "and restores are blocked");
    assert_eq!(std::fs::read(p).unwrap(), before, "the file is untouched");
}

impl Backup {
    /// `restore_blocker` for a backup loaded from `p` (the real one reads
    /// the per-user file's fixed path).
    fn restore_blocker_for(&self, p: &Path) -> Option<String> {
        self.user_guard(p).err()
    }
}

// ---------------------------------------------------------------------------
// 1. Malformed and oversized files
// ---------------------------------------------------------------------------

/// A file cut off at any point (power loss during a copy, a full disk, an
/// editor crash) is damaged: one copy is kept, nothing is saved over it, and
/// restores stop instead of reading it as "nothing to restore".
#[test]
fn a_backup_cut_off_anywhere_is_kept_and_never_saved_over() {
    let d = dir("truncated");
    let full_path = d.0.join("full.json");
    let full = saved_backup(&full_path);
    let p = d.0.join("backup.json");
    let mut checked = 0;
    for cut in (1..full.len()).step_by(5) {
        let part = &full.as_bytes()[..cut];
        if std::str::from_utf8(part).is_err() || std::str::from_utf8(part).unwrap().trim().is_empty() {
            continue;
        }
        std::fs::write(&p, part).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged, "cut at {cut} must be damaged");
        assert!(b.tweaks.is_empty() && b.extras.is_empty());
        assert_never_saved_over(&p, part);
        checked += 1;
    }
    assert!(checked > 20, "{checked}");
    // The whole file still loads with every record.
    let b = Backup::load_from(&full_path);
    assert_eq!(b.tweaks["game_mode"].len(), 3);
}

/// Values of the wrong JSON type anywhere in a record: damaged, never
/// guessed at (a DWORD read as 0, or a string as a number, would restore a
/// value the user never had).
#[test]
fn wrong_types_are_damaged_not_coerced() {
    let d = dir("types");
    let p = d.0.join("backup.json");
    let rec = |original: &str| {
        format!(
            r#"{{"version":2,"tweaks":{{"game_mode":[{{"root":"HKCU","path":"P","name":"N","original":{original}}}]}}}}"#
        )
    };
    let cases = [
        rec(r#"{"Dword":"0"}"#),
        rec(r#"{"Dword":-1}"#),
        rec(r#"{"Dword":4294967296}"#),
        rec(r#"{"Dword":1.5}"#),
        rec(r#"{"Sz":5}"#),
        rec(r#"{"Binary":[1,2]}"#),
        rec(r#""0""#),
        rec("0"),
        r#"{"version":"2","tweaks":{}}"#.into(),
        r#"{"version":2,"tweaks":[]}"#.into(),
        r#"{"version":2,"tweaks":{"game_mode":{}}}"#.into(),
        r#"{"version":2,"tweaks":{"game_mode":[{"root":1,"path":"P","name":"N","original":null}]}}"#.into(),
        r#"{"version":2,"tweaks":{"game_mode":[{"path":"P","name":"N","original":null}]}}"#.into(),
        r#"{"version":2,"extras":{"k":1}}"#.into(),
        r#"{"version":2,"extras":["k"]}"#.into(),
        "null".into(),
        "true".into(),
        "\"backup\"".into(),
        "{}}".into(),
        "{\"version\":2}{\"version\":2}".into(),
    ];
    for text in &cases {
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged, "{text}");
        assert!(b.tweaks.is_empty(), "{text}");
        assert_never_saved_over(&p, text.as_bytes());
    }
    // One copy per distinct damaged content, each byte-for-byte.
    let copies = corrupt_copies(&d.0);
    assert_eq!(copies.len(), cases.len());
    for c in copies {
        let t = std::fs::read_to_string(c).unwrap();
        assert!(cases.contains(&t), "{t}");
    }
    // An empty list is read as an empty backup (serde accepts a struct as a
    // list of its fields, all defaulted here): it holds nothing to lose.
    std::fs::write(&p, "[]").unwrap();
    let b = Backup::load_from(&p);
    assert!(!b.damaged && part_is_empty(&b));
}

/// A key given twice at the top level is refused as damaged (serde's
/// "duplicate field"): Warden never picks one of the two.
#[test]
fn a_duplicate_top_level_field_is_damaged() {
    let d = dir("dupfield");
    let p = d.0.join("backup.json");
    let text = r#"{"version":2,"tweaks":{},"tweaks":{"game_mode":[]}}"#;
    std::fs::write(&p, text).unwrap();
    assert!(Backup::load_from(&p).damaged);
    assert_never_saved_over(&p, text.as_bytes());
}

/// The same `extras` key twice with different values (owner, 2026-12-17,
/// option 2): Warden can't know which is the original, so the file is
/// damaged. It's caught while reading the entries, never after a map has
/// dropped one (in either order, and with other keys between). One copy is
/// kept, nothing is saved over it, and restores stop.
#[test]
fn conflicting_duplicate_extras_are_damaged() {
    let d = dir("dupextra");
    let p = d.0.join("backup.json");
    let cases = [
        r#"{"version":2,"extras":{"power_plan.previous":"A","power_plan.previous":"B"}}"#,
        r#"{"version":2,"extras":{"power_plan.previous":"B","power_plan.previous":"A"}}"#,
        r#"{"version":2,"extras":{"k":"1","other":"x","k":"2"}}"#,
        r#"{"extras":{"k":"1","k":"1","k":"2"}}"#,
        // Equal once unescaped.
        r#"{"version":2,"extras":{"k":"1","k":"2"}}"#,
    ];
    for text in cases {
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged, "{text}");
        assert!(b.restore_blocker_for(&p).is_some(), "restores refused: {text}");
        assert!(b.extras.is_empty() && !b.from_file, "nothing is used from it: {text}");
        assert_never_saved_over(&p, text.as_bytes());
    }
    let copies = corrupt_copies(&d.0);
    assert_eq!(copies.len(), cases.len(), "one copy of each, byte for byte");
    for c in copies {
        assert!(cases.contains(&std::fs::read_to_string(c).unwrap().as_str()));
    }
}

/// The same `extras` key twice with the same value is not ambiguous: it
/// loads once, is reported (sorted, once each), and the next save keeps one
/// copy. Distinct keys report nothing.
#[test]
fn identical_duplicate_extras_load_once_with_a_warning() {
    let d = dir("dupextra-same");
    let p = d.0.join("backup.json");
    let text =
        r#"{"version":2,"extras":{"z":"1","power_plan.previous":"G","z":"1","power_plan.previous":"G","z":"1"}}"#;
    std::fs::write(&p, text).unwrap();
    let b = Backup::load_from(&p);
    assert!(!b.damaged && !b.unreadable && b.from_file);
    assert_eq!(b.extras.len(), 2);
    assert_eq!(b.extras["power_plan.previous"], "G");
    assert_eq!(b.repeated_extras, vec!["power_plan.previous".to_string(), "z".to_string()]);
    assert!(b.restore_blocker_for(&p).is_none(), "restores still work");
    assert!(corrupt_copies(&d.0).is_empty(), "not damaged, so no copy");
    // The split keeps the warning with the per-user part.
    assert_eq!(b.split().0.repeated_extras, b.repeated_extras);
    // Saved once, it is a normal file again.
    b.save_to(&p).unwrap();
    let again = Backup::load_from(&p);
    assert!(again.repeated_extras.is_empty() && again.extras["z"] == "1");

    std::fs::write(&p, r#"{"version":2,"extras":{"a":"1","b":"1"}}"#).unwrap();
    assert!(Backup::load_from(&p).repeated_extras.is_empty());
}

/// The same tweak id twice (a hand edit, a bad merge of two copies) is
/// damaged, not "last one wins": either record could hold the true
/// originals, so nothing is restored from a guess. The file is kept as a
/// copy, never saved over, and restores stop. Before, the second record
/// silently replaced the first.
#[test]
fn a_duplicate_tweak_id_is_damaged_not_last_wins() {
    let d = dir("dupid");
    let p = d.0.join("backup.json");
    let rec = |v: u32| format!(r#"[{{"root":"HKCU","path":"P","name":"N","original":{{"Dword":{v}}}}}]"#);
    let cases = [
        // Different originals for the same id.
        format!(r#"{{"version":2,"tweaks":{{"game_mode":{},"game_mode":{}}}}}"#, rec(0), rec(1)),
        // Identical copies: still not something Warden wrote.
        format!(r#"{{"version":2,"tweaks":{{"game_mode":{},"game_mode":{}}}}}"#, rec(0), rec(0)),
        // Separated by another id, and in a v0.3 file without a version.
        format!(r#"{{"tweaks":{{"hags":{},"game_dvr_off":{},"hags":[]}}}}"#, rec(2), rec(0)),
    ];
    for text in &cases {
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged, "{text}");
        assert!(b.tweaks.is_empty() && !b.from_file, "nothing is used from it: {text}");
        assert_never_saved_over(&p, text.as_bytes());
    }
    let copies = corrupt_copies(&d.0);
    assert_eq!(copies.len(), cases.len(), "one copy of each, byte for byte");
    for c in copies {
        assert!(cases.contains(&std::fs::read_to_string(c).unwrap()));
    }
    // Distinct ids still load, and a file Warden saved round-trips.
    let ok = format!(r#"{{"version":2,"tweaks":{{"game_mode":{},"hags":{}}}}}"#, rec(0), rec(1));
    std::fs::write(&p, &ok).unwrap();
    let b = Backup::load_from(&p);
    assert!(!b.damaged && b.tweaks.len() == 2);
    let saved = d.0.join("saved.json");
    saved_backup(&saved);
    assert_eq!(Backup::load_from(&saved).tweaks["game_mode"].len(), 3);
}

/// Deeply nested JSON (a classic parser stack exhaustion) is refused by the
/// parser's depth limit: no crash, the file is damaged and kept.
#[test]
fn deep_nesting_is_damaged_without_a_crash() {
    let d = dir("deep");
    let p = d.0.join("backup.json");
    for text in [
        format!("{}{}", "[".repeat(200_000), "]".repeat(200_000)),
        format!(r#"{{"version":2,"extras":{}"#, "{\"a\":".repeat(100_000)),
        format!(r#"{{"version":2,"priority":{}}}"#, "[".repeat(50_000)),
    ] {
        std::fs::write(&p, &text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged);
        assert_never_saved_over(&p, text.as_bytes());
    }
}

/// Large but valid content (a long string, many records) loads whole and
/// round-trips without being cut or changed.
#[test]
fn large_valid_records_round_trip_exactly() {
    let d = dir("large");
    let p = d.0.join("backup.json");
    let long = "\u{1F600}x\0\u{7}\"\\".repeat(200_000);
    let mut b = Backup::default();
    b.extras.insert("startup_approved:RunUser|Long".into(), long.clone());
    let many: Vec<RegEntry> = (0..5_000).map(|i| entry(&format!("V{i}"), Some(RegValue::Dword(i)))).collect();
    b.tweaks.insert("game_mode".into(), many);
    b.save_to(&p).unwrap();
    let back = Backup::load_from(&p);
    assert!(!back.damaged && !back.unreadable && back.from_file);
    assert_eq!(back.extras["startup_approved:RunUser|Long"], long);
    assert_eq!(back.tweaks["game_mode"].len(), 5_000);
    assert_eq!(back.tweaks["game_mode"][4_999].original, Some(RegValue::Dword(4_999)));
}

/// A file far larger than any backup Warden writes is not read into memory:
/// it counts as unreadable, so nothing is saved over it, no copy of it is
/// made, and restores stop.
#[test]
fn an_oversized_backup_is_refused_before_reading_and_never_saved_over() {
    let d = dir("oversized");
    let p = d.0.join("backup.json");
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(crate::safe_fs::MAX_DATA_FILE_BYTES + 1).unwrap();
    drop(f);
    let b = Backup::load_from(&p);
    assert!(b.unreadable && !b.damaged && !b.from_file);
    let mut changed = b.clone();
    changed.tweaks.insert("hags".into(), vec![entry("HwSchMode", Some(RegValue::Dword(1)))]);
    let e = changed.save_to(&p).unwrap_err();
    assert!(e.contains("couldn't read"), "{e}");
    assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1);
    assert!(corrupt_copies(&d.0).is_empty(), "no 64 MB copy");
}

/// Not UTF-8, UTF-16 with its own byte-order mark (what some editors save),
/// and a UTF-8 byte-order mark in front of a newer file.
#[test]
fn encodings_are_handled_without_losing_the_file() {
    let d = dir("enc");
    let p = d.0.join("backup.json");
    // UTF-16 LE: not valid UTF-8 -> damaged, kept.
    let utf16: Vec<u8> = "\u{FEFF}{\"version\":2}".encode_utf16().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(&p, &utf16).unwrap();
    assert!(Backup::load_from(&p).damaged);
    assert_never_saved_over(&p, &utf16);
    // Invalid UTF-8 inside a string value.
    let mut bad = br#"{"version":2,"extras":{"k":""#.to_vec();
    bad.extend_from_slice(&[0xC3, 0x28]);
    bad.extend_from_slice(br#""}}"#);
    std::fs::write(&p, &bad).unwrap();
    assert!(Backup::load_from(&p).damaged);
    assert_never_saved_over(&p, &bad);
    // A UTF-8 BOM in front of a newer Warden's file: still read-only.
    let newer = "\u{FEFF}{\"version\":99,\"tweaks\":{}}";
    std::fs::write(&p, newer).unwrap();
    let b = Backup::load_from(&p);
    assert!(b.read_only && !b.damaged);
    assert!(b.save_to(&p).is_err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), newer);
}

/// Newer format versions in every shape: read-only, never "damaged" (no
/// copy), never overwritten. A version too large for this Warden's number
/// type is also newer.
#[test]
fn newer_versions_in_any_shape_are_read_only() {
    let d = dir("newer");
    let p = d.0.join("backup.json");
    for text in [
        r#"{"version":3}"#,
        r#"{"version":4294967296,"tweaks":{}}"#,
        r#"{"version":18446744073709551615}"#,
        r#"{"version":3,"tweaks":"a new shape"}"#,
        r#"{"version":3,"tweaks":{"x":[{"root":"HKCU","original":{"Qword":1}}]}}"#,
    ] {
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.read_only && !b.damaged, "{text}");
        assert!(b.save_to(&p).is_err(), "{text}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }
    assert!(corrupt_copies(&d.0).is_empty());
}

/// A backup another program holds open without sharing (antivirus, a file
/// sync tool): unreadable while held, nothing saved over it, and it loads
/// normally once released.
#[test]
fn a_locked_backup_is_never_saved_over_and_loads_once_released() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = dir("locked");
    let p = d.0.join("backup.json");
    let text = saved_backup(&p);
    let lock = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
    let b = Backup::load_from(&p);
    assert!(b.unreadable && b.tweaks.is_empty());
    let mut changed = b.clone();
    changed.tweaks.insert("hags".into(), vec![entry("HwSchMode", Some(RegValue::Dword(1)))]);
    assert!(changed.save_to(&p).is_err());
    assert!(b.restore_blocker_for(&p).is_some());
    drop(lock);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    let b = Backup::load_from(&p);
    assert!(!b.unreadable && b.tweaks["game_mode"].len() == 3);
}

/// A read-only backup file: it loads, but a save fails with an error (the
/// change it was for must then not be made) and the file keeps its records.
#[test]
fn a_read_only_backup_file_fails_the_save_and_keeps_its_records() {
    let d = dir("readonly");
    let p = d.0.join("backup.json");
    let text = saved_backup(&p);
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&p, perm.clone()).unwrap();
    let mut b = Backup::load_from(&p);
    assert_eq!(b.tweaks["game_mode"].len(), 3);
    b.tweaks.insert("hags".into(), vec![entry("HwSchMode", Some(RegValue::Dword(1)))]);
    assert!(b.save_to(&p).is_err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    assert!(!d.0.join("backup.json.tmp").exists(), "no temp file left behind");
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&p, perm).unwrap();
    b.save_to(&p).unwrap();
    assert!(Backup::load_from(&p).has("hags"));
}

/// The data folder can't be written (here: a file stands where the folder
/// should be). The save fails with an error rather than claiming success.
#[test]
fn an_unwritable_data_folder_fails_the_save() {
    let d = dir("nofolder");
    let blocker = d.0.join("Warden");
    std::fs::write(&blocker, b"not a folder").unwrap();
    let p = blocker.join("backup.json");
    let b = Backup::load_from(&p);
    assert!(b.unreadable || b.tweaks.is_empty());
    let mut fresh = Backup::default();
    fresh.tweaks.insert("game_mode".into(), vec![entry("AutoGameModeEnabled", Some(RegValue::Dword(0)))]);
    assert!(fresh.save_to(&p).is_err());
    assert_eq!(std::fs::read(&blocker).unwrap(), b"not a folder");
}

/// A stale `backup.json.tmp` left by a write that was cut off (power loss
/// before the move) never replaces the real file on load, and the next save
/// replaces the temp file rather than appending to it.
#[test]
fn a_leftover_temp_file_from_a_cut_off_save_is_ignored_then_replaced() {
    let d = dir("staletmp");
    let p = d.0.join("backup.json");
    let text = saved_backup(&p);
    std::fs::write(d.0.join("backup.json.tmp"), b"{ \"version\": 2, \"tweaks\": {").unwrap();
    let mut b = Backup::load_from(&p);
    assert_eq!(b.tweaks["game_mode"].len(), 3, "the real file is what loads");
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    b.tweaks.insert("hags".into(), vec![entry("HwSchMode", Some(RegValue::Dword(1)))]);
    b.save_to(&p).unwrap();
    let back = Backup::load_from(&p);
    assert!(back.has("hags") && back.has("game_mode"));
    assert!(!d.0.join("backup.json.tmp").exists());
}

// ---------------------------------------------------------------------------
// 2. Registry values of unexpected types (pure decoding)
// ---------------------------------------------------------------------------

fn raw(vtype: RegType, bytes: &[u8]) -> winreg::RegValue {
    winreg::RegValue { bytes: bytes.to_vec(), vtype }
}

fn utf16z(s: &str) -> Vec<u8> {
    s.encode_utf16().chain(std::iter::once(0)).flat_map(|w| w.to_le_bytes()).collect()
}

fn decode(r: &winreg::RegValue, exact: bool) -> Result<RegValue, String> {
    decode_value("HKLM", "P", "N", r, exact)
}

#[test]
fn a_dword_must_be_exactly_four_bytes() {
    assert_eq!(decode(&raw(REG_DWORD, &[1, 0, 0, 0]), true), Ok(RegValue::Dword(1)));
    assert_eq!(decode(&raw(REG_DWORD, &[0xFF; 4]), true), Ok(RegValue::Dword(u32::MAX)));
    // Shorter: can't be read. Longer: restoring 4 bytes would change its data.
    for len in [0usize, 1, 3, 5, 8] {
        let e = decode(&raw(REG_DWORD, &vec![1; len]), true).unwrap_err();
        assert!(e.contains("malformed DWORD"), "{len}: {e}");
        assert!(decode(&raw(REG_DWORD, &vec![1; len]), false).is_err());
    }
}

/// Types Warden can't write back exactly are refused, so a backup never
/// records them and an apply over them changes nothing.
#[test]
fn types_warden_cant_restore_exactly_are_refused() {
    for t in [REG_BINARY, REG_MULTI_SZ, REG_QWORD, REG_NONE, REG_DWORD_BIG_ENDIAN, REG_LINK, REG_RESOURCE_LIST] {
        for exact in [true, false] {
            let e = decode(&raw(t.clone(), &[1, 0, 0, 0, 0, 0, 0, 0]), exact).unwrap_err();
            assert!(e.contains("not modifying"), "{t:?}: {e}");
        }
    }
    // REG_EXPAND_SZ would be restored as REG_SZ: refused for backups, shown
    // as text elsewhere.
    let expand = raw(REG_EXPAND_SZ, &utf16z(r"%SystemRoot%\x"));
    assert!(decode(&expand, true).unwrap_err().contains("expandable string"));
    assert_eq!(decode(&expand, false), Ok(RegValue::Sz(r"%SystemRoot%\x".into())));
}

/// Strings in every odd shape: empty (no bytes at all), missing or doubled
/// terminator, an odd byte count, non-English text, unpaired surrogates.
/// None of them panics.
#[test]
fn odd_strings_decode_without_a_crash() {
    assert_eq!(decode(&raw(REG_SZ, &[]), true), Ok(RegValue::Sz(String::new())));
    assert_eq!(decode(&raw(REG_SZ, &[0, 0]), true), Ok(RegValue::Sz(String::new())));
    assert_eq!(decode(&raw(REG_SZ, &utf16z("Höchstleistung")), true), Ok(RegValue::Sz("Höchstleistung".into())));
    let no_terminator: Vec<u8> = "abc".encode_utf16().flat_map(|w| w.to_le_bytes()).collect();
    assert_eq!(decode(&raw(REG_SZ, &no_terminator), true), Ok(RegValue::Sz("abc".into())));
    let mut doubled = utf16z("abc");
    doubled.extend_from_slice(&[0, 0, 0, 0]);
    assert_eq!(decode(&raw(REG_SZ, &doubled), true), Ok(RegValue::Sz("abc".into())));
    let mut odd = utf16z("ab");
    odd.push(0x41);
    assert!(decode(&raw(REG_SZ, &odd), true).is_ok());
    let surrogate = [0x00u8, 0xD8, 0x41, 0x00];
    assert!(decode(&raw(REG_SZ, &surrogate), true).is_ok());
    assert_eq!(decode(&raw(REG_SZ, &utf16z("日本語")), true), Ok(RegValue::Sz("日本語".into())));
}

// ---------------------------------------------------------------------------
// 2/3/4. Recording, TOCTOU, permissions and partial restores (fake registry)
// ---------------------------------------------------------------------------

/// A read that fails part-way through recording originals records nothing
/// at all for that call, so a later apply records the true originals.
#[test]
fn a_failed_read_while_recording_keeps_the_backup_unchanged() {
    let mut b = Backup::default();
    b.tweaks.insert("game_mode".into(), vec![entry("A", Some(RegValue::Dword(5)))]);
    let before = serde_json::to_string(&b.tweaks).unwrap();
    let mut reads = 0;
    let r = b.record_with("game_mode", &[("HKCU", "P", "A"), ("HKCU", "P", "B"), ("HKCU", "P", "C")], |_, _, n| {
        reads += 1;
        if n == "C" {
            Err("access denied".into())
        } else {
            Ok(Some(RegValue::Dword(9)))
        }
    });
    assert!(r.unwrap_err().contains("access denied"));
    assert_eq!(serde_json::to_string(&b.tweaks).unwrap(), before, "nothing half-recorded");
    assert_eq!(b.tweaks["game_mode"][0].original, Some(RegValue::Dword(5)), "first write wins");
}

/// The value changes between Warden's write and its Revert (another
/// program, or the user): the later value is kept, never overwritten with
/// the original. A value that turned into another type counts as changed.
#[test]
fn a_value_changed_after_warden_is_kept_on_revert() {
    let mut b = Backup::default();
    let mut e1 = entry("A", Some(RegValue::Dword(0)));
    e1.written = Some(RegValue::Dword(1));
    let mut e2 = entry("B", None);
    e2.written = Some(RegValue::Dword(1));
    let mut e3 = entry("C", Some(RegValue::Sz("x".into())));
    e3.written = Some(RegValue::Sz("y".into()));
    b.tweaks.insert("t".into(), vec![e1, e2, e3]);
    let now = |n: &str| match n {
        "A" => Some(RegValue::Dword(1)),       // still Warden's
        "B" => Some(RegValue::Sz("1".into())), // same digits, other type
        _ => None,                             // deleted since
    };
    let changed = b.drop_changed_since_write("t", |_, _, _| true, |_, _, n| Ok(now(n)));
    assert_eq!(changed.len(), 2, "{changed:?}");
    let left: Vec<&str> = b.tweaks["t"].iter().map(|e| e.name.as_str()).collect();
    assert_eq!(left, ["A"]);
    // A value that can't be read is not judged: left for the restore.
    let mut e = entry("D", Some(RegValue::Dword(0)));
    e.written = Some(RegValue::Dword(1));
    b.tweaks.insert("u".into(), vec![e]);
    assert!(b.drop_changed_since_write("u", |_, _, _| true, |_, _, _| Err("denied".into())).is_empty());
    assert!(b.has("u"));
}

/// A restore where writes and deletes are refused (access denied, a key with
/// no access): each failed value stays in the backup for a retry, each done
/// value leaves it, and repeating the restore finishes the job exactly.
#[test]
fn a_partly_refused_restore_keeps_exactly_the_failed_records_for_a_retry() {
    let mut b = Backup::default();
    b.tweaks.insert(
        "t".into(),
        vec![
            entry("A", Some(RegValue::Dword(0))),
            entry("B", None),
            entry("C", Some(RegValue::Sz("orig".into()))),
            entry("D", None),
        ],
    );
    let mut reg: HashMap<String, RegValue> = HashMap::new();
    for n in ["A", "B", "C", "D"] {
        reg.insert(n.into(), RegValue::Dword(1));
    }
    let reg = std::cell::RefCell::new(reg);
    let e = b
        .restore_with(
            "t",
            |_, _, n, v| {
                if n == "C" {
                    return Err("access denied".into());
                }
                reg.borrow_mut().insert(n.into(), v.clone());
                Ok(())
            },
            |_, _, n| {
                if n == "D" {
                    return Err("delete denied".into());
                }
                reg.borrow_mut().remove(n);
                Ok(())
            },
        )
        .unwrap_err();
    assert!(e.contains("access denied") && e.contains("delete denied"), "{e}");
    let left: Vec<&str> = b.tweaks["t"].iter().map(|e| e.name.as_str()).collect();
    assert_eq!(left, ["C", "D"]);
    assert_eq!(b.tweaks["t"][0].original, Some(RegValue::Sz("orig".into())), "original kept intact");
    assert_eq!(reg.borrow().get("A"), Some(&RegValue::Dword(0)));
    assert!(!reg.borrow().contains_key("B"));
    // Retry with access back: done, nothing left, exact values and types.
    b.restore_with(
        "t",
        |_, _, n, v| {
            reg.borrow_mut().insert(n.into(), v.clone());
            Ok(())
        },
        |_, _, n| {
            reg.borrow_mut().remove(n);
            Ok(())
        },
    )
    .unwrap();
    assert!(!b.has("t"));
    assert_eq!(reg.borrow().get("C"), Some(&RegValue::Sz("orig".into())));
    assert!(!reg.borrow().contains_key("D"));
}

/// Records a tampered file adds for other values (a classic way to turn an
/// elevated Revert into an arbitrary registry write) are never written.
#[test]
fn records_for_values_outside_the_change_are_never_written() {
    let mut b = Backup::default();
    let mut evil = entry("Debugger", Some(RegValue::Sz(r"C:\evil.exe".into())));
    evil.root = "HKLM".into();
    evil.path = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\x.exe".into();
    b.tweaks.insert("game_mode".into(), vec![entry("AutoGameModeEnabled", Some(RegValue::Dword(0))), evil]);
    let mut wrote = Vec::new();
    let e = b
        .restore_allowed_with(
            "game_mode",
            |r, p, n| crate::tweaks::restore_target_allowed("game_mode", r, p, n),
            |_, _, n, _| {
                wrote.push(n.to_string());
                Ok(())
            },
            |_, _, _| Ok(()),
        )
        .unwrap_err();
    assert_eq!(wrote, ["AutoGameModeEnabled"]);
    assert!(e.contains("Debugger"), "{e}");
    assert!(b.tweaks["game_mode"].iter().any(|e| e.name == "Debugger"), "kept in the file, untouched");
}
