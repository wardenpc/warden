//! Protected store tests. Everything here runs on throwaway folders under
//! %TEMP%, or only *reads* the security of real system folders
//! (System32, ProgramData, the drive root). Nothing writes to ProgramData.

use super::*;
use windows_sys::Win32::Foundation::HANDLE;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        set_test_dir(None);
        set_test_elevated(None);
        // Folders made with Warden's access list deny this (unelevated) process
        // deletes; as their owner it may reset the list first.
        let _ = std::process::Command::new(crate::util::tool_path("icacls.exe"))
            .arg(&self.0)
            .args(["/reset", "/T", "/C", "/Q"])
            .output();
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Scratch {
    let d = std::env::temp_dir().join(format!("warden-protected-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Scratch(d)
}

fn junction(link: &Path, target: &Path) {
    let out = std::process::Command::new(crate::util::tool_path("cmd.exe"))
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .output()
        .unwrap();
    assert!(out.status.success(), "mklink /J failed");
}

const PRODUCTION_ACL_WITHOUT_OWNER: &str = "D:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)";

// ---------------------------------------------------------------------------
// The trust checks, on real folders
// ---------------------------------------------------------------------------

/// Windows' own folders are owned by TrustedInstaller and writable only
/// by SYSTEM, Administrators and TrustedInstaller: trusted, and so is the
/// chain of folders above them.
#[test]
fn a_real_system_folder_is_trusted() {
    let sys = crate::util::system_dir();
    assert_eq!(check_dir_with(&sys, false), Trust::Trusted, "{}", sys.display());
}

/// ProgramData itself lets every user create folders: not trusted as a
/// store. This is why Warden never trusts a ProgramData\Warden it didn't
/// create.
#[test]
fn user_writable_folders_are_not_trusted() {
    let pd = program_data();
    assert!(matches!(check_dir_with(&pd, false), Trust::Untrusted(_)), "{}", pd.display());
    let tmp = std::env::temp_dir();
    assert!(matches!(check_dir_with(&tmp, false), Trust::Untrusted(_)));
}

/// The real folders above the production store (ProgramData and the drive
/// root, read only) meet the rules for folders above it: no other account
/// may delete, rename or take control of them. A user's temp folder doesn't.
#[test]
fn the_real_folders_above_the_store_pass_and_user_folders_dont() {
    let pd = program_data();
    check_chain(&pd, false).unwrap_or_else(|r| panic!("{}: {r}", pd.display()));
    assert!(check_chain(&std::env::temp_dir(), false).is_err());
}

#[test]
fn missing_folder_is_missing() {
    let s = scratch("missing");
    assert_eq!(check_dir_with(&s.0.join("nope"), false), Trust::Missing);
}

/// The attack this store must resist: another program creates the folder
/// first (owned by that user), even copying Warden's access list. Warden
/// rejects it on the owner, because an owner can always change the list.
#[test]
fn a_folder_squatted_by_a_user_is_rejected_even_with_the_right_access_list() {
    let s = scratch("squat");
    let d = s.0.join("Warden");
    create_with_sddl(&d, PRODUCTION_ACL_WITHOUT_OWNER, true).unwrap();
    let mut owner: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut dacl: *mut windows_sys::Win32::Security::ACL = std::ptr::null_mut();
    let _sd = named_sd(&d, &mut owner, &mut dacl);
    match check_owner_and_dacl(owner, dacl, WRITE_RIGHTS) {
        Err(r) if !crate::util::is_admin() => assert!(r.contains("owned"), "{r}"),
        // Elevated test runs create it owned by Administrators: trusted.
        r => assert!(crate::util::is_admin(), "{r:?}"),
    }
}

/// The access list denies ordinary (unelevated) processes any write: with
/// it in place, this test process can't add a file or folder, even as the
/// folder's creator.
#[test]
fn the_access_list_blocks_unelevated_writes() {
    let s = scratch("acl");
    let d = s.0.join("Warden");
    create_with_sddl(&d, PRODUCTION_ACL_WITHOUT_OWNER, true).unwrap();
    let w = std::fs::write(d.join("planted.json"), b"{}");
    if crate::util::is_admin() {
        assert!(w.is_ok(), "Administrators can write");
    } else {
        let e = w.unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::PermissionDenied, "{e}");
        assert!(std::fs::create_dir(d.join("sub")).is_err());
    }
}

/// The owner and access-list rules, on security descriptors built from
/// SDDL, so the Administrators-owned case (which needs elevation to create
/// on disk) is covered too.
#[test]
fn owner_and_access_list_rules() {
    let check = |sddl: &str| {
        let sd = sd_from_sddl(sddl);
        let (owner, dacl) = owner_and_dacl(sd.0);
        check_owner_and_dacl(owner, dacl, WRITE_RIGHTS)
    };
    check(DIR_SDDL).expect("the production descriptor is trusted");
    check("O:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)").expect("SYSTEM-owned");
    // Write rights for Users, Authenticated Users, Everyone or a user account.
    for extra in ["(A;;0x2;;;BU)", "(A;;0x4;;;AU)", "(A;;0x10000;;;WD)", "(A;;0x40000;;;S-1-5-21-1-2-3-1001)"] {
        let sddl = format!("{DIR_SDDL}{extra}");
        assert!(check(&sddl).is_err(), "{extra}");
    }
    // An inherit-only entry applies to new children only: not a right on the folder.
    check(&format!("{DIR_SDDL}(A;OICIIO;0x2;;;BU)")).expect("inherit-only ignored");
    // Deny entries only remove rights.
    check(&format!("{DIR_SDDL}(D;;FA;;;BU)")).expect("deny ignored");
    // Owned by Users: refused whatever the list says.
    assert!(check("O:BUD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)").unwrap_err().contains("owned"));
    // No access list at all = everyone has full control.
    assert!(check("O:BAD:NO_ACCESS_CONTROL").unwrap_err().contains("no access list"));
    // An entry type Warden doesn't use (callback allow): refused.
    assert!(check("O:BAD:(A;;FA;;;SY)(XA;;0x1;;;WD;(Member_of {SID(BA)}))").unwrap_err().contains("recognise"));

    // Drive roots: a freshly formatted volume gives Authenticated Users Modify
    // (includes DELETE, meaningless on a root): accepted for a root only. The
    // right to delete or rename what's in it is never accepted.
    let data_drive_root = "O:BAD:(A;OICI;FA;;;BA)(A;OICI;FA;;;SY)(A;OICI;0x1301bf;;;AU)(A;OICI;0x1200a9;;;BU)";
    let rules = |sddl: &str, rights: u32| {
        let sd = sd_from_sddl(sddl);
        let (owner, dacl) = owner_and_dacl(sd.0);
        check_owner_and_dacl(owner, dacl, rights)
    };
    rules(data_drive_root, ROOT_RIGHTS).expect("data-drive root accepted as a root");
    assert!(rules(data_drive_root, ANCESTOR_RIGHTS).is_err(), "but not as ProgramData");
    assert!(
        rules(&format!("{data_drive_root}(A;;0x40;;;AU)"), ROOT_RIGHTS).is_err(),
        "delete-child on the root refused"
    );
    assert!(rules(&format!("{data_drive_root}(A;;0x40000;;;AU)"), ROOT_RIGHTS).is_err(), "change permissions refused");
}

/// A junction is refused before any other check, wherever it points, and
/// so is a junction in any folder above the store.
#[test]
fn junctions_at_or_above_the_store_are_refused() {
    let s = scratch("junction");
    let link = s.0.join("Warden");
    let target = crate::util::system_dir();
    junction(&link, &target);
    for relaxed in [false, true] {
        match check_dir_with(&link, relaxed) {
            Trust::Untrusted(r) => assert!(r.contains("link or junction"), "{r}"),
            t => panic!("{t:?}"),
        }
    }
    std::fs::remove_dir(&link).unwrap();
    assert!(target.join("kernel32.dll").exists(), "removing the junction never touches its target");

    // A real store folder reached through a junctioned folder above it.
    let real = s.0.join("real");
    std::fs::create_dir_all(real.join("Warden")).unwrap();
    let above = s.0.join("redirect");
    junction(&above, &real);
    match check_dir_with(&above.join("Warden"), true) {
        Trust::Untrusted(r) => assert!(r.contains("link or junction"), "{r}"),
        t => panic!("{t:?}"),
    }
    set_test_dir(Some(above.join("Store")));
    assert!(initialize(&[("x.json", b"x".to_vec())]).is_err(), "never set up through a junction");
    assert!(!real.join("Store").exists());
    std::fs::remove_dir(&above).unwrap();
}

#[test]
fn a_file_in_place_of_the_folder_is_refused() {
    let s = scratch("file");
    std::fs::write(s.0.join("Warden"), b"x").unwrap();
    assert!(matches!(check_dir_with(&s.0.join("Warden"), true), Trust::Untrusted(r) if r.contains("folder")));
}

// ---------------------------------------------------------------------------
// Setting up, reading and writing the store
// ---------------------------------------------------------------------------

#[test]
fn setup_is_one_step_and_never_reuses_an_existing_folder() {
    let s = scratch("init");
    let dir = s.0.join("Warden");
    set_test_dir(Some(dir.clone()));
    assert_eq!(store_state(), Ok(false));
    assert!(write("a.json", b"x").unwrap_err().contains("isn't set up"), "no store, no writes");
    initialize(&[("a.json", b"one".to_vec()), ("b.json", b"two".to_vec())]).unwrap();
    assert_eq!(store_state(), Ok(true));
    assert_eq!(read("a.json").unwrap().unwrap(), b"one");
    assert_eq!(read("b.json").unwrap().unwrap(), b"two");
    let leftovers: Vec<_> = std::fs::read_dir(&s.0).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(leftovers, vec![std::ffi::OsString::from("Warden")], "no setup folder left behind");
    assert!(initialize(&[]).unwrap_err().contains("already"), "set up once only");
}

/// Setup interrupted (here: a file that can't be written): no store exists
/// afterwards and the setup folder is cleaned up, so the next attempt starts
/// from the same state.
#[test]
fn a_failed_setup_leaves_no_store() {
    let s = scratch("initfail");
    let dir = s.0.join("Warden");
    set_test_dir(Some(dir.clone()));
    let e = initialize(&[("ok.json", b"x".to_vec()), ("missing-folder\\x.json", b"x".to_vec())]).unwrap_err();
    assert!(e.contains("Nothing was changed"), "{e}");
    assert_eq!(store_state(), Ok(false));
    assert_eq!(std::fs::read_dir(&s.0).unwrap().count(), 0, "setup folder removed");
    initialize(&[("ok.json", b"x".to_vec())]).unwrap();
}

#[test]
fn store_round_trip_temp_files_and_links_inside() {
    let s = scratch("store");
    let base = s.0.join("Warden");
    set_test_dir(Some(base.clone()));
    assert_eq!(read("a.json").unwrap(), None, "missing folder: nothing");
    initialize(&[]).unwrap();
    write("a.json", b"one").unwrap();
    write("a.json", b"two").unwrap();
    assert_eq!(read("a.json").unwrap().as_deref(), Some(&b"two"[..]));
    assert!(!base.join("a.json.tmp").exists(), "no temp file left");
    // A leftover temp file from an interrupted write is ignored.
    std::fs::write(base.join("a.json.tmp"), b"half").unwrap();
    assert_eq!(read("a.json").unwrap().as_deref(), Some(&b"two"[..]));
    // A junction or a hard link in place of a file is never read or deleted.
    junction(&base.join("b.json"), &std::env::temp_dir());
    assert!(read("b.json").unwrap_err().contains("ordinary file"));
    assert!(remove("b.json").unwrap_err().contains("ordinary file"));
    std::fs::remove_dir(base.join("b.json")).unwrap();
    let outside = s.0.join("outside.json");
    std::fs::write(&outside, b"user file").unwrap();
    std::fs::hard_link(&outside, base.join("c.json")).unwrap();
    assert!(read("c.json").is_err());
    assert!(remove("c.json").is_err());
    assert_eq!(std::fs::read(&outside).unwrap(), b"user file");
    remove("a.json").unwrap();
    assert_eq!(read("a.json").unwrap(), None);
}

/// Unelevated, nothing in this module writes: no folder is created (a
/// folder an unelevated Warden created would be owned by the user and could
/// never be trusted), no file changes, no damaged-file copy is made.
#[test]
fn unelevated_callers_never_change_anything() {
    let s = scratch("readonly");
    let dir = s.0.join("Warden");
    set_test_dir(Some(dir.clone()));
    set_test_elevated(Some(false));
    for e in [initialize(&[("a.json", b"x".to_vec())]).unwrap_err(), write("a.json", b"x").unwrap_err()] {
        assert_eq!(e, NEEDS_ADMIN);
    }
    assert!(!dir.exists(), "the folder isn't created");
    set_test_elevated(Some(true));
    initialize(&[("a.json", b"original".to_vec())]).unwrap();
    set_test_elevated(Some(false));
    assert_eq!(write("a.json", b"x").unwrap_err(), NEEDS_ADMIN);
    assert_eq!(remove("a.json").unwrap_err(), NEEDS_ADMIN);
    assert_eq!(delete_store().unwrap_err(), NEEDS_ADMIN);
    preserve_damaged("a.json", b"original");
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from("a.json")], "no copies, no temp files");
    assert_eq!(read("a.json").unwrap().unwrap(), b"original", "reading still works");
}

