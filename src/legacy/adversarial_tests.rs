//! Adversarial tests for the older version's records set aside for the clean
//! migration: damaged, non-UTF-8, oversized, locked and newer files are
//! never read as "nothing left to do" and never saved over.

use super::*;

struct Dir(std::path::PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn dir(tag: &str) -> Dir {
    let d = std::env::temp_dir().join(format!("warden-adv-legacy-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn corrupt_copies(dir: &Path) -> usize {
    std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("legacy-backup.corrupt-"))
        .count()
}

/// Invalid UTF-8 inside a record used to be read lossily (and could then be
/// saved back altered); it is now damaged like unparsable JSON: refused,
/// copied aside once, and still counted as holding records.
#[test]
fn a_legacy_file_that_isnt_utf8_is_damaged_and_still_counts() {
    let d = dir("utf8");
    let p = d.0.join(LEGACY_FILE);
    let mut bytes = br#"{"version":1,"note":""#.to_vec();
    bytes.extend_from_slice(&[0xC3, 0x28]);
    bytes.extend_from_slice(br#""}"#);
    std::fs::write(&p, &bytes).unwrap();
    for _ in 0..2 {
        let e = load_legacy(&p).unwrap_err();
        assert!(e.contains("damaged"), "{e}");
    }
    assert_eq!(corrupt_copies(&d.0), 1);
    assert!(legacy_has_records(&p));
    assert_eq!(std::fs::read(&p).unwrap(), bytes);
}

/// Truncated, wrong-typed or deeply nested: damaged, kept, counted.
#[test]
fn damaged_legacy_files_are_kept_and_counted() {
    let d = dir("damaged");
    let p = d.0.join(LEGACY_FILE);
    for text in [
        "{".to_string(),
        r#"{"version":1,"items":"#.to_string(),
        format!("{}{}", "[".repeat(100_000), "]".repeat(100_000)),
    ] {
        std::fs::write(&p, &text).unwrap();
        assert!(load_legacy(&p).is_err());
        assert!(legacy_has_records(&p), "{}", &text[..text.len().min(20)]);
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }
}

/// Oversized, locked or a folder: an error (never "no records"), and the
/// file counts as holding records so nothing it may list is overlooked.
#[test]
fn unreadable_legacy_files_are_errors_and_count() {
    use std::os::windows::fs::OpenOptionsExt;
    let d = dir("unreadable");
    let p = d.0.join(LEGACY_FILE);
    let f = std::fs::File::create(&p).unwrap();
    f.set_len(crate::safe_fs::MAX_DATA_FILE_BYTES + 1).unwrap();
    drop(f);
    assert!(load_legacy(&p).unwrap_err().contains("couldn't read"));
    assert!(legacy_has_records(&p));
    std::fs::write(&p, b"{}").unwrap();
    let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
    assert!(load_legacy(&p).is_err());
    assert!(legacy_has_records(&p));
    drop(held);
    std::fs::remove_file(&p).unwrap();
    std::fs::create_dir(&p).unwrap();
    assert!(load_legacy(&p).is_err());
    assert!(legacy_has_records(&p));
    // Missing: nothing to do.
    std::fs::remove_dir(&p).unwrap();
    assert!(load_legacy(&p).unwrap().is_none());
    assert!(!legacy_has_records(&p));
}

/// A newer Warden's file, with or without a byte-order mark: left alone.
#[test]
fn a_newer_legacy_file_is_left_alone() {
    let d = dir("newer");
    let p = d.0.join(LEGACY_FILE);
    for text in ["{\"version\":99}", "\u{FEFF}{\"version\":99,\"items\":\"new\"}"] {
        std::fs::write(&p, text).unwrap();
        assert!(load_legacy(&p).unwrap_err().contains("newer"));
        assert!(legacy_has_records(&p));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }
    assert_eq!(corrupt_copies(&d.0), 0);
}
