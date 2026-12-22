//! Admin-only folder for backups of machine-wide changes (`%ProgramData%\Warden`).
//!
//! Security model (docs/security-model.md): Warden may run elevated (Restart as
//! admin, the uninstaller), and an elevated Revert must never act on data an
//! ordinary program could have written. So backups of changes that affect the
//! whole PC live in a folder only SYSTEM and Administrators can change;
//! signed-in users may read it (status and History need to know what Warden
//! owns). Content validation (`tweaks::restore_target_allowed` and friends)
//! still applies to everything read from here: the permissions add a second
//! layer, they don't replace it.
//!
//! Every use opens the folder as a [`Store`], which holds it open so that it
//! (and every folder above it) can't be renamed or replaced until the
//! operation is over, and checks, through handles that never follow links:
//! - the folder is a real directory, not a link, junction or other reparse point;
//! - its owner is SYSTEM, Administrators or TrustedInstaller, and its access
//!   list gives no other account any right to write, delete, add files or
//!   change permissions (inherit-only entries are ignored; unknown entry types
//!   are refused);
//! - every folder above it (ProgramData, the drive root) is a real folder,
//!   owned by one of those accounts, and no other account may delete, rename
//!   or take control of it. Other accounts may add files and folders there
//!   (ProgramData allows it), which is why the store's own owner is checked.
//!
//! Files are read and deleted through one handle each, only when they are
//! ordinary files with a single name (no links, no hard links). Writes use
//! `safe_fs::replace_file`.
//!
//! The folder is created only by an elevated Warden, in one step
//! ([`initialize`]): built complete under a temporary name with the protected
//! access list, then renamed into place. So "the folder exists" always means
//! "set up completely, with Warden 0.6's records already moved in". A folder
//! that already exists but fails the checks (for example created by another
//! program first, which ordinary users can do in ProgramData) is never used
//! and never "repaired": Warden reports it and refuses changes that need it.
//!
//! Unelevated, this module never writes: status and History only read.

use crate::safe_fs::{self, Handle, DIRECTORY, REPARSE};
use std::path::{Path, PathBuf};

/// Owner Administrators; protected (no inherited entries); SYSTEM and
/// Administrators full control; authenticated users read and list only.
/// 0x1200a9 = FILE_GENERIC_READ | FILE_GENERIC_EXECUTE.
pub const DIR_SDDL: &str = "O:BAG:SYD:PAI(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;AU)";

/// Rights that let an account change, replace or delete what's in the folder.
const WRITE_RIGHTS: u32 = 0x0002 // FILE_WRITE_DATA / FILE_ADD_FILE
    | 0x0004 // FILE_APPEND_DATA / FILE_ADD_SUBDIRECTORY
    | 0x0010 // FILE_WRITE_EA
    | 0x0040 // FILE_DELETE_CHILD
    | 0x0100 // FILE_WRITE_ATTRIBUTES
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x0200_0000 // MAXIMUM_ALLOWED
    | 0x1000_0000 // GENERIC_ALL
    | 0x4000_0000; // GENERIC_WRITE

/// Rights on a folder above the store that would let an account delete,
/// rename or replace the store or that folder, or take control of it.
const ANCESTOR_RIGHTS: u32 = 0x0040 // FILE_DELETE_CHILD
    | 0x0001_0000 // DELETE
    | 0x0004_0000 // WRITE_DAC
    | 0x0008_0000 // WRITE_OWNER
    | 0x0200_0000 // MAXIMUM_ALLOWED
    | 0x1000_0000; // GENERIC_ALL

/// The same for a drive root, minus DELETE: a root can't be deleted or renamed,
/// and freshly formatted volumes (Windows Sandbox's C:, many data drives) give
/// Authenticated Users Modify on the root, which includes it. Deleting or
/// renaming what's in the root still needs FILE_DELETE_CHILD, which counts.
const ROOT_RIGHTS: u32 = ANCESTOR_RIGHTS & !0x0001_0000;

/// Accounts allowed to own the folder or hold write rights on it.
const TRUSTED_SIDS: [&str; 3] = [
    "S-1-5-18",                                                       // SYSTEM
    "S-1-5-32-544",                                                   // Administrators
    "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464", // TrustedInstaller
];

/// Warden's own files in the store (the uninstaller deletes only these).
pub const OWN_FILES: [&str; 2] = ["machine-backup.json", "dns-backup.json"];

pub const NEEDS_ADMIN: &str =
    "Administrator rights are needed to change Warden's protected backups. Make the change again and allow Windows' prompt.";

#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// Nothing at that path.
    Missing,
    Trusted,
    /// Exists but must not be used; the reason is shown to the user.
    Untrusted(String),
}