#[test]
fn only_one_warden_changes_the_store_at_a_time() {
    use std::time::Duration;
    let s = scratch("lock");
    let dir = s.0.join("Warden");
    set_test_dir(Some(dir.clone()));
    let none = Duration::ZERO;
    assert!(lock_changes(none).unwrap().is_none(), "no store yet: nothing to lock, and no folder made");
    assert!(!dir.exists());
    initialize(&[("a.json", b"x".to_vec())]).unwrap();
    let held = lock_changes(none).unwrap().unwrap();
    assert_eq!(lock_changes(none).unwrap_err(), OTHER_CHANGING);
    write("a.json", b"y").unwrap();
    // The second one gets it as soon as the first is done.
    let free = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    drop(lock_changes(Duration::from_secs(20)).unwrap().unwrap());
    free.join().unwrap();
    let names: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(names, vec![std::ffi::OsString::from("a.json")], "the lock file is gone");
    set_test_elevated(Some(false));
    assert_eq!(lock_changes(none).unwrap_err(), NEEDS_ADMIN);
}

#[test]
fn uninstall_deletes_only_warden_files_and_fails_closed() {
    let s = scratch("delete");
    let dir = s.0.join("Warden");
    set_test_dir(Some(dir.clone()));
    assert_eq!(delete_store().unwrap(), Vec::<String>::new(), "nothing set up: nothing to do");
    let files: Vec<(&str, Vec<u8>)> = OWN_FILES.iter().map(|n| (*n, b"{}".to_vec())).collect();
    initialize(&files).unwrap();
    assert_eq!(delete_store().unwrap(), Vec::<String>::new());
    assert!(!dir.exists(), "empty folder removed");

    // Another account's Warden is making a change: its record stays.
    initialize(&files).unwrap();
    let changing = lock_changes(std::time::Duration::ZERO).unwrap();
    assert_eq!(delete_store().unwrap_err(), STORE_IN_USE);
    assert!(OWN_FILES.iter().all(|n| dir.join(n).exists()), "nothing was deleted");
    drop(changing);
    assert_eq!(delete_store().unwrap(), Vec::<String>::new());
    assert!(!dir.exists(), "the lock's own file doesn't keep the folder");

    // Another file in it: Warden's files go, the folder and that file stay.
    initialize(&files).unwrap();
    std::fs::write(dir.join("machine-backup.corrupt-1.json"), b"keep").unwrap();
    let notes = delete_store().unwrap();
    assert!(notes[0].contains("was kept"), "{notes:?}");
    assert!(dir.join("machine-backup.corrupt-1.json").exists());
    assert!(!dir.join(OWN_FILES[0]).exists());
    std::fs::remove_file(dir.join("machine-backup.corrupt-1.json")).unwrap();
    std::fs::remove_dir(&dir).unwrap();

    // Something unexpected at one of Warden's names: stop, delete nothing
    // more, and leave the junction's target alone.
    initialize(&files).unwrap();
    let victim = s.0.join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join(OWN_FILES[1]), b"not Warden's").unwrap();
    std::fs::remove_file(dir.join(OWN_FILES[1])).unwrap();
    junction(&dir.join(OWN_FILES[1]), &victim);
    assert!(delete_store().unwrap_err().contains("Nothing more was deleted"));
    assert_eq!(std::fs::read(victim.join(OWN_FILES[1])).unwrap(), b"not Warden's");
    std::fs::remove_dir(dir.join(OWN_FILES[1])).unwrap();

    // The whole store replaced by a junction: refused, target untouched.
    safe_fs::delete_plain_file(&dir.join(OWN_FILES[0])).unwrap();
    std::fs::remove_dir(&dir).unwrap();
    junction(&dir, &victim);
    assert!(delete_store().is_err());
    assert!(victim.join(OWN_FILES[1]).exists());
    std::fs::remove_dir(&dir).unwrap();
}

