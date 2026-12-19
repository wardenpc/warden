//! Warden's install folder (audit A3). `warden.exe` runs as administrator from
//! there (the helper, A2; the uninstaller's options), so no other account may
//! be able to change, replace or add files in it, or rename any folder above
//! it. Program Files already works that way; a custom folder such as
//! `D:\Warden` doesn't (new folders on most drives let every user modify
//! them).
//!
//! Lock first: before setup writes a file, the folder is created with an
//! administrators-only access list (setup's files inherit it), or, if it
//! exists, it must already pass [`verify`] (an earlier, locked install).
//! Permissions are never changed on an existing folder or file: another
//! account could already hold it open with rights that survive the change
//! (independent review A3-1..3).

use super::{check_chain, check_security, create_with_sddl, WRITE_RIGHTS};
use crate::safe_fs::{self, REPARSE};
use std::path::Path;

/// Command-line options. Setup runs them elevated, from its own temporary
/// copy of warden.exe, never from the install folder.
/// `<flag> <folder> <result file>`; exit 0 = fine, 1 = refused (reason in the file).
pub const FLAG_CHECK: &str = "--check-install-dir";
pub const FLAG_PREPARE: &str = "--prepare-install-dir";
pub const FLAG_VERIFY: &str = "--verify-install-dir";

/// The install folder's permissions: owner Administrators; no inherited
/// entries; SYSTEM and Administrators full control, everyone else read and
/// run; all inherited by setup's files.
const DIR_SDDL: &str = super::DIR_SDDL;

/// Files setup puts in the folder: the app, the readme and Inno Setup's
/// uninstaller files (unins000.exe/.dat/.msg, numbered 000-999).
fn allowed_entry(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    if n == "warden.exe" || n == "readme.txt" {
        return true;
    }
    n.len() == 12
        && n.starts_with("unins")
        && n.as_bytes()[5..8].iter().all(u8::is_ascii_digit)
        && matches!(&n[8..], ".exe" | ".dat" | ".msg")
}

/// Warden's protected copy of Intel's PresentMon (0.9 auto-benchmarking),
/// `<install folder>\presentmon`, written only by the administrator helper.
pub const PRESENTMON_DIR: &str = "presentmon";

/// The PresentMon subfolder: a real folder (not a link or junction) that only
/// SYSTEM and Administrators can change, holding only the helper's copy (and
/// its temporary name while being written), each an ordinary file with one
/// name that only they can change. The helper checks the exact permissions
/// and the file's fingerprint itself before every start; this is the install
/// folder's own rule, so a folder others can change is never trusted.
fn check_presentmon_dir(dir: &Path) -> Result<(), String> {
    let lock =
        safe_fs::lock_dir(dir).map_err(|e| e.to_string())?.ok_or_else(|| format!("{} disappeared", dir.display()))?;
    check_security(&lock, WRITE_RIGHTS).map_err(|r| format!("{}: {r}", dir.display()))?;
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        let name = p.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if name != "presentmon-x64.exe" && name != "presentmon-x64.exe.tmp" {
            return Err(format!("{} holds {name}, which isn't Warden's", dir.display()));
        }
        let f = safe_fs::open_no_follow(&p, 0x0002_0000 | 0x0080, 0x7) // READ_CONTROL | FILE_READ_ATTRIBUTES
            .map_err(|e| format!("{} couldn't be checked: {e}", p.display()))?
            .ok_or_else(|| format!("{} disappeared", p.display()))?;
        let i = safe_fs::info(f.0).map_err(|e| e.to_string())?;
        if i.attrs & (REPARSE | safe_fs::DIRECTORY) != 0 || i.links > 1 {
            return Err(format!("{} isn't a plain file", p.display()));
        }
        check_security(&f, WRITE_RIGHTS).map_err(|r| format!("{}: {r}", p.display()))?;
    }
    Ok(())
}

/// A local fixed drive: not a network share (its "Administrators" are the
/// server's) or a removable drive (editable on another PC).
fn on_local_fixed_drive(dir: &Path) -> Result<(), String> {
    use std::path::{Component, Prefix};
    let refused = || {
        format!(
            "{} isn't on one of this PC's own fixed drives. Choose a folder on one, such as C:\\Warden.",
            dir.display()
        )
    };
    let Some(Component::Prefix(p)) = dir.components().next() else { return Err(refused()) };
    let letter = match p.kind() {
        Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l as char,
        _ => return Err(refused()),
    };
    let root: Vec<u16> = format!("{letter}:\\").encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: NUL-terminated string.
    let t = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
    if t != 3 {
        return Err(refused()); // DRIVE_FIXED
    }
    // Audit A3-01: a subst letter is a folder elsewhere, so "the folders
    // above" would stop at a root that isn't one.
    if is_subst_target(&dos_device(letter).ok_or_else(refused)?) {
        return Err(format!(
            "{letter}: is another folder shown as a drive (subst), so the folders above it can't be checked. Choose \
             a folder on the drive itself, such as C:\\Warden."
        ));
    }
    Ok(())
}