#[cfg(test)]
thread_local! {
    static TEST_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
    static TEST_ELEVATED: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Point the store at a throwaway folder for the current test thread. Checks
/// of ownership and permissions are skipped there (plain test folders can't
/// meet them unelevated); the checks themselves are tested directly on real
/// folders and real security descriptors in this module's tests.
#[cfg(test)]
pub fn set_test_dir(dir: Option<PathBuf>) {
    TEST_DIR.with(|d| *d.borrow_mut() = dir);
}

/// Tests: act as an unelevated (`Some(false)`) or elevated process.
#[cfg(test)]
pub fn set_test_elevated(v: Option<bool>) {
    TEST_ELEVATED.with(|e| e.set(v));
}

/// Only an elevated Warden changes the store. Unelevated, every write is
/// refused before anything is touched (also creating the folder: an
/// unelevated Warden creating it would own it, so it could never be trusted).
pub(crate) fn may_write() -> bool {
    #[cfg(test)]
    {
        return TEST_ELEVATED.with(|e| e.get()).unwrap_or(true);
    }
    #[allow(unreachable_code)]
    if crate::util::test_instance() {
        return true;
    }
    crate::util::is_admin()
}

/// True when the store is a disposable test location (unit tests, or a
/// `WARDEN_TEST_INSTANCE` run with a scratch LOCALAPPDATA): ProgramData is
/// never touched and ownership checks are skipped (links are still refused).
fn relaxed() -> bool {
    if cfg!(test) {
        return true;
    }
    crate::util::test_instance()
}

/// Where machine-wide backups live.
pub fn store_dir() -> PathBuf {
    #[cfg(test)]
    {
        // Tests never reach ProgramData: an explicit test folder, else the
        // test's scratch data folder, else a throwaway temp folder.
        if let Some(dir) = TEST_DIR.with(|d| d.borrow().clone()) {
            return dir;
        }
        return match crate::util::test_data_dir() {
            Some(d) => d.join("machine-store"),
            None => std::env::temp_dir().join(format!("warden-test-machine-{}", std::process::id())),
        };
    }
    #[allow(unreachable_code)]
    if crate::util::test_instance() {
        return crate::util::data_dir().join("machine-store-test");
    }
    program_data().join("Warden")
}

/// %ProgramData% from the Known Folder API (not the environment, which the
/// parent process controls).
fn program_data() -> PathBuf {
    crate::util::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramData)
        .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"))
}

/// RAII for LocalAlloc'd memory.
struct Local(*mut core::ffi::c_void);
impl Drop for Local {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: memory allocated by the API with LocalAlloc.
            unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
        }
    }
}

fn sid_is_trusted(sid: *mut core::ffi::c_void) -> bool {
    use windows_sys::Win32::Security::Authorization::ConvertStringSidToSidW;
    use windows_sys::Win32::Security::EqualSid;
    TRUSTED_SIDS.iter().any(|s| {
        let w = crate::util::wide(s);
        let mut known: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: valid string; the SID is freed by `Local`.
        if unsafe { ConvertStringSidToSidW(w.as_ptr(), &mut known) } == 0 {
            return false;
        }
        let known = Local(known);
        unsafe { EqualSid(sid, known.0) != 0 }
    })
}

/// The owner must be trusted and no allow entry may give another account any
/// of `rights`. Err(reason) otherwise.
fn check_owner_and_dacl(
    owner: *mut core::ffi::c_void,
    dacl: *mut windows_sys::Win32::Security::ACL,
    rights: u32,
) -> Result<(), String> {
    use windows_sys::Win32::Security::{GetAce, ACCESS_ALLOWED_ACE, ACE_HEADER, INHERIT_ONLY_ACE};
    if owner.is_null() || !sid_is_trusted(owner) {
        return Err("it isn't owned by SYSTEM or Administrators".into());
    }
    if dacl.is_null() {
        return Err("it has no access list, so everyone can change it".into());
    }
    // SAFETY: `dacl` points to a valid ACL inside its security descriptor.
    let count = unsafe { (*dacl).AceCount } as u32;
    for i in 0..count {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
            return Err("its access list couldn't be read".into());
        }
        // SAFETY: GetAce returned a pointer to an ACE inside the ACL.
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        if header.AceFlags as u32 & INHERIT_ONLY_ACE != 0 {
            continue; // applies to new children only
        }
        match header.AceType {
            1 => continue, // ACCESS_DENIED: only removes rights
            0 => {
                // SAFETY: type 0 is ACCESS_ALLOWED_ACE.
                let a = unsafe { &*(ace as *const ACCESS_ALLOWED_ACE) };
                let sid = &a.SidStart as *const u32 as *mut core::ffi::c_void;
                if a.Mask & rights != 0 && !sid_is_trusted(sid) {
                    return Err("an account other than SYSTEM or Administrators can change it".into());
                }
            }
            // Object, callback and other allow types: not used by Warden or
            // Windows' own folders. Refused rather than guessed at.
            _ => return Err("its access list has entries Warden doesn't recognise".into()),
        }
    }
    Ok(())
}