// ---------------------------------------------------------------------------
// Effective permissions: Windows' own AccessCheck, with this user's real
// tokens, against the production descriptor and the real descriptors of
// ProgramData and the drive root (read only). Evidence for what an
// unelevated program can and can't do, without needing to try it on real
// system folders.
// ---------------------------------------------------------------------------

const LIST: u32 = 0x1;
const ADD_FILE: u32 = 0x2;
const ADD_SUBDIR: u32 = 0x4;
const WRITE_EA: u32 = 0x10;
const DELETE_CHILD: u32 = 0x40;
const WRITE_ATTRIBUTES: u32 = 0x100;
const DELETE: u32 = 0x1_0000;
const READ_CONTROL: u32 = 0x2_0000;
const WRITE_DAC: u32 = 0x4_0000;
const WRITE_OWNER: u32 = 0x8_0000;
const FILE_ALL_ACCESS: u32 = 0x1F_01FF;
const CHANGES_STORE: u32 =
    ADD_FILE | ADD_SUBDIR | WRITE_EA | DELETE_CHILD | WRITE_ATTRIBUTES | DELETE | WRITE_DAC | WRITE_OWNER;

fn sd_from_sddl(sddl: &str) -> Local {
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    let s: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(s.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
    };
    assert!(ok != 0, "bad SDDL {sddl}");
    Local(sd)
}