/// What a drive letter stands for, e.g. "\Device\HarddiskVolume3", or
/// "\??\C:\Games" for a subst letter. None if it can't be read.
fn dos_device(letter: char) -> Option<String> {
    let name: Vec<u16> = format!("{letter}:").encode_utf16().chain(std::iter::once(0)).collect();
    let mut buf = vec![0u16; 1024];
    // SAFETY: NUL-terminated name; the buffer length is passed.
    let n = unsafe {
        windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW(name.as_ptr(), buf.as_mut_ptr(), buf.len() as u32)
    };
    if n == 0 {
        return None;
    }
    let first = buf.split(|c| *c == 0).next().unwrap_or_default();
    Some(String::from_utf16_lossy(first))
}

/// Pure (tested): a subst mapping points at a path ("\??\C:\..."), a real
/// volume at a device ("\Device\...").
fn is_subst_target(target: &str) -> bool {
    !target.starts_with(r"\Device\")
}

/// Before installing (read-only): may Warden be installed at `dir`?
pub fn check(dir: &Path) -> Result<(), String> {
    if !dir.is_absolute() {
        return Err(format!("{} isn't a full folder path.", dir.display()));
    }
    on_local_fixed_drive(dir)?;
    if !dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("Warden")) {
        return Err(format!(
            "Install Warden in a folder named Warden (for example {}\\Warden), so that setup never changes the \
             permissions of a folder holding other files.",
            dir.display()
        ));
    }
    // The folder above must exist: one setup created on the way would get the
    // drive's defaults, which on most drives let any user rename it.
    let parent = dir.parent().filter(|p| p.is_dir()).ok_or_else(|| {
        format!(
            "The folder {} would go in doesn't exist. Choose a folder named Warden inside an existing folder, for \
             example C:\\Warden or Program Files.",
            dir.display()
        )
    })?;
    check_chain(parent, false).map_err(|r| {
        format!(
            "Other accounts on this PC could rename or replace the folder Warden would be installed in ({r}). Choose \
             Program Files, or a folder on a drive only administrators can change."
        )
    })?;
    match safe_fs::open_no_follow(dir, 0x0080, 0x7) {
        Ok(None) => Ok(()), // setup creates it, locked
        Ok(Some(_)) => verify(dir).map_err(|r| {
            format!(
                "{} already exists and other accounts could change it ({r}). Uninstall the earlier Warden (or delete \
                 the folder), then install again, or choose another folder.",
                dir.display()
            )
        }),
        Err(e) => Err(format!("{} couldn't be checked: {e}", dir.display())),
    }
}

/// Just before setup copies files: create the folder locked (or confirm an
/// existing one already is).
pub fn prepare(dir: &Path) -> Result<(), String> {
    check(dir)?;
    if safe_fs::open_no_follow(dir, 0x0080, 0x7).map_err(|e| e.to_string())?.is_none() {
        create_with_sddl(dir, DIR_SDDL, true)?;
    }
    verify(dir)
}

/// Is the folder Warden runs from safe to run as administrator? It's a real
/// folder; no folder above can be renamed or replaced by another account; it
/// holds only setup's own files, none a link or a hard link to a file
/// elsewhere, plus at most the protected PresentMon subfolder
/// ([`PRESENTMON_DIR`]); and only SYSTEM, Administrators (or TrustedInstaller)
/// can change the folder or anything in it.
pub fn verify(dir: &Path) -> Result<(), String> {
    on_local_fixed_drive(dir)?;
    let lock =
        safe_fs::lock_dir(dir).map_err(|e| e.to_string())?.ok_or_else(|| format!("{} doesn't exist", dir.display()))?;
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        check_chain(parent, false)?;
    }
    check_security(&lock, WRITE_RIGHTS).map_err(|r| format!("{}: {r}", dir.display()))?;
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let p = e.map_err(|e| e.to_string())?.path();
        let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if name.eq_ignore_ascii_case(PRESENTMON_DIR) {
            check_presentmon_dir(&p)?;
            continue;
        }
        if !allowed_entry(&name) {
            return Err(format!("{} holds {name}, which isn't Warden's", dir.display()));
        }
        let f = safe_fs::open_no_follow(&p, 0x0002_0000 | 0x0080, 0x7) // READ_CONTROL | FILE_READ_ATTRIBUTES
            .map_err(|e| format!("{} couldn't be checked: {e}", p.display()))?
            .ok_or_else(|| format!("{} disappeared", p.display()))?;
        let i = safe_fs::info(f.0).map_err(|e| e.to_string())?;
        if i.attrs & (REPARSE | safe_fs::DIRECTORY) != 0 {
            return Err(format!("{} isn't a plain file", p.display()));
        }
        if i.links > 1 {
            return Err(format!("{} is also linked from another place", p.display()));
        }
        check_security(&f, WRITE_RIGHTS).map_err(|r| format!("{}: {r}", p.display()))?;
    }
    Ok(())
}