/// Owner and access list check on an open handle.
fn check_security(h: &Handle, rights: u32) -> Result<(), String> {
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{ACL, DACL_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION};
    let mut owner: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid handle; out pointers point into `sd`, freed by `Local`.
    let rc = unsafe {
        GetSecurityInfo(
            h.0,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    let _sd = Local(sd);
    if rc != 0 {
        return Err(format!("couldn't read its permissions (error {rc})"));
    }
    check_owner_and_dacl(owner, dacl, rights)
}

/// `dir` and every folder above it, up to the drive root: real folders, not
/// links; unless relaxed (tests), owned by a trusted account, and no other
/// account may delete, rename or take control of them.
fn check_chain(dir: &Path, relaxed: bool) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
    };
    for a in dir.ancestors() {
        if a.as_os_str().is_empty() {
            break;
        }
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let h = safe_fs::open_no_follow(a, FILE_READ_ATTRIBUTES | READ_CONTROL, share)
            .map_err(|e| format!("{} couldn't be checked: {e}", a.display()))?
            .ok_or_else(|| format!("{} doesn't exist", a.display()))?;
        let attrs = safe_fs::info(h.0).map_err(|e| format!("{} couldn't be checked: {e}", a.display()))?.attrs;
        if attrs & REPARSE != 0 {
            return Err(format!("{} is a link or junction to another location", a.display()));
        }
        if attrs & DIRECTORY == 0 {
            return Err(format!("{} isn't a folder", a.display()));
        }
        if !relaxed {
            let rights = if a.parent().is_none() { ROOT_RIGHTS } else { ANCESTOR_RIGHTS };
            check_security(&h, rights).map_err(|r| format!("{}: {r}", a.display()))?;
        }
    }
    Ok(())
}

/// The store folder, checked and held open. While this value exists, the
/// folder and every folder above it can't be renamed, replaced or deleted.
pub struct Store {
    pub dir: PathBuf,
    _lock: Handle,
}

/// Open and check the folder at `dir`. `Ok(None)`: missing. `Err(reason)`:
/// exists but must not be used.
fn open_at(dir: &Path, relaxed: bool) -> Result<Option<Store>, String> {
    let lock = match safe_fs::lock_dir(dir) {
        Ok(None) => return Ok(None),
        Ok(Some(h)) => h,
        Err(e) => return Err(e.to_string()),
    };
    if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
        check_chain(parent, relaxed)?;
    }
    if !relaxed {
        check_security(&lock, WRITE_RIGHTS)?;
    }
    Ok(Some(Store { dir: dir.to_path_buf(), _lock: lock }))
}

/// Is the folder at `path` safe to trust? Never follows links. (Production
/// code uses [`open`], which also holds the folder for the operation.)
#[cfg(test)]
fn check_dir_with(path: &Path, relaxed: bool) -> Trust {
    match open_at(path, relaxed) {
        Ok(None) => Trust::Missing,
        Ok(Some(_)) => Trust::Trusted,
        Err(r) => Trust::Untrusted(r),
    }
}

/// The message shown when the folder can't be used.
pub fn untrusted_message(path: &Path, reason: &str) -> String {
    format!(
        "Warden's protected backup folder {} can't be trusted ({reason}), so Warden won't use it and won't make \
         changes that affect the whole PC. If you didn't create it, another program did: remove that folder, \
         then try again.",
        path.display()
    )
}

/// The store, checked and held open. `Ok(None)`: not set up yet.
pub fn open() -> Result<Option<Store>, String> {
    let dir = store_dir();
    open_at(&dir, relaxed()).map_err(|r| untrusted_message(&dir, &r))
}

/// `Ok(true)`: set up and trusted. `Ok(false)`: not set up yet (only then may
/// Warden 0.6's per-user records be used). `Err`: exists but can't be trusted.
pub fn store_state() -> Result<bool, String> {
    open().map(|s| s.is_some())
}

/// Read `name` from the store. `Ok(None)`: the store or the file is missing.
/// Errors when the store is untrusted or the file isn't an ordinary file.
pub fn read(name: &str) -> Result<Option<Vec<u8>>, String> {
    let Some(s) = open()? else { return Ok(None) };
    safe_fs::read_plain_file(&s.dir.join(name))
        .map_err(|e| format!("couldn't read {}: {e}", s.dir.join(name).display()))
}