fn owner_and_dacl(sd: *mut core::ffi::c_void) -> (*mut core::ffi::c_void, *mut windows_sys::Win32::Security::ACL) {
    use windows_sys::Win32::Security::{GetSecurityDescriptorDacl, GetSecurityDescriptorOwner};
    let (mut owner, mut dacl) = (std::ptr::null_mut(), std::ptr::null_mut());
    let (mut d1, mut present, mut d2) = (0, 0, 0);
    unsafe {
        GetSecurityDescriptorOwner(sd, &mut owner, &mut d1);
        GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut d2);
    }
    if present == 0 {
        dacl = std::ptr::null_mut();
    }
    (owner, dacl)
}

/// Read a real folder's security descriptor (owner, group, access list).
fn named_sd(
    path: &Path,
    owner: &mut *mut core::ffi::c_void,
    dacl: &mut *mut windows_sys::Win32::Security::ACL,
) -> Local {
    use windows_sys::Win32::Security::Authorization::{GetNamedSecurityInfoW, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        DACL_SECURITY_INFORMATION, GROUP_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    };
    let w = safe_fs::wide(path);
    let mut group = std::ptr::null_mut();
    let mut sd = std::ptr::null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            w.as_ptr(),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | GROUP_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            owner,
            &mut group,
            dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    assert_eq!(rc, 0, "read security of {}", path.display());
    Local(sd)
}