/// Before starting the administrator helper: is this warden.exe's folder
/// safe? If not, the helper isn't started. (Advisory: it keeps a genuine
/// Warden from asking for elevation from an unsafe folder; it can't stop a
/// warden.exe that was already replaced.)
pub fn helper_location_ok(exe: &Path) -> Result<(), String> {
    let dir = exe.parent().ok_or("Warden's folder couldn't be found.")?;
    verify(dir).map_err(|r| {
        format!(
            "Warden won't ask for administrator permission from {}: other accounts on this PC could change what \
             runs there ({r}). Uninstall Warden, then install it again in Program Files.",
            dir.display()
        )
    })
}

/// `warden.exe <flag> <folder> <result file>`. Exit 0 if fine; otherwise 1,
/// with the reason written to the result file (in setup's own temporary
/// folder, which other accounts can't write to).
pub fn run_cli(args: &[String]) -> Option<i32> {
    let flag = args.get(1)?.as_str();
    let run: fn(&Path) -> Result<(), String> = match flag {
        FLAG_CHECK => check,
        FLAG_PREPARE => prepare,
        FLAG_VERIFY => verify,
        _ => return None,
    };
    let r = match (args.get(2), args.get(3), args.len()) {
        (Some(d), Some(_), 4) => run(Path::new(d)),
        _ => Err("internal error: expected a folder and a result file".into()),
    };
    if let (Some(out), Err(reason)) = (args.get(3), &r) {
        let _ = safe_fs::replace_file(Path::new(out), reason.as_bytes());
    }
    Some(if r.is_ok() { 0 } else { 1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_setups_own_files_are_allowed() {
        for n in ["warden.exe", "WARDEN.EXE", "README.txt", "unins000.exe", "unins000.dat", "unins012.msg"] {
            assert!(allowed_entry(n), "{n}");
        }
        for n in ["version.dll", "warden.exe.local", "unins0000.exe", "uninsabc.exe", "unins000.dll", "desktop.ini"] {
            assert!(!allowed_entry(n), "{n}");
        }
    }

    #[test]
    fn subst_letters_are_told_apart_from_volumes() {
        assert!(!is_subst_target(r"\Device\HarddiskVolume3"));
        assert!(is_subst_target(r"\??\C:\Users\someone\Games"));
        assert!(is_subst_target(""), "unknown counts as not a volume");
        // This test machine's system drive is a real volume.
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let letter = sys.chars().next().unwrap();
        assert!(!is_subst_target(&dos_device(letter).expect("system drive")), "{letter}:");
    }

    /// A3-01 for real, in Windows Sandbox: a subst letter for a folder is
    /// refused as an install location.
    #[test]
    #[ignore = "creates a subst drive letter; run in Windows Sandbox"]
    fn e2e_subst_drive_is_refused() {
        let target = std::env::temp_dir().join("warden-subst-a3");
        std::fs::create_dir_all(&target).unwrap();
        let letter = (b'P'..=b'Y').map(char::from).find(|l| dos_device(*l).is_none()).expect("a free letter");
        let ok = std::process::Command::new("subst").arg(format!("{letter}:")).arg(&target).status().unwrap();
        assert!(ok.success());
        let e = check(Path::new(&format!(r"{letter}:\Warden"))).unwrap_err();
        let _ = std::process::Command::new("subst").arg(format!("{letter}:")).arg("/d").status();
        assert!(e.contains("subst"), "{e}");
    }

    #[test]
    fn name_drive_and_parent_rules() {
        let base = std::env::temp_dir();
        assert!(check(&base.join("Games")).unwrap_err().contains("named Warden"));
        assert!(check(Path::new("Warden")).is_err(), "relative");
        for p in [r"\\server\share\Warden", r"\\?\UNC\server\share\Warden", r"\\.\pipe\Warden"] {
            assert!(check(Path::new(p)).unwrap_err().contains("fixed drives"), "{p}");
        }
        let e = check(Path::new(r"C:\no-such-folder-for-warden-a3\Warden")).unwrap_err();
        assert!(e.contains("doesn't exist"), "{e}");
    }

    /// Folders made by an ordinary account, or holding anything but setup's
    /// files, are never trusted, and are never re-locked (read-only check).
    #[test]
    fn a_user_made_folder_is_refused_and_never_relocked() {
        let base = std::env::temp_dir().join(format!("warden-a3v-{}", std::process::id()));
        let w = base.join("Warden");
        std::fs::create_dir_all(&w).unwrap();
        std::fs::write(w.join("warden.exe"), b"x").unwrap();
        assert!(verify(&w).is_err());
        assert!(helper_location_ok(&w.join("warden.exe")).unwrap_err().contains("install it again"));
        // The whole access list, not just the read-only bit (audit T-09).
        let sddl = super::super::tests::dacl_sddl;
        let (dir_before, file_before) = (sddl(&w), sddl(&w.join("warden.exe")));
        assert!(prepare(&w).is_err(), "an existing, unlocked folder is refused, not re-locked");
        assert_eq!(sddl(&w), dir_before, "the folder's permissions changed");
        assert_eq!(sddl(&w.join("warden.exe")), file_before, "the file's permissions changed");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Sandbox only (administrator; writes `C:\WardenT4`). Inside a correctly
    /// locked folder, each per-file rule of [`verify`] is what refuses
    /// (audit T-04): a file other accounts can change, a folder in place of a
    /// file, and a junction as the install folder itself.
    #[test]
    #[ignore]
    fn e2e_verify_refuses_each_unsafe_entry() {
        let run = |args: &[&str]| {
            let o = std::process::Command::new(crate::util::tool_path("cmd.exe")).args(args).output().unwrap();
            assert!(o.status.success(), "{args:?}: {}", String::from_utf8_lossy(&o.stderr));
        };
        let base = Path::new(r"C:\WardenT4");
        let _ = std::fs::remove_dir_all(base);
        create_with_sddl(base, DIR_SDDL, true).unwrap();
        let w = base.join("Warden");
        create_with_sddl(&w, DIR_SDDL, true).unwrap();
        let exe = w.join("warden.exe");
        std::fs::write(&exe, b"x").unwrap();
        verify(&w).expect("a locked folder holding setup's file passes");

        run(&["/C", "icacls", exe.to_str().unwrap(), "/grant", "*S-1-5-32-545:(M)"]);
        let e = verify(&w).unwrap_err();
        assert!(e.contains("warden.exe") && e.contains("can change"), "loosened file: {e}");
        std::fs::remove_file(&exe).unwrap();

        std::fs::create_dir(&exe).unwrap();
        let e = verify(&w).unwrap_err();
        assert!(e.contains("isn't a plain file"), "folder named warden.exe: {e}");
        std::fs::remove_dir(&exe).unwrap();
        verify(&w).expect("clean again");

        let real = base.join("Real");
        std::fs::rename(&w, &real).unwrap();
        run(&["/C", "mklink", "/J", w.to_str().unwrap(), real.to_str().unwrap()]);
        assert!(verify(&w).is_err(), "a junction as the install folder");
        std::fs::remove_dir(&w).unwrap();
        let _ = std::fs::remove_dir_all(base);
        println!("E2E PASS verify refuses each unsafe entry");
    }

    /// Program Files, as Windows ships it, passes the chain check (read-only).
    #[test]
    fn program_files_passes() {
        let pf = std::env::var_os("ProgramFiles").map(std::path::PathBuf::from).unwrap();
        check_chain(&pf, false).unwrap();
        on_local_fixed_drive(&pf).unwrap();
    }

    #[test]
    fn setup_locks_first_and_runs_checks_from_its_own_copy() {
        let iss = include_str!("../../installer/warden.iss");
        for f in [FLAG_CHECK, FLAG_PREPARE, FLAG_VERIFY] {
            assert!(iss.contains(&format!("'{f}'")), "setup runs {f}");
        }
        assert!(iss.contains("function PrepareToInstall"), "the folder is created locked before files are copied");
        assert!(iss.contains("CurPageID = wpSelectDir"), "the folder page is checked");
        assert!(!iss.contains("{app}\\warden.exe'), '--"), "no installer option runs warden.exe from {{app}}");
        let verify_at = iss.find(&format!("'{FLAG_VERIFY}'")).unwrap();
        let init = iss.find("'--init-store'").unwrap();
        assert!(verify_at < init, "verify before anything else runs elevated");
    }

    #[test]
    fn cli_needs_a_folder_and_a_result_file() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_cli(&a(&["warden.exe"])), None);
        assert_eq!(run_cli(&a(&["warden.exe", "--revert-all"])), None);
        assert_eq!(run_cli(&a(&["warden.exe", FLAG_CHECK])), Some(1));
        assert_eq!(run_cli(&a(&["warden.exe", FLAG_CHECK, "C:\\x\\Warden"])), Some(1));
        let out = std::env::temp_dir().join(format!("warden-a3-cli-{}.txt", std::process::id()));
        assert_eq!(run_cli(&a(&["warden.exe", FLAG_CHECK, "C:\\Games", out.to_str().unwrap()])), Some(1));
        assert!(std::fs::read_to_string(&out).unwrap().contains("named Warden"));
        let _ = std::fs::remove_file(&out);
    }
}