/// Replace `name` in the store in one step (elevated only; the store must be
/// set up).
pub fn write(name: &str, bytes: &[u8]) -> Result<(), String> {
    if !may_write() {
        return Err(NEEDS_ADMIN.into());
    }
    let s = open()?.ok_or("Warden's protected backup folder isn't set up yet, so nothing was changed.")?;
    let path = s.dir.join(name);
    safe_fs::replace_file(&path, bytes).map_err(|e| format!("couldn't save {}: {e}", path.display()))
}

/// The lock file of [`lock_changes`]. Windows deletes it when it's closed,
/// also after a crash.
const LOCK_FILE: &str = "changing.lock";

pub const OTHER_CHANGING: &str = "Warden is making a change in another account on this PC, so nothing was changed. \
                                  Try again in a moment.";

/// Why the uninstaller kept the store.
pub const STORE_IN_USE: &str = "Warden is making a change in another account on this PC, and this folder holds what \
                                is needed to undo it.";

/// Hold this while a machine-wide change is made: two people signed in on one
/// PC can each have Warden open, and both would otherwise load, change and
/// save the same backup. Waits up to `wait` for the other one. `Ok(None)`: the
/// store isn't set up yet (the check at each save still applies then). The
/// lock is a file in the store, so only administrators can hold it.
pub fn lock_changes(wait: std::time::Duration) -> Result<Option<std::fs::File>, String> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, GENERIC_WRITE};
    use windows_sys::Win32::Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_OPEN_REPARSE_POINT};
    if !may_write() {
        return Err(NEEDS_ADMIN.into());
    }
    let Some(s) = open()? else { return Ok(None) };
    let path = s.dir.join(LOCK_FILE);
    let until = std::time::Instant::now() + wait;
    loop {
        let r = std::fs::OpenOptions::new()
            .access_mode(GENERIC_WRITE | DELETE)
            .share_mode(0)
            .create(true)
            .truncate(false)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE | FILE_FLAG_OPEN_REPARSE_POINT)
            .write(true)
            .open(&path);
        // Access denied: the last holder is just closing it.
        let busy = |e: &std::io::Error| matches!(e.raw_os_error(), Some(c) if c == ERROR_SHARING_VIOLATION as i32 || c == ERROR_ACCESS_DENIED as i32);
        match r {
            Ok(f) => return Ok(Some(f)),
            Err(e) if busy(&e) && std::time::Instant::now() < until => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(e) if busy(&e) => return Err(OTHER_CHANGING.into()),
            Err(e) => return Err(format!("couldn't lock {}: {e}", path.display())),
        }
    }
}

/// Remove `name` (missing is fine). Elevated only; anything other than an
/// ordinary file is refused and left.
pub fn remove(name: &str) -> Result<(), String> {
    if !may_write() {
        return Err(NEEDS_ADMIN.into());
    }
    let Some(s) = open()? else { return Ok(()) };
    let path = s.dir.join(name);
    safe_fs::delete_plain_file(&path).map_err(|e| format!("couldn't remove {}: {e}", path.display()))
}

/// Keep a damaged store file next to it (`<stem>.corrupt-<unix>.json`), once.
/// Elevated only; unelevated readers never write.
pub fn preserve_damaged(name: &str, bytes: &[u8]) {
    if !may_write() {
        return;
    }
    let Ok(Some(s)) = open() else { return };
    crate::backup::preserve_damaged_once(&s.dir.join(name), bytes);
}