pub(crate) fn dacl_sddl(path: &Path) -> String {
    use windows_sys::Win32::Security::Authorization::{
        ConvertSecurityDescriptorToStringSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;
    let (mut o, mut d) = (std::ptr::null_mut(), std::ptr::null_mut());
    let sd = named_sd(path, &mut o, &mut d);
    let mut s: windows_sys::core::PWSTR = std::ptr::null_mut();
    let ok = unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &mut s,
            std::ptr::null_mut(),
        )
    };
    assert!(ok != 0);
    let _free = Local(s.cast());
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, n) })
}

/// (limited token, full token). Unelevated, the limited token is this
/// process's own and the full one is its linked elevated token (usable for
/// access checks without elevating). None when the account has no
/// administrator token.
fn tokens() -> (Option<Handle>, Option<Handle>) {
    use windows_sys::Win32::Security::{
        DuplicateToken, GetTokenInformation, SecurityImpersonation, TokenLinkedToken, TOKEN_DUPLICATE,
        TOKEN_LINKED_TOKEN, TOKEN_QUERY,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut t: HANDLE = std::ptr::null_mut();
    assert!(unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY | TOKEN_DUPLICATE, &mut t) } != 0);
    let process = Handle(t);
    let mut imp: HANDLE = std::ptr::null_mut();
    assert!(unsafe { DuplicateToken(process.0, SecurityImpersonation, &mut imp) } != 0);
    let current = Handle(imp);
    let mut linked = TOKEN_LINKED_TOKEN { LinkedToken: std::ptr::null_mut() };
    let mut len = 0u32;
    let got = unsafe {
        GetTokenInformation(
            process.0,
            TokenLinkedToken,
            (&mut linked as *mut TOKEN_LINKED_TOKEN).cast(),
            std::mem::size_of::<TOKEN_LINKED_TOKEN>() as u32,
            &mut len,
        )
    } != 0;
    let linked = got.then(|| Handle(linked.LinkedToken));
    if crate::util::is_admin() {
        // No linked token when UAC is off (e.g. Windows Sandbox): the
        // unelevated half is then checked by running as a standard user.
        (linked, Some(current))
    } else {
        (Some(current), linked)
    }
}

