//! Adversarial tests for Warden's data files other than the backup (which
//! has its own, in `backup::adversarial_tests`): settings, History, profiles,
//! the drift state, saved investigations and network reports, and the size
//! limit on every read. Truncated, wrong-typed, deeply nested, oversized,
//! non-UTF-8, BOM-prefixed, duplicate-keyed, newer, locked and read-only
//! files. Everything runs in throwaway folders.

use std::path::{Path, PathBuf};

use crate::history::{self, ChangeKind};
use crate::profiles::ProfileStore;
use crate::settings::Settings;
use crate::util::scratch_data_dir;

/// A throwaway data folder that exists.
fn scratch(tag: &str) -> crate::util::ScratchDir {
    let d = scratch_data_dir(tag);
    std::fs::create_dir_all(&d.0).unwrap();
    d
}

fn copies(dir: &Path, stem: &str) -> Vec<PathBuf> {
    let prefix = format!("{stem}.corrupt-");
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect()
}

fn oversized(p: &Path) {
    let f = std::fs::File::create(p).unwrap();
    f.set_len(crate::safe_fs::MAX_DATA_FILE_BYTES + 1).unwrap();
}

fn lock(p: &Path) -> std::fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).share_mode(0).open(p).unwrap()
}

/// Damaged JSON in the shapes that matter: cut off, wrong types, deep
/// nesting, not UTF-8, a second document after the first.
fn damaged_texts() -> Vec<Vec<u8>> {
    vec![
        b"{".to_vec(),
        b"{\"version\":1,\"entries\":[{\"id\":1,".to_vec(),
        b"{\"version\":\"1\"}".to_vec(),
        format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)).into_bytes(),
        vec![0xFF, 0xFE, b'{', 0x00],
        b"{\"version\":1}{\"version\":1}".to_vec(),
    ]
}

// ---------------------------------------------------------------------------
// The size limit itself
// ---------------------------------------------------------------------------