/// Set up the store in one step, holding `files`: a folder with the
/// protected access list is created under a temporary name next to it, the
/// files are written and flushed, then the folder is renamed into place.
/// If another program created the folder first, the rename fails and nothing
/// is used. On any failure no store exists afterwards.
pub fn initialize(files: &[(&str, Vec<u8>)]) -> Result<(), String> {
    if !may_write() {
        return Err(NEEDS_ADMIN.into());
    }
    let dir = store_dir();
    let relaxed = relaxed();
    if open_at(&dir, relaxed).map_err(|r| untrusted_message(&dir, &r))?.is_some() {
        return Err(format!("{} is already set up", dir.display()));
    }
    let parent = dir.parent().ok_or("the protected backup folder has no parent folder")?;
    let name = dir.file_name().ok_or("the protected backup folder has no name")?.to_string_lossy().into_owned();
    if relaxed {
        std::fs::create_dir_all(parent).map_err(|e| format!("couldn't create {}: {e}", parent.display()))?;
    }
    let _parent_lock = safe_fs::lock_dir(parent)
        .map_err(|e| untrusted_message(&dir, &e.to_string()))?
        .ok_or_else(|| format!("{} doesn't exist", parent.display()))?;
    check_chain(parent, relaxed).map_err(|r| untrusted_message(&dir, &r))?;

    let staging = parent.join(format!("{name}.setup-{:016x}", random_tag()));
    if relaxed {
        std::fs::create_dir(&staging).map_err(|e| format!("couldn't create {}: {e}", staging.display()))?;
    } else {
        create_with_sddl(&staging, DIR_SDDL, true)?;
    }
    let filled = (|| -> Result<(), String> {
        let st = open_at(&staging, relaxed)?.ok_or("the new folder disappeared")?;
        for (n, bytes) in files {
            let p = st.dir.join(n);
            safe_fs::replace_file(&p, bytes).map_err(|e| format!("couldn't write {}: {e}", p.display()))?;
        }
        Ok(())
    })();
    let moved = filled.and_then(|()| move_dir_no_replace(&staging, &dir));
    if let Err(e) = moved {
        discard_staging(&staging, files);
        return Err(format!("Warden couldn't set up its protected backup folder ({e}). Nothing was changed."));
    }
    match open_at(&dir, relaxed) {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(format!("{} disappeared after it was set up", dir.display())),
        Err(r) => Err(untrusted_message(&dir, &r)),
    }
}

fn random_tag() -> u64 {
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let local = 0u8;
    (nanos as u64) ^ ((std::process::id() as u64) << 32) ^ (&local as *const u8 as u64)
}

fn move_dir_no_replace(from: &Path, to: &Path) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};
    let (f, t) = (safe_fs::wide(from), safe_fs::wide(to));
    // SAFETY: NUL-terminated paths. No REPLACE flag: fails if `to` exists.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(format!(
            "{} already exists or couldn't be created: {}",
            to.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// Best effort clean-up of a setup folder that wasn't moved into place.
fn discard_staging(staging: &Path, files: &[(&str, Vec<u8>)]) {
    for (n, _) in files {
        let _ = safe_fs::delete_plain_file(&staging.join(n));
    }
    let _ = std::fs::remove_dir(staging);
}

/// Uninstaller: delete Warden's own files from the store (by handle, only
/// ordinary files), then the folder if nothing else is in it. Fails closed:
/// an untrusted folder or anything unexpected stops it with nothing more
/// deleted. While another account's Warden is making a change, nothing is
/// deleted either. Waiting for it wouldn't help: its record would be here by
/// then, and go. Returns notes on what was kept.
pub fn delete_store() -> Result<Vec<String>, String> {
    let lock =
        lock_changes(std::time::Duration::ZERO)
            .map_err(|e| if e == OTHER_CHANGING { STORE_IN_USE.into() } else { e })?;
    let Some(s) = open()? else { return Ok(Vec::new()) };
    for own in OWN_FILES {
        for name in [own.to_string(), format!("{own}.tmp")] {
            let p = s.dir.join(&name);
            safe_fs::delete_plain_file(&p).map_err(|e| format!("{e}. Nothing more was deleted."))?;
        }
    }
    let dir = s.dir.clone();
    drop(s);
    // Its file is in the folder.
    drop(lock);
    // Only an empty folder is removed (RemoveDirectory fails otherwise).
    match std::fs::remove_dir(&dir) {
        Ok(()) => Ok(Vec::new()),
        Err(_) => Ok(vec![format!(
            "{} was kept: it holds other files (for example copies of a damaged backup).",
            dir.display()
        )]),
    }
}

/// CreateDirectoryW with a security descriptor from SDDL. With `must_be_new`,
/// an existing folder is an error; otherwise the caller checks what's there.
pub(crate) fn create_with_sddl(path: &Path, sddl: &str, must_be_new: bool) -> Result<(), String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    let s = crate::util::wide(sddl);
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: valid SDDL string; `sd` freed by `Local`.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(s.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
    } == 0
    {
        return Err("couldn't build the folder's permissions".into());
    }
    let sd = Local(sd);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let w = safe_fs::wide(path);
    // SAFETY: NUL-terminated path and a valid SECURITY_ATTRIBUTES.
    if unsafe { CreateDirectoryW(w.as_ptr(), &sa) } == 0 {
        let e = unsafe { GetLastError() };
        if must_be_new || e != ERROR_ALREADY_EXISTS {
            return Err(format!("couldn't create {} (error {e})", path.display()));
        }
    }
    Ok(())
}

pub mod install_dir;

#[cfg(test)]
mod tests;