/// The rights Windows would grant `token` on an object with this descriptor.
fn granted(sd: *mut core::ffi::c_void, token: &Handle) -> u32 {
    use windows_sys::Win32::Security::{AccessCheck, GENERIC_MAPPING};
    use windows_sys::Win32::Storage::FileSystem::{FILE_GENERIC_EXECUTE, FILE_GENERIC_READ, FILE_GENERIC_WRITE};
    let mapping = GENERIC_MAPPING {
        GenericRead: FILE_GENERIC_READ,
        GenericWrite: FILE_GENERIC_WRITE,
        GenericExecute: FILE_GENERIC_EXECUTE,
        GenericAll: FILE_ALL_ACCESS,
    };
    let mut privileges = [0u64; 64];
    let mut privileges_len = std::mem::size_of_val(&privileges) as u32;
    let (mut access, mut status) = (0u32, 0);
    let ok = unsafe {
        AccessCheck(
            sd,
            token.0,
            0x0200_0000, // MAXIMUM_ALLOWED: report everything that would be granted
            &mapping,
            privileges.as_mut_ptr().cast(),
            &mut privileges_len,
            &mut access,
            &mut status,
        )
    };
    assert!(ok != 0, "AccessCheck: {}", std::io::Error::last_os_error());
    if status == 0 {
        0
    } else {
        access
    }
}

#[test]
fn effective_permissions_of_the_production_folder() {
    let sd = sd_from_sddl(DIR_SDDL);
    let (limited, full) = tokens();
    match limited {
        Some(limited) => {
            let g = granted(sd.0, &limited);
            eprintln!("production store, unelevated token: {g:#x}");
            assert_eq!(g & CHANGES_STORE, 0, "unelevated: nothing that changes, replaces or deletes the store: {g:#x}");
            assert_eq!(g & (LIST | READ_CONTROL), LIST | READ_CONTROL, "unelevated can list and read: {g:#x}");
        }
        None => eprintln!("no unelevated token (UAC off); unelevated half not checked here"),
    }
    match full {
        Some(full) => {
            let g = granted(sd.0, &full);
            eprintln!("production store, elevated token: {g:#x}");
            assert_eq!(g, FILE_ALL_ACCESS, "Administrators have full control");
        }
        None => eprintln!("this account has no administrator token; elevated half not checked"),
    }
}

/// Deleting, renaming or replacing ProgramData\Warden needs DELETE on it
/// (denied above) or FILE_DELETE_CHILD on ProgramData; doing the same to
/// ProgramData needs DELETE on it or FILE_DELETE_CHILD on the drive root.
/// Read from this PC's real folders.
#[test]
fn unelevated_programs_cant_remove_or_replace_the_store_through_the_folders_above_it() {
    let pd = program_data();
    let root = pd.ancestors().last().unwrap().to_path_buf();
    let Some(limited) = tokens().0 else {
        eprintln!("no unelevated token (UAC off); run this as a standard user");
        return;
    };
    let (mut o, mut d) = (std::ptr::null_mut(), std::ptr::null_mut());
    let pd_sd = named_sd(&pd, &mut o, &mut d);
    let g = granted(pd_sd.0, &limited);
    eprintln!("{} unelevated: {g:#x}", pd.display());
    assert_eq!(g & (DELETE_CHILD | DELETE | WRITE_DAC | WRITE_OWNER), 0, "{g:#x}");
    assert_ne!(g & ADD_SUBDIR, 0, "users can create folders in ProgramData: why the store's owner is checked");
    let root_sd = named_sd(&root, &mut o, &mut d);
    let g = granted(root_sd.0, &limited);
    eprintln!("{} unelevated: {g:#x}", root.display());
    assert_eq!(g & (DELETE_CHILD | WRITE_DAC | WRITE_OWNER), 0, "{g:#x}");
}