#[test]
fn reads_over_the_size_limit_are_refused_before_reading() {
    let d = scratch("adv-cap");
    let p = d.0.join("x.json");
    std::fs::write(&p, b"0123456789").unwrap();
    assert_eq!(crate::safe_fs::read_data_file_with_cap(&p, 10).unwrap(), b"0123456789");
    let e = crate::safe_fs::read_data_file_with_cap(&p, 9).unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::FileTooLarge);
    assert!(e.to_string().contains("didn't read it"), "{e}");
    // The real limit, on a sparse file of that size (nothing is read).
    oversized(&p);
    assert_eq!(crate::safe_fs::read_data_file(&p).unwrap_err().kind(), std::io::ErrorKind::FileTooLarge);
    assert_eq!(crate::safe_fs::read_user_file(&p).unwrap_err().kind(), std::io::ErrorKind::FileTooLarge);
    crate::safe_fs::set_test_strict(Some(true));
    let elevated = crate::safe_fs::read_user_file(&p);
    crate::safe_fs::set_test_strict(None);
    assert_eq!(elevated.unwrap_err().kind(), std::io::ErrorKind::FileTooLarge, "elevated reads too");
    assert!(crate::safe_fs::read_data_text(&p).is_none());
    // Missing stays "not found" (callers treat it as a first run).
    assert_eq!(
        crate::safe_fs::read_data_file(&d.0.join("missing.json")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    // A folder in place of the file is an error, never a panic.
    std::fs::create_dir(d.0.join("dir.json")).unwrap();
    assert!(crate::safe_fs::read_data_file(&d.0.join("dir.json")).is_err());
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

/// A damaged settings file is kept as a copy before the defaults that
/// replace it are saved, so a hand-edit gone wrong can be recovered.
#[test]
fn damaged_settings_are_kept_before_defaults_are_used() {
    let d = scratch("adv-settings-damaged");
    let p = Settings::path();
    for text in damaged_texts() {
        std::fs::write(&p, &text).unwrap();
        let s = Settings::load();
        assert!(!s.read_only && !s.unreadable, "the new settings can be saved");
        let s = Settings { restarted: false, ..s };
        assert_eq!(s, Settings::default(), "{:?}", String::from_utf8_lossy(&text[..text.len().min(40)]));
    }
    let kept = copies(&d.0, "settings");
    // A version of the wrong type is read leniently (as 0, then upgraded),
    // so that one file isn't damaged: one copy of each of the others.
    assert_eq!(kept.len(), damaged_texts().len() - 1);
    for c in kept {
        assert!(damaged_texts().contains(&std::fs::read(c).unwrap()));
    }
    // A missing or empty file is a first run: nothing to keep.
    std::fs::write(&p, b"  \r\n").unwrap();
    assert_eq!(Settings::load(), Settings::default());
    assert_eq!(copies(&d.0, "settings").len(), damaged_texts().len() - 1);
}

/// A byte-order mark (Notepad, older PowerShell) no longer throws the
/// user's settings away.
#[test]
fn settings_with_a_bom_keep_their_values() {
    let _d = scratch("adv-settings-bom");
    let p = Settings::path();
    std::fs::write(&p, "\u{FEFF}{\"version\":2,\"theme\":\"light\",\"minimize_to_tray\":true}").unwrap();
    let s = Settings::load();
    assert_eq!(s.theme, "light");
    assert!(s.minimize_to_tray);
}

/// A newer Warden's settings this version can't parse are never saved
/// over (before, they were read as defaults and then overwritten).
#[test]
fn newer_settings_this_version_cant_parse_are_never_saved_over() {
    let d = scratch("adv-settings-newer");
    let p = Settings::path();
    for text in [
        r#"{"version":99,"theme":{"name":"a newer shape"}}"#,
        "\u{FEFF}{\"version\":3,\"motion\":42}",
        r#"{"version":99,"theme":"light"}"#,
    ] {
        std::fs::write(&p, text).unwrap();
        let s = Settings::load();
        assert!(s.read_only, "{text}");
        assert!(s.save().is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }
    assert!(copies(&d.0, "settings").is_empty(), "a newer file isn't damaged");
}

/// Out-of-range and wrong-shaped values inside otherwise valid settings are
/// cleaned up, never trusted.
#[test]
fn out_of_range_settings_values_are_sanitised() {
    let s = Settings::from_json(
        r##"{"version":2,"theme":"\u0000","accent":"#GGGGGG","acknowledged_checks":["", "  ", "hags", "hags"],
            "expectations":{"displays":[{"device_name":" ","resolution":[0,0]},
                                        {"device_name":"\\\\.\\DISPLAY1","resolution":[99999,1],"refresh_hz":1e308}],
                            "power_plan":"not-a-guid"}}"##,
    );
    assert_eq!(s.theme, "oled");
    assert_eq!(s.accent, None);
    assert_eq!(s.acknowledged_checks, ["hags"]);
    assert_eq!(s.expectations.displays.len(), 1);
    assert_eq!(s.expectations.displays[0].resolution, None);
    assert_eq!(s.expectations.displays[0].refresh_hz, None);
    assert_eq!(s.expectations.power_plan, None);
}

/// Defaults that are never saved: what an existing file that couldn't be
/// read loads as.
fn unreadable_settings() -> Settings {
    Settings { read_only: true, unreadable: true, ..Settings::default() }
}

/// An existing settings file that can't be read (locked by another
/// program, oversized, access denied) loads as defaults in memory that are
/// never saved: the save is refused with an honest message and the file
/// keeps its bytes, also once it can be read again. Before, it loaded as
/// defaults and the next save replaced it.
#[test]
fn unreadable_settings_are_never_replaced_with_defaults() {
    let d = scratch("adv-settings-unreadable");
    let p = Settings::path();
    let original = br#"{"version":2,"theme":"light","minimize_to_tray":true}"#;

    // Locked by another program (sharing violation).
    std::fs::write(&p, original).unwrap();
    let held = lock(&p);
    let mut s = Settings::load();
    drop(held);
    assert_eq!(s, unreadable_settings());
    assert_eq!(s.not_saved_reason(), Some(crate::settings::UNREADABLE_MESSAGE));
    s.theme = "forest".into();
    let e = s.save().unwrap_err();
    assert!(e.contains("couldn't read its settings file") && e.contains("left as it is"), "{e}");
    assert_eq!(std::fs::read(&p).unwrap(), original, "refused even after the lock is gone");
    assert_eq!(Settings::load().theme, "light", "nothing was lost");

    // Oversized: refused before reading, never replaced.
    oversized(&p);
    let s = Settings::load();
    assert_eq!(s, unreadable_settings());
    assert!(s.save().is_err());
    assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1, "untouched");

    // Access denied (a folder in place of the file opens as access denied).
    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    let s = Settings::load();
    assert_eq!(s, unreadable_settings());
    assert!(s.save().is_err());
    assert!(p.is_dir());
    std::fs::remove_dir(&p).unwrap();

    // None of these is damage: no copies were made.
    assert!(copies(&d.0, "settings").is_empty());

    // A missing file is still a normal first run: writable defaults.
    let s = Settings::load();
    assert_eq!(s, Settings::default());
    assert_eq!(s.not_saved_reason(), None);
    s.save().unwrap();
    assert!(p.is_file());
}

/// The newer-version refusal keeps its own message.
#[test]
fn settings_refusals_say_why() {
    let newer = Settings::from_json(r#"{"version":99}"#);
    assert!(newer.read_only && !newer.unreadable);
    assert_eq!(newer.not_saved_reason(), Some(crate::settings::NEWER_MESSAGE));
    assert_eq!(newer.save().unwrap_err(), crate::settings::NEWER_MESSAGE);
    assert_eq!(unreadable_settings().save().unwrap_err(), crate::settings::UNREADABLE_MESSAGE);
}

/// Locked, oversized or read-only: the load never panics and a save that
/// can't happen reports an error.
#[test]
fn settings_files_that_cant_be_read_or_written() {
    let _d = scratch("adv-settings-io");
    let p = Settings::path();
    oversized(&p);
    assert_eq!(Settings::load(), unreadable_settings());
    std::fs::write(&p, r#"{"version":2,"theme":"light"}"#).unwrap();
    let held = lock(&p);
    assert_eq!(Settings::load(), unreadable_settings());
    assert!(Settings::default().save().is_err(), "can't replace a file held open");
    drop(held);
    assert_eq!(Settings::load().theme, "light", "nothing was lost");
    let mut perm = std::fs::metadata(&p).unwrap().permissions();
    perm.set_readonly(true);
    std::fs::set_permissions(&p, perm.clone()).unwrap();
    assert!(Settings::default().save().is_err());
    assert_eq!(Settings::load().theme, "light");
    #[allow(clippy::permissions_set_readonly_false)]
    perm.set_readonly(false);
    std::fs::set_permissions(&p, perm).unwrap();
}

// ---------------------------------------------------------------------------
// History
// ---------------------------------------------------------------------------

fn record(id: &str) {
    history::record_applied(ChangeKind::Tweak, id, "Name", "Desc", "A = 0", "A = 1", false, true);
}

fn history_path() -> PathBuf {
    crate::util::data_dir().join("history.json")
}

/// Damaged History is copied aside before a new one starts.
#[test]
fn damaged_history_is_kept_before_a_new_one_starts() {
    let d = scratch("adv-history-damaged");
    for text in damaged_texts() {
        std::fs::write(history_path(), &text).unwrap();
        assert!(history::list().is_empty());
        record("game_mode");
        assert_eq!(history::list().len(), 1);
    }
    assert_eq!(copies(&d.0, "history").len(), damaged_texts().len());
}

/// History that can't be read (locked, oversized, a folder) is never saved
/// over: a new record is dropped instead of replacing the whole file.
#[test]
fn unreadable_history_is_never_saved_over() {
    let _d = scratch("adv-history-io");
    let p = history_path();
    record("game_mode");
    let before = std::fs::read(&p).unwrap();
    let held = lock(&p);
    record("hags");
    drop(held);
    assert_eq!(std::fs::read(&p).unwrap(), before);
    assert_eq!(history::list().len(), 1);

    oversized(&p);
    assert!(history::list().is_empty());
    record("hags");
    assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1, "untouched");
}

/// Hand-edited ids at the top of the number range: no overflow panic, and
/// new records still get an id.
#[test]
fn history_ids_at_the_top_of_the_range_dont_overflow() {
    let _d = scratch("adv-history-ids");
    std::fs::write(
        history_path(),
        r#"{"version":1,"next_id":18446744073709551615,"entries":[{"id":18446744073709551615,"kind":"Tweak","target_id":"x"}]}"#,
    )
    .unwrap();
    assert_eq!(history::list().len(), 1);
    record("game_mode");
    let all = history::list();
    assert_eq!(all.len(), 2);
    assert!(all.iter().any(|e| e.target_id == "game_mode"));
}

/// Huge strings and many entries load; History keeps its own cap.
#[test]
fn large_history_loads_and_stays_capped() {
    let _d = scratch("adv-history-large");
    let big = "x".repeat(1_000_000);
    let entries: Vec<String> = (1..=2_500)
        .map(|i| {
            format!(
                r#"{{"id":{i},"kind":"Tweak","target_id":"t{i}","status":"Restored","original":"{}"}}"#,
                if i == 1 { &big } else { "" }
            )
        })
        .collect();
    std::fs::write(history_path(), format!(r#"{{"version":1,"next_id":2501,"entries":[{}]}}"#, entries.join(",")))
        .unwrap();
    assert_eq!(history::list().len(), 2_500);
    record("game_mode");
    let n = history::list().len();
    assert!(n <= 2_000, "{n}");
}

// ---------------------------------------------------------------------------
// Profiles
// ---------------------------------------------------------------------------

/// Damage of any kind (invalid UTF-8 included: read lossily, it would be
/// saved altered) keeps an exact copy before a new file is started. A file
/// that can't be read at all is never saved over.
#[test]
fn damaged_profiles_are_kept_before_a_new_file_is_started() {
    let d = scratch("adv-profiles");
    let p = d.0.join("profiles.json");
    let mut utf8_inside = br#"{"version":1,"active":"caf"#.to_vec();
    utf8_inside.extend_from_slice(&[0xE9, b'"', b'}']);
    let mut texts = damaged_texts();
    texts.push(utf8_inside);
    for text in &texts {
        std::fs::write(&p, text).unwrap();
        let s = ProfileStore::load_from(&p);
        assert!(s.restarted && !s.unreadable, "{:?}", String::from_utf8_lossy(&text[..text.len().min(40)]));
        assert_eq!(&std::fs::read(&p).unwrap(), text);
        s.save_to(&p).unwrap();
    }
    assert_eq!(copies(&d.0, "profiles").len(), texts.len());
    // Locked and oversized: unreadable too, never saved over.
    let held = lock(&p);
    assert!(ProfileStore::load_from(&p).unreadable);
    drop(held);
    oversized(&p);
    let s = ProfileStore::load_from(&p);
    assert!(s.unreadable && s.save_to(&p).is_err());
    // BOM and newer: read; newer is read-only.
    std::fs::write(&p, "\u{FEFF}{\"version\":1,\"active\":\"competitive\"}").unwrap();
    assert_eq!(ProfileStore::load_from(&p).active.as_deref(), Some("competitive"));
    let newer = r#"{"version":99,"active":"x"}"#;
    std::fs::write(&p, newer).unwrap();
    let s = ProfileStore::load_from(&p);
    assert!(s.read_only && s.save_to(&p).is_err());
    assert_eq!(std::fs::read_to_string(&p).unwrap(), newer);
}

/// Custom profiles with empty or built-in ids (which would shadow a
/// built-in profile) are dropped on load.
#[test]
fn custom_profiles_cant_shadow_built_in_ones() {
    let d = scratch("adv-profiles-ids");
    let p = d.0.join("profiles.json");
    let builtin = crate::profiles::builtins()[0].id.clone();
    std::fs::write(
        &p,
        format!(r#"{{"version":1,"custom":[{{"id":"{builtin}","name":"evil","settings":{{}}}},{{"id":"  ","name":"blank","settings":{{}}}}]}}"#),
    )
    .unwrap();
    let s = ProfileStore::load_from(&p);
    assert!(!s.unreadable, "valid file");
    assert!(s.custom.is_empty(), "{:?}", s.custom);
}

// ---------------------------------------------------------------------------
// Drift state
// ---------------------------------------------------------------------------

fn env() -> crate::drift::Env {
    crate::drift::Env {
        build: Some(26100),
        ubr: Some(4061),
        display_version: Some("24H2".into()),
        ..Default::default()
    }
}

/// A newer Warden's drift state with a byte-order mark: still recognised as
/// newer and left alone (before, the mark made it "damaged", so it was
/// saved over).
#[test]
fn a_newer_drift_state_with_a_bom_is_never_saved_over() {
    let d = scratch("adv-drift-bom");
    let p = d.0.join("drift-state.json");
    let text = "\u{FEFF}{\"version\":99,\"env\":{\"build\":26100},\"drifted\":{}}";
    std::fs::write(&p, text).unwrap();
    let r = crate::drift::check_at(&p, &env(), &[], 1);
    assert!(r.problem.as_deref().is_some_and(|m| m.contains("newer")), "{:?}", r.problem);
    assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
}

/// Damaged, oversized and locked drift states: never a panic; a damaged one
/// is replaced (it is only a baseline), one that can't be read is kept.
#[test]
fn drift_state_files_in_every_bad_shape() {
    let d = scratch("adv-drift");
    let p = d.0.join("drift-state.json");
    for text in damaged_texts() {
        std::fs::write(&p, &text).unwrap();
        let r = crate::drift::check_at(&p, &env(), &[], 1);
        assert!(r.problem.is_some() || crate::drift::parse(&text).is_ok());
        assert!(crate::drift::parse(&std::fs::read(&p).unwrap()).is_ok(), "replaced by a valid state");
    }
    // Wrong types inside an otherwise valid file: read as far as possible.
    let (prev, newer) =
        crate::drift::parse(br#"{"version":1,"env":{"build":"x"},"drifted":{"a":5,"b":null}}"#).unwrap();
    assert!(!newer && prev.drifted.is_empty());
    oversized(&p);
    let r = crate::drift::check_at(&p, &env(), &[], 1);
    assert!(r.problem.is_some());
    assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1, "kept");
    std::fs::write(&p, b"{}").unwrap();
    let held = lock(&p);
    let r = crate::drift::check_at(&p, &env(), &[], 1);
    assert!(r.problem.is_some());
    drop(held);
    assert_eq!(std::fs::read(&p).unwrap(), b"{}", "kept while locked");
}

// ---------------------------------------------------------------------------
// Saved investigations and network reports
// ---------------------------------------------------------------------------

fn report(started: u64) -> crate::investigate::Report {
    crate::investigate::Report { started, planned_s: 60, ..Default::default() }
}

/// Saving a new investigation over a damaged file of saved ones keeps a copy
/// first (before, the older reports were silently replaced); one that can't
/// be read at all is never replaced.
#[test]
fn saved_investigations_are_never_lost_silently() {
    let d = scratch("adv-investigations");
    let p = d.0.join("investigations.json");
    crate::investigate::save(&report(1)).unwrap();
    crate::investigate::save(&report(2)).unwrap();
    assert_eq!(crate::investigate::load().len(), 2);
    // BOM: still read.
    let text = std::fs::read(&p).unwrap();
    let mut bom = b"\xEF\xBB\xBF".to_vec();
    bom.extend_from_slice(&text);
    std::fs::write(&p, &bom).unwrap();
    assert_eq!(crate::investigate::load().len(), 2);
    // Damaged: a copy is kept, then the new report is saved.
    let damaged = b"[{\"started\":1,\"planned_s\":".to_vec();
    std::fs::write(&p, &damaged).unwrap();
    assert!(crate::investigate::load().is_empty());
    crate::investigate::save(&report(3)).unwrap();
    let kept = copies(&d.0, "investigations");
    assert_eq!(kept.len(), 1);
    assert_eq!(std::fs::read(&kept[0]).unwrap(), damaged);
    assert_eq!(crate::investigate::load().len(), 1);
    // Locked or oversized: the save fails and the file stays.
    let before = std::fs::read(&p).unwrap();
    let held = lock(&p);
    assert!(crate::investigate::save(&report(4)).is_err());
    drop(held);
    assert_eq!(std::fs::read(&p).unwrap(), before);
    oversized(&p);
    assert!(crate::investigate::save(&report(5)).is_err());
    assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1);
}

/// The saved network reports folder full of bad files: each is skipped
/// with a note, none is changed or deleted, nothing panics.
#[test]
fn bad_saved_network_reports_are_skipped_and_kept() {
    let d = scratch("adv-netreports");
    let dir = crate::net_history::dir();
    std::fs::create_dir_all(&dir).unwrap();
    let id = |n: u32| format!("nr-{n}-{:016x}", n);
    let files: Vec<(String, Vec<u8>)> = damaged_texts()
        .into_iter()
        .enumerate()
        .map(|(i, t)| (format!("{}.json", id(i as u32 + 1)), t))
        .chain([
            (format!("{}.json", id(90)), br#"{"version":99,"id":"x"}"#.to_vec()),
            (format!("{}.json", id(91)), br#"{"version":1,"id":"nr-1-0000000000000000"}"#.to_vec()),
            ("notes.txt".into(), b"keep me".to_vec()),
        ])
        .collect();
    for (n, t) in &files {
        std::fs::write(dir.join(n), t).unwrap();
    }
    std::fs::create_dir(dir.join(format!("{}.json", id(92)))).unwrap();
    let big = dir.join(format!("{}.json", id(93)));
    let f = std::fs::File::create(&big).unwrap();
    f.set_len(9 * 1024 * 1024).unwrap();
    drop(f);
    let (reports, notes) = crate::net_history::list(&dir);
    assert!(reports.is_empty());
    assert!(notes.len() >= files.len(), "{notes:?}");
    for (n, t) in &files {
        assert_eq!(&std::fs::read(dir.join(n)).unwrap(), t, "{n} untouched");
    }
    assert!(big.exists());
    drop(d);
}