/// The rights that could bypass an access list (take ownership, backup and
/// restore privileges) aren't in an unelevated token.
#[test]
fn the_unelevated_token_has_no_bypass_privileges() {
    if crate::util::is_admin() {
        eprintln!("elevated test run: not applicable");
        return;
    }
    let out = std::process::Command::new(crate::util::tool_path("whoami.exe")).arg("/priv").output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    for p in ["SeTakeOwnershipPrivilege", "SeRestorePrivilege", "SeBackupPrivilege", "SeSecurityPrivilege"] {
        assert!(!text.contains(p), "{p} present:\n{text}");
    }
}

/// Inheritance on a real disk: a file created in a folder with Warden's
/// access list gets exactly the inherited entries (SYSTEM and Administrators
/// full, authenticated users read) and nothing else. The test needs one extra
/// non-inheritable entry so this unelevated process may add the file; the
/// check confirms that entry does not reach the file.
#[test]
fn files_in_the_store_inherit_only_the_protected_entries() {
    let s = scratch("inherit");
    let me = crate::util::current_user_sid().expect("user SID");
    let d = s.0.join("Warden");
    create_with_sddl(&d, &format!("{PRODUCTION_ACL_WITHOUT_OWNER}(A;;0x3;;;{me})"), true).unwrap();
    use std::os::windows::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode(0x80 | 0x10_0000) // FILE_READ_ATTRIBUTES | SYNCHRONIZE
        .open(d.join("machine-backup.json"))
        .unwrap();
    let folder = dacl_sddl(&d);
    assert!(folder.starts_with("D:P") && !folder.contains(";ID;"), "the folder inherits nothing from above: {folder}");
    let file = dacl_sddl(&d.join("machine-backup.json"));
    eprintln!("folder: {folder}\nfile:   {file}");
    for ace in ["(A;ID;FA;;;SY)", "(A;ID;FA;;;BA)", "(A;ID;0x1200a9;;;AU)"] {
        assert!(file.contains(ace), "{ace} missing: {file}");
    }
    assert_eq!(file.matches("(A;").count(), 3, "nothing else: {file}");
    assert!(!file.contains(&me));
}

/// Run by hand, elevated, in a disposable environment: the production path
/// creates the folder owned by Administrators with the protected access list,
/// trusts it, and the effective rights match. Uses %TEMP%, never ProgramData.
/// See docs/security-model.md ("How to run the elevated checks").
#[test]
#[ignore]
fn elevated_creation_is_trusted() {
    assert!(crate::util::is_admin(), "run elevated");
    let s = scratch("elevated");
    let d = s.0.join("Warden");
    create_with_sddl(&d, DIR_SDDL, true).unwrap();
    // The folder itself (the folders above a temp folder are the user's own,
    // so the full chain check is covered by the install run instead).
    let lock = safe_fs::lock_dir(&d).unwrap().unwrap();
    check_security(&lock, WRITE_RIGHTS).unwrap();
    drop(lock);
    let (mut o, mut dacl) = (std::ptr::null_mut(), std::ptr::null_mut());
    let sd = named_sd(&d, &mut o, &mut dacl);
    check_owner_and_dacl(o, dacl, WRITE_RIGHTS).unwrap();
    assert_eq!(dacl_sddl(&d), "D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)");
    let (limited, full) = tokens();
    if let Some(limited) = limited {
        assert_eq!(granted(sd.0, &limited) & CHANGES_STORE, 0);
    }
    assert_eq!(granted(sd.0, &full.unwrap()), FILE_ALL_ACCESS);
    // The full setup path, on a temp parent (relaxed is off only for the
    // checks above; initialize() itself is covered unelevated).
}
