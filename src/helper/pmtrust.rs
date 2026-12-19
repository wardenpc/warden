//! PresentMon trust gate, helper side: the protected copy and the one place
//! Warden starts PresentMon (owner approval 2026-12-17: "exact-build SHA-256
//! allowlist, 2.3.1 minimum, and protected Program Files copy").
//!
//! The window's verdict ([`presentmon::check_file`]) is advisory. Here, in
//! the elevated helper:
//!
//! - [`stage`] reads the user's file once through a handle that denies
//!   writing and deleting, hashes those bytes, checks the hash against
//!   [`presentmon::TESTED_BUILDS`] and the Authenticode signature (signer
//!   Intel) through the same handle, and refuses on any failure. It then
//!   writes exactly those bytes to `presentmon\PresentMon-x64.exe` in Warden's
//!   verified install folder (a fixed name, never the user's), in a folder and
//!   file with an explicit protected access list ([`sddl`]), and finally
//!   re-opens the copy from disk and checks it again from scratch.
//! - [`launch_verified`] is the only function in Warden that starts
//!   PresentMon. It opens the protected copy with sharing that denies writing
//!   and deleting and holds that handle (and the folder chain) across the
//!   checks and `CreateProcessW` on that exact path; it re-hashes, re-checks
//!   the signature, the list and the access lists first, and closes the
//!   handle only once the process has started.
//!
//! Any failure refuses with a specific message and leaves benchmarking off.
//! There is no override of any kind (unit tests alone swap the list, through
//! `#[cfg(test)]` code in [`presentmon`]).
//!
//! The anti-cheat boundary is absolute: nothing here lists processes, opens
//! a process or touches a game. The only file read outside Warden's folder is
//! the PresentMon file the user chose, and its bytes are written only if they
//! are an exact listed Intel build.
//!
//! Share flags during launch: the copy is held with `FILE_SHARE_READ` only
//! (no write, no delete sharing) and opened for `FILE_GENERIC_READ`. That is
//! the strictest combination process creation accepts: Windows opens the
//! image for execute and read, sharing read and delete, which is compatible
//! with a read-only handle that shares read; with no sharing at all
//! (share 0) the image open fails with a sharing violation. While the handle
//! is held nobody, administrators included, can open the file for writing,
//! rename it, replace it or delete it (tested in Windows Sandbox).
#![deny(clippy::undocumented_unsafe_blocks)]

use std::ffi::OsString;
use std::fs::File;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL,
};

use crate::bench::presentmon::{self, TestedBuild, Verdict};
use crate::safe_fs::{self, DIRECTORY, REPARSE};

/// The protected copy's fixed name.
pub const EXE_NAME: &str = "PresentMon-x64.exe";
/// Its temporary name while being written (same folder).
pub const TMP_NAME: &str = "PresentMon-x64.exe.tmp";

const WRITE_DAC: u32 = 0x0004_0000;
const WRITE_OWNER: u32 = 0x0008_0000;

// ---------------------------------------------------------------------------
// The protected access list (pure)
// ---------------------------------------------------------------------------

pub const SID_SYSTEM: &str = "S-1-5-18";
pub const SID_ADMINS: &str = "S-1-5-32-544";
pub const SID_USERS: &str = "S-1-5-32-545";
pub const SID_AUTH_USERS: &str = "S-1-5-11";

/// FILE_ALL_ACCESS ("FA").
pub const FULL: u32 = 0x001F_01FF;
/// FILE_GENERIC_READ | FILE_GENERIC_EXECUTE ("RX"): read, list, run, read
/// attributes and permissions. No write, append, delete, attribute or
/// permission change, or take-ownership right.
pub const READ_EXECUTE: u32 = 0x0012_00A9;
/// OBJECT_INHERIT_ACE | CONTAINER_INHERIT_ACE.
const OICI: u8 = 0x03;

/// Rights that let an account change, replace or delete an object or what is
/// in it, or change who may (same set as [`crate::protected`]). Used to test
/// that [`expected`] grants none of them to other accounts.
#[cfg(test)]
pub const CHANGE_RIGHTS: u32 = 0x0002 // FILE_WRITE_DATA / FILE_ADD_FILE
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

/// One access-list entry as read back: type (0 = allow), flags, rights, SID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ace {
    pub kind: u8,
    pub flags: u8,
    pub mask: u32,
    pub sid: String,
}

/// Owner, "protected" (inherits nothing from above) and the entries.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Acl {
    pub owner: String,
    pub protected: bool,
    pub aces: Vec<Ace>,
}

/// The access list of the protected folder (`dir`) or the copy: owner
/// Administrators; inherits nothing; SYSTEM and Administrators full control;
/// Users and Authenticated Users read and run only. The folder's entries are
/// inherited by anything created in it.
pub fn expected(dir: bool) -> Acl {
    let flags = if dir { OICI } else { 0 };
    let ace = |mask: u32, sid: &str| Ace { kind: 0, flags, mask, sid: sid.into() };
    Acl {
        owner: SID_ADMINS.into(),
        protected: true,
        aces: vec![
            ace(FULL, SID_SYSTEM),
            ace(FULL, SID_ADMINS),
            ace(READ_EXECUTE, SID_USERS),
            ace(READ_EXECUTE, SID_AUTH_USERS),
        ],
    }
}

/// [`expected`] as SDDL, the form Windows builds it from.
/// Folder: `O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;AU)`.
pub fn sddl(dir: bool) -> String {
    let acl = expected(dir);
    let alias = |sid: &str| match sid {
        SID_SYSTEM => "SY",
        SID_ADMINS => "BA",
        SID_USERS => "BU",
        SID_AUTH_USERS => "AU",
        _ => unreachable!("expected() uses only these"),
    };
    let mut s = format!("O:{}D:{}", alias(&acl.owner), if acl.protected { "P" } else { "" });
    for a in &acl.aces {
        let flags = if a.flags == OICI { "OICI" } else { "" };
        let rights = if a.mask == FULL { "FA".to_string() } else { format!("0x{:x}", a.mask) };
        s.push_str(&format!("(A;{flags};{rights};;;{})", alias(&a.sid)));
    }
    s
}

/// What is wrong with an access list read back from the folder (`dir`) or
/// the copy, if anything: it must be exactly [`expected`]. Pure.
pub fn acl_problem(actual: &Acl, dir: bool) -> Option<String> {
    let want = expected(dir);
    if actual.owner != want.owner {
        return Some(format!("it is owned by {}, not Administrators", actual.owner));
    }
    if !actual.protected {
        return Some("it inherits permissions from the folder above".into());
    }
    if actual.aces != want.aces {
        return Some("its permissions aren't the ones Warden set".into());
    }
    None
}

/// Whether any account other than SYSTEM and Administrators holds a right to
/// change, replace or delete (allow entries; deny entries only remove). Pure.
#[cfg(test)]
pub fn others_can_change(acl: &Acl) -> bool {
    acl.aces.iter().any(|a| a.kind == 0 && a.mask & CHANGE_RIGHTS != 0 && a.sid != SID_SYSTEM && a.sid != SID_ADMINS)
}

// ---------------------------------------------------------------------------
// Security descriptors (Windows)
// ---------------------------------------------------------------------------

/// RAII for LocalAlloc'd memory.
struct LocalMem(*mut core::ffi::c_void);
impl Drop for LocalMem {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a LocalMem is made only from a pointer that the Win32
            // API that returned it documents as LocalAlloc'd and freed by the
            // caller with LocalFree (the SDDL and SID string conversions and
            // GetSecurityInfo); null is skipped above, and each LocalMem is
            // the pointer's only owner, so it is freed exactly once.
            unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
        }
    }
}

fn sd_from_sddl(sddl: &str) -> Result<LocalMem, String> {
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    let w: Vec<u16> = sddl.encode_utf16().chain(std::iter::once(0)).collect();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `w` is a NUL-terminated UTF-16 string that lives across the
    // call and `sd` is a valid out pointer; the size out pointer may be null
    // (ConvertStringSecurityDescriptorToSecurityDescriptorW). On success the
    // LocalAlloc'd descriptor is owned by the LocalMem returned below.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut())
    } == 0
    {
        return Err("couldn't build the protected permissions".into());
    }
    Ok(LocalMem(sd))
}

fn sid_string(sid: *mut core::ffi::c_void) -> Result<String, String> {
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    let mut s: *mut u16 = std::ptr::null_mut();
    // SAFETY: `sid` is non-null (checked first) and, by this private
    // function's contract, points to a SID inside a security descriptor that
    // the caller keeps alive across the call (`read_acl`: the owner SID or an
    // ACE's SID, both inside the descriptor GetSecurityInfo returned). `s` is
    // a valid out pointer; on success ConvertSidToStringSidW LocalAlloc's the
    // string, owned by `mem` below.
    if sid.is_null() || unsafe { ConvertSidToStringSidW(sid, &mut s) } == 0 {
        return Err("couldn't read an account in the permissions".into());
    }
    let mem = LocalMem(s as _);
    let mut len = 0;
    // SAFETY: on success ConvertSidToStringSidW returns a NUL-terminated
    // string, still alive (`mem` is dropped only below), so every index up to
    // and including the NUL is inside it and the loop stops at the NUL.
    while unsafe { *s.add(len) } != 0 {
        len += 1;
    }
    // SAFETY: `s` points to `len` initialised u16s (the string before its NUL,
    // measured above), properly aligned (from LocalAlloc), alive until `mem`
    // is dropped after the copy, and not written by anything meanwhile.
    let out = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(s, len) });
    drop(mem);
    Ok(out)
}

/// The owner and access list of an open file or folder (handle with READ_CONTROL).
pub(crate) fn read_acl(h: HANDLE) -> Result<Acl, String> {
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetAce, GetSecurityDescriptorControl, ACCESS_ALLOWED_ACE, ACE_HEADER, ACL as WinAcl, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, SE_DACL_PROTECTED,
    };
    let mut owner: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut dacl: *mut WinAcl = std::ptr::null_mut();
    let mut sd: *mut core::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `h` is a handle the caller holds open (with READ_CONTROL) across
    // the call; a wrong or closed handle makes GetSecurityInfo fail, it
    // doesn't touch memory. Every out pointer is either a valid local or null
    // for a part not asked for (group, SACL). On success `owner` and `dacl`
    // point into `sd`, which the caller frees with LocalFree (`_sd` below) and
    // which outlives every use of them in this function.
    let rc = unsafe {
        GetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            &mut owner,
            std::ptr::null_mut(),
            &mut dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != 0 {
        // Nothing to free: the descriptor is only ours once the call succeeded.
        return Err(format!("couldn't read its permissions (error {rc})"));
    }
    let _sd = LocalMem(sd);
    let mut control: u16 = 0;
    let mut rev: u32 = 0;
    // SAFETY: rc == 0, so `sd` is the valid descriptor GetSecurityInfo
    // returned, alive until `_sd` drops; `control` and `rev` are valid out
    // pointers for GetSecurityDescriptorControl.
    if unsafe { GetSecurityDescriptorControl(sd, &mut control, &mut rev) } == 0 {
        return Err("couldn't read its permissions".into());
    }
    if dacl.is_null() {
        return Err("it has no access list, so everyone can change it".into());
    }
    let mut aces = Vec::new();
    // SAFETY: `dacl` is non-null (checked above) and, from GetSecurityInfo,
    // points to the ACL inside `sd` (alive until `_sd` drops). An ACL header
    // is 8 bytes, DWORD-aligned, and the kernel only stores well-formed ACLs,
    // so reading its AceCount field is in bounds.
    let count = unsafe { (*dacl).AceCount } as u32;
    for i in 0..count {
        let mut ace: *mut core::ffi::c_void = std::ptr::null_mut();
        // SAFETY: `dacl` is the valid ACL above; GetAce checks `i` against the
        // ACL itself and fails rather than read past it; `ace` is a valid out
        // pointer. On success the pointer it sets lies inside `sd`.
        if unsafe { GetAce(dacl, i, &mut ace) } == 0 || ace.is_null() {
            return Err("its access list couldn't be read".into());
        }
        // SAFETY: GetAce returned a non-null pointer to an ACE inside `sd`
        // (alive until `_sd` drops). Every ACE starts with a 4-byte ACE_HEADER
        // and ACEs are DWORD-aligned within an ACL, so the reference is in
        // bounds and aligned; nothing writes `sd` while it is borrowed.
        let header = unsafe { &*(ace as *const ACE_HEADER) };
        if header.AceType == 0 || header.AceType == 1 {
            // ACCESS_ALLOWED / ACCESS_DENIED share this layout.
            let ap = ace as *const ACCESS_ALLOWED_ACE;
            // SAFETY: types 0 and 1 (ACCESS_ALLOWED_ACE_TYPE,
            // ACCESS_DENIED_ACE_TYPE) both have the ACCESS_ALLOWED_ACE layout
            // (header, mask, SID starting at SidStart), and the kernel only
            // stores ACEs whose AceSize covers that and the SID; DWORD
            // alignment as above.
            let a = unsafe { &*ap };
            // SAFETY: `ap` is the in-bounds ACE pointer above, so the field
            // address is too. Derived from the raw ACE pointer (not from `&a`)
            // so the pointer may cover the whole variable-length SID, which
            // sid_string reads while `sd` is still alive.
            let sid_ptr = unsafe { std::ptr::addr_of!((*ap).SidStart) };
            let sid = sid_string(sid_ptr as *mut core::ffi::c_void)?;
            aces.push(Ace { kind: header.AceType, flags: header.AceFlags, mask: a.Mask, sid });
        } else {
            // Kept so the comparison fails: Warden never sets other types.
            aces.push(Ace { kind: header.AceType, flags: header.AceFlags, mask: 0, sid: String::new() });
        }
    }
    Ok(Acl { owner: sid_string(owner)?, protected: control & SE_DACL_PROTECTED != 0, aces })
}

/// Set the protected owner and access list on an open handle (WRITE_DAC and
/// WRITE_OWNER), not inheriting anything from above.
fn set_protected(h: HANDLE, dir: bool) -> Result<(), String> {
    use windows_sys::Win32::Security::Authorization::{SetSecurityInfo, SE_FILE_OBJECT};
    use windows_sys::Win32::Security::{
        GetSecurityDescriptorDacl, GetSecurityDescriptorOwner, ACL as WinAcl, DACL_SECURITY_INFORMATION,
        OWNER_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
    };
    let sd = sd_from_sddl(&sddl(dir))?;
    let mut owner: *mut core::ffi::c_void = std::ptr::null_mut();
    let mut dacl: *mut WinAcl = std::ptr::null_mut();
    let (mut defaulted, mut present) = (0, 0);
    // SAFETY: `sd` is the valid self-relative descriptor `sd_from_sddl`
    // built, alive until this function returns. The out pointers of
    // GetSecurityDescriptorOwner/Dacl are valid locals; on success `owner`
    // and `dacl` point into `sd` and are used only by SetSecurityInfo below,
    // while `sd` lives (SetSecurityInfo copies them onto the object). `h` is
    // a handle the caller holds open with WRITE_DAC and WRITE_OWNER; a bad
    // handle makes the call fail, not touch memory. Group and SACL are null
    // because they aren't being set.
    let rc = unsafe {
        if GetSecurityDescriptorOwner(sd.0, &mut owner, &mut defaulted) == 0
            || GetSecurityDescriptorDacl(sd.0, &mut present, &mut dacl, &mut defaulted) == 0
            || present == 0
            // A present but null DACL would give everyone full access.
            || dacl.is_null()
        {
            return Err("couldn't build the protected permissions".into());
        }
        SetSecurityInfo(
            h,
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            owner,
            std::ptr::null_mut(),
            dacl,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        return Err(format!("couldn't set its permissions (error {rc})"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Where the copy lives
// ---------------------------------------------------------------------------

/// `presentmon` inside the folder Warden is installed in (the one the helper
/// runs from), once that folder passes the install-folder check: locked to
/// administrators like Program Files, also when Warden is installed
/// elsewhere (`D:\Warden`), and removed with Warden by the uninstaller.
#[cfg(not(test))]
pub fn protected_dir() -> Result<PathBuf, String> {
    let off = "so benchmarking stays off.";
    let exe = std::env::current_exe().map_err(|e| format!("Warden couldn't find its own folder ({e}), {off}"))?;
    let dir = exe.parent().ok_or_else(|| format!("Warden couldn't find its own folder, {off}"))?;
    crate::protected::install_dir::verify(dir)
        .map_err(|e| format!("Warden's install folder isn't protected ({e}), {off}"))?;
    Ok(dir.join(crate::protected::install_dir::PRESENTMON_DIR))
}

/// Tests (Windows Sandbox only) run from the build folder, not an install:
/// `%ProgramFiles%\Warden\presentmon`, from the Known Folder API.
#[cfg(test)]
pub fn protected_dir() -> Result<PathBuf, String> {
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
    let pf = crate::util::known_folder(&FOLDERID_ProgramFiles)
        .ok_or("Warden couldn't find the Program Files folder, so benchmarking stays off.")?;
    Ok(pf.join("Warden").join(crate::protected::install_dir::PRESENTMON_DIR))
}

const NEEDS_ADMIN: &str = "Setting up PresentMon needs administrator rights. Nothing was changed.";

// ---------------------------------------------------------------------------
// Staging
// ---------------------------------------------------------------------------

/// The result of a successful [`stage`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Staged {
    pub path: PathBuf,
    pub build: TestedBuild,
}

impl Staged {
    pub fn message(&self) -> String {
        format!(
            "PresentMon {} (tested with Warden) is ready. Warden runs only its protected copy in {}.",
            self.build.version,
            self.path.parent().map(|p| p.display().to_string()).unwrap_or_default()
        )
    }
}

/// Copy a listed Intel PresentMon from `source` (anywhere on this PC) into the
/// protected folder. Helper only (administrator). Every failure is refused
/// with its reason and leaves benchmarking off.
pub fn stage(source: &Path) -> Result<Staged, String> {
    if !crate::util::is_admin() {
        return Err(NEEDS_ADMIN.into());
    }
    stage_into(source, &protected_dir()?, &presentmon::allowlist())
}

/// A source path the helper will open: a full path on a drive letter (not a
/// network or device path), no `.` or `..`, with a file name, no `:` after
/// the drive (alternate data streams) and no DOS device name (`CON`, `NUL`,
/// `COM1`, ...) in any part. Pure.
pub fn source_path_problem(p: &Path) -> Option<&'static str> {
    use std::path::{Component, Prefix};
    let mut comps = p.components();
    match comps.next() {
        Some(Component::Prefix(pre)) if matches!(pre.kind(), Prefix::Disk(_)) => {}
        _ => return Some("it isn't a full path on one of this PC's drives"),
    }
    if !matches!(comps.next(), Some(Component::RootDir)) {
        return Some("it isn't a full path on one of this PC's drives");
    }
    // Checked on the text too: `Path::components` drops `.` in the middle.
    let text = p.as_os_str().to_string_lossy();
    if comps.clone().any(|c| matches!(c, Component::CurDir | Component::ParentDir))
        || text.split(['\\', '/']).any(|s| s == "." || s == "..")
    {
        return Some("it isn't a plain path");
    }
    for c in comps {
        let part = c.as_os_str().to_string_lossy();
        if part.contains(':') {
            return Some("it names a stream inside a file");
        }
        if is_dos_device_name(&part) {
            return Some("it names a device, not a file");
        }
    }
    if p.file_name().is_none() {
        return Some("it isn't a file");
    }
    None
}

/// A name Windows maps to a device whatever folder it is in: `CON`, `PRN`,
/// `AUX`, `NUL`, `COM0`-`COM9`, `LPT0`-`LPT9` (also with superscript digits),
/// `CONIN$`, `CONOUT$`, with or without an extension or trailing dots and
/// spaces, in any letter case. Pure.
pub fn is_dos_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or("").trim_end_matches([' ', '.']).to_ascii_uppercase();
    if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") {
        return true;
    }
    let mut chars = stem.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: String = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && (matches!(rest.as_str(), "\u{b9}" | "\u{b2}" | "\u{b3}")
            || (rest.len() == 1 && rest.chars().all(|c| c.is_ascii_digit())))
}

/// A local drive (fixed or removable), not a network share.
fn on_local_drive(p: &Path) -> bool {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(pre)) = p.components().next() else { return false };
    let Prefix::Disk(letter) = pre.kind() else { return false };
    let root: Vec<u16> = format!("{}:\\", letter as char).encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: `root` is a NUL-terminated UTF-16 string ("X:\") that lives
    // across the call; GetDriveTypeW only reads it.
    let t = unsafe { windows_sys::Win32::Storage::FileSystem::GetDriveTypeW(root.as_ptr()) };
    t == 2 || t == 3 // DRIVE_REMOVABLE, DRIVE_FIXED
}

/// The helper's reply for any source it won't use before the file is known
/// to be Intel's: it never says whether the file exists, why it couldn't be
/// read or who signed it (the helper runs as an administrator, so its answers
/// must not reveal anything about files the user couldn't read). The window's
/// own check, made as the user, gives the specific reason.
pub const SOURCE_REFUSED: &str = "Warden can't use that file, so benchmarking stays off. Choose Intel's own \
                                  PresentMon file (PresentMon-<version>-x64.exe) from an ordinary folder on this PC, \
                                  such as Downloads. Nothing was changed.";

/// Read the user's file once and decide (bytes, verdict). The folders on the
/// way are locked and must be real folders (no link can redirect the open),
/// and the file is opened without following a link, with no write or delete
/// sharing, so the bytes hashed and the signature checked are the same file.
/// Every refusal is [`SOURCE_REFUSED`], except for a file validly signed by
/// Intel, whose verdict text (not on the list, older than 2.3.1, bundled with
/// another vendor) is given.
fn read_source(source: &Path, list: &[TestedBuild]) -> Result<(Vec<u8>, TestedBuild), String> {
    if source_path_problem(source).is_some() || !on_local_drive(source) {
        return Err(SOURCE_REFUSED.into());
    }
    let parent = source.parent().ok_or(SOURCE_REFUSED)?;
    let _chain = safe_fs::lock_chain(parent).map_err(|_| SOURCE_REFUSED.to_string())?;
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(source)
        .map_err(|_| SOURCE_REFUSED.to_string())?;
    let i = safe_fs::info(file.as_raw_handle() as _).map_err(|_| SOURCE_REFUSED.to_string())?;
    if i.attrs & (REPARSE | DIRECTORY) != 0 || i.links != 1 {
        return Err(SOURCE_REFUSED.into());
    }
    let r = presentmon::read_and_verify(&file, source, presentmon::MAX_EXE_BYTES)
        .map_err(|_| SOURCE_REFUSED.to_string())?;
    let intel = matches!(&r.signature, presentmon::Signature::Valid { signer } if presentmon::is_intel_signer(signer));
    match presentmon::judge_with(source, &r.signature, Some(&r.sha256), list) {
        Verdict::Tested(_) => {
            let build = presentmon::lookup(list, &r.sha256).ok_or(SOURCE_REFUSED)?;
            Ok((r.bytes, build))
        }
        v if intel => Err(v.text()),
        _ => Err(SOURCE_REFUSED.into()),
    }
}

fn setup_failed(why: &str) -> String {
    format!("Warden couldn't set up its protected PresentMon folder ({why}), so benchmarking stays off.")
}

/// Stage into `dir` (the protected folder; tests pass Sandbox paths).
pub(crate) fn stage_into(source: &Path, dir: &Path, list: &[TestedBuild]) -> Result<Staged, String> {
    // 1. The source, decided before anything is created.
    let (bytes, build) = read_source(source, list)?;

    // 2. The folder: `Warden` (created like the installer does if missing),
    // every folder from the drive root down locked and real, then
    // `presentmon` created or checked with the protected access list.
    let parent = dir.parent().filter(|p| p.file_name().is_some()).ok_or_else(|| setup_failed("no parent folder"))?;
    if safe_fs::open_no_follow(parent, FILE_READ_ATTRIBUTES, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
        .map_err(|e| setup_failed(&e.to_string()))?
        .is_none()
    {
        crate::protected::create_with_sddl(parent, crate::protected::DIR_SDDL, false).map_err(|e| setup_failed(&e))?;
    }
    let _chain = safe_fs::lock_chain(parent).map_err(|e| setup_failed(&e.to_string()))?;
    let _dir = prepare_dir(dir).map_err(|e| setup_failed(&e))?;
    clear_strays(dir).map_err(|e| setup_failed(&e))?;

    // 3. Write the temp file with the protected access list, flushed.
    let tmp = dir.join(TMP_NAME);
    let final_path = dir.join(EXE_NAME);
    write_protected_file(&tmp, &bytes).map_err(|e| {
        let _ = safe_fs::remove_entry(&tmp);
        setup_failed(&e)
    })?;

    // 4. Rename into place under the fixed name.
    move_replace(&tmp, &final_path).map_err(|e| {
        let _ = safe_fs::remove_entry(&tmp);
        setup_failed(&e)
    })?;

    // 5. Independently: re-open from disk, re-hash, re-verify.
    drop(bytes);
    let held = open_verified(dir, list).map_err(|p| match p {
        Problem::Missing => setup_failed("the copy disappeared"),
        Problem::Changed(d) | Problem::Unsafe(d) => format!(
            "The copy of PresentMon didn't pass Warden's check after copying ({d}), so benchmarking stays off. Nothing \
             was run."
        ),
    })?;
    if held.build != build {
        return Err(setup_failed("the copy isn't the build that was checked"));
    }
    Ok(Staged { path: held.path.clone(), build })
}

/// Create the protected folder with the protected access list, or check an
/// existing one. Permissions are never changed on a folder that already
/// exists (another account could already hold it open with rights that
/// survive a change, as for the install folder): an existing folder must be
/// a real folder (not a link or junction) with exactly Warden's owner and
/// access list, or it is refused. The returned handle holds it in place.
fn prepare_dir(dir: &Path) -> Result<safe_fs::Handle, String> {
    let access = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL;
    let open = || {
        safe_fs::open_no_follow(dir, access, FILE_SHARE_READ | FILE_SHARE_WRITE)
            .map_err(|e| format!("{} couldn't be opened: {e}", dir.display()))
    };
    let h = match open()? {
        Some(h) => h,
        None => {
            // Created with the protected list from the start (one step).
            crate::protected::create_with_sddl(dir, &sddl(true), true)?;
            open()?.ok_or_else(|| format!("{} disappeared", dir.display()))?
        }
    };
    let i = safe_fs::info(h.0).map_err(|e| e.to_string())?;
    if i.attrs & REPARSE != 0 {
        return Err(format!("{} is a link or junction to another location", dir.display()));
    }
    if i.attrs & DIRECTORY == 0 {
        return Err(format!("{} isn't a folder", dir.display()));
    }
    if let Some(p) = acl_problem(&read_acl(h.0)?, true) {
        return Err(format!(
            "{} already exists, but {p}; Warden never changes an existing folder's permissions. Remove that folder \
             as an administrator, then try again",
            dir.display()
        ));
    }
    Ok(h)
}

/// Remove anything in the protected folder other than the copy (a leftover
/// temp file, or a file put there while an older folder wasn't protected,
/// such as a DLL PresentMon would load). Links are removed, never followed; a
/// real subfolder is refused.
fn clear_strays(dir: &Path) -> Result<(), String> {
    let all = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    for e in std::fs::read_dir(dir).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        if e.file_name().to_string_lossy().eq_ignore_ascii_case(EXE_NAME) {
            continue;
        }
        let p = e.path();
        if let Some(h) = safe_fs::open_no_follow(&p, FILE_READ_ATTRIBUTES, all).map_err(|e| e.to_string())? {
            let i = safe_fs::info(h.0).map_err(|e| e.to_string())?;
            if i.attrs & DIRECTORY != 0 && i.attrs & REPARSE == 0 {
                return Err(format!("{} holds a folder, {}", dir.display(), p.display()));
            }
        }
        safe_fs::remove_entry(&p).map_err(|e| format!("{} couldn't be removed: {e}", p.display()))?;
    }
    Ok(())
}

/// Create `path` new (never following or replacing anything) with the
/// protected access list from the start, write `bytes`, flush, and set the
/// access list again explicitly on the handle.
fn write_protected_file(path: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE};
    let sd = sd_from_sddl(&sddl(false))?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0,
        bInheritHandle: 0,
    };
    let w = safe_fs::wide(path);
    // SAFETY: `w` is a NUL-terminated path that lives across the call. `sa`
    // is fully initialised with nLength set to its size, and its descriptor
    // `sd` stays alive until this function returns (CreateFileW copies it
    // onto the new file). The template handle may be null. The result is
    // checked against INVALID_HANDLE_VALUE before it is used. Share 0:
    // nobody else opens it meanwhile.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_GENERIC_WRITE | READ_CONTROL | WRITE_DAC | WRITE_OWNER,
            0,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(format!("{} couldn't be created: {}", path.display(), std::io::Error::last_os_error()));
    }
    // SAFETY: `h` is a valid (not INVALID_HANDLE_VALUE) file handle that
    // CreateFileW just returned and nothing else holds or closes, so the
    // File can take sole ownership and close it once on drop, as
    // from_raw_handle requires.
    let mut f = unsafe { File::from_raw_handle(h as _) };
    f.write_all(bytes)
        .and_then(|_| f.sync_all())
        .map_err(|e| format!("{} couldn't be written: {e}", path.display()))?;
    set_protected(f.as_raw_handle() as _, false)?;
    if let Some(p) = acl_problem(&read_acl(f.as_raw_handle() as _)?, false) {
        return Err(format!("{}: {p}", path.display()));
    }
    Ok(())
}

fn move_replace(from: &Path, to: &Path) -> Result<(), String> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let (f, t) = (safe_fs::wide(from), safe_fs::wide(to));
    // SAFETY: `f` and `t` are NUL-terminated paths that live across the call;
    // MoveFileExW only reads them. (A move replaces a link itself, never its
    // target.)
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(format!(
            "{} couldn't be put in place (is PresentMon running?): {}",
            to.display(),
            std::io::Error::last_os_error()
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Verification of the protected copy (staging step 5 and every launch)
// ---------------------------------------------------------------------------

/// Why the protected copy can't be used.
#[derive(Debug)]
enum Problem {
    Missing,
    /// The bytes or signature no longer match a listed build.
    Changed(String),
    /// The folder or file isn't protected as it should be.
    Unsafe(String),
}

impl Problem {
    fn launch_message(&self) -> String {
        match self {
            Problem::Missing => "Warden's protected copy of PresentMon is missing, so benchmarking stays off. Nothing \
                                 was run."
                .into(),
            Problem::Changed(d) => format!("{} ({d})", presentmon::CHANGED),
            Problem::Unsafe(d) => format!(
                "Warden's protected PresentMon folder failed a safety check ({d}), so benchmarking stays off. Nothing \
                 was run."
            ),
        }
    }
}

/// The protected copy, checked and held: the folder chain locked (nothing on
/// the path can be renamed or swapped) and the file open for reading with
/// only read sharing (nobody can write, rename, replace or delete it).
struct Held {
    _chain: safe_fs::Handle,
    _file: File,
    path: PathBuf,
    build: TestedBuild,
}

/// Open the protected copy from disk and check everything again.
fn open_verified(dir: &Path, list: &[TestedBuild]) -> Result<Held, Problem> {
    let chain = safe_fs::lock_chain(dir).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => Problem::Missing,
        _ => Problem::Unsafe(e.to_string()),
    })?;
    let dacl = read_acl(chain.0).map_err(Problem::Unsafe)?;
    if let Some(p) = acl_problem(&dacl, true) {
        return Err(Problem::Unsafe(format!("{}: {p}", dir.display())));
    }
    for e in std::fs::read_dir(dir).map_err(|e| Problem::Unsafe(e.to_string()))? {
        let name = e.map_err(|e| Problem::Unsafe(e.to_string()))?.file_name();
        if !name.to_string_lossy().eq_ignore_ascii_case(EXE_NAME) {
            return Err(Problem::Unsafe(format!("{} also holds {}", dir.display(), name.to_string_lossy())));
        }
    }
    let path = dir.join(EXE_NAME);
    let file = std::fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&path)
        .map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => Problem::Missing,
            _ => Problem::Unsafe(format!("{} couldn't be opened: {e}", path.display())),
        })?;
    let i = safe_fs::info(file.as_raw_handle() as _).map_err(|e| Problem::Unsafe(e.to_string()))?;
    if i.attrs & (REPARSE | DIRECTORY) != 0 || i.links != 1 {
        return Err(Problem::Unsafe(format!("{} isn't an ordinary file", path.display())));
    }
    let facl = read_acl(file.as_raw_handle() as _).map_err(Problem::Unsafe)?;
    if let Some(p) = acl_problem(&facl, false) {
        return Err(Problem::Unsafe(format!("{}: {p}", path.display())));
    }
    let r = presentmon::read_and_verify(&file, &path, presentmon::MAX_EXE_BYTES).map_err(Problem::Changed)?;
    let verdict = presentmon::judge_with(&path, &r.signature, Some(&r.sha256), list);
    let Some(build) = verdict.usable().then(|| presentmon::lookup(list, &r.sha256)).flatten() else {
        return Err(Problem::Changed(verdict.text()));
    };
    Ok(Held { _chain: chain, _file: file, path, build })
}

// ---------------------------------------------------------------------------
// Launch: the only place PresentMon is started
// ---------------------------------------------------------------------------

/// A started PresentMon.
#[allow(dead_code)] // Read by the capture lifecycle, which isn't built yet (review items 4-8).
pub struct Launched {
    process: safe_fs::Handle,
    pub pid: u32,
    pub build: TestedBuild,
}

#[allow(dead_code)] // As above.
impl Launched {
    /// Wait up to `ms` for it to end; its exit code, or None if still running.
    pub fn wait(&self, ms: u32) -> Option<u32> {
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, WaitForSingleObject};
        // SAFETY: `self.process` owns the process handle from process
        // creation (PROCESS_ALL_ACCESS, so SYNCHRONIZE and query rights),
        // open for as long as `self` lives. WaitForSingleObject takes no
        // pointers; `code` is a valid out pointer for GetExitCodeProcess.
        unsafe {
            if WaitForSingleObject(self.process.0, ms) != 0 {
                return None;
            }
            let mut code = 0u32;
            (GetExitCodeProcess(self.process.0, &mut code) != 0).then_some(code)
        }
    }
}

/// Start Warden's protected, verified copy of PresentMon with `args`. The
/// arguments are built by Warden (the capture lifecycle, a later owner
/// decision), never passed through from the window. Helper only.
///
/// **Required before the capture lifecycle uses `launch_verified`** (security
/// review 2026-12-17; not implemented yet, so nothing may call this until
/// they are):
/// - (a) PresentMon's output goes only to a helper-created, administrators-only
///   folder checked with [`safe_fs::lock_chain`]: it runs as an administrator
///   and would follow links planted in a user-writable folder. A guard must
///   ensure the arguments never contain a path in a user folder.
/// - (b) Start it suspended, inside a job object with
///   `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`, then resume it, so it can never
///   outlive the helper.
/// - (c) Give it an explicit minimal environment block (not the helper's), and
///   `PROC_THREAD_ATTRIBUTE_MITIGATION_POLICY` with
///   `IMAGE_LOAD_PREFER_SYSTEM32`, `IMAGE_LOAD_NO_REMOTE` and
///   `IMAGE_LOAD_NO_LOW_LABEL`.
#[allow(dead_code)] // Its caller, the capture lifecycle, isn't built yet (review items 4-8).
pub fn launch_verified(args: &[OsString]) -> Result<Launched, String> {
    if !crate::util::is_admin() {
        return Err("Starting PresentMon needs administrator rights. Nothing was run.".into());
    }
    launch_in(&protected_dir()?, args, &presentmon::allowlist(), &mut |_| {})
}

/// [`launch_verified`] for a given folder and list. `before_start` runs
/// after every check, while the handles are held, just before the process
/// is created (tests use it to try swapping the file; production passes a
/// no-op).
pub(crate) fn launch_in(
    dir: &Path,
    args: &[OsString],
    list: &[TestedBuild],
    before_start: &mut dyn FnMut(&Path),
) -> Result<Launched, String> {
    let held = open_verified(dir, list).map_err(|p| p.launch_message())?;
    before_start(&held.path);
    let (process, pid) = spawn_held(&held.path, dir, args)?;
    // The process has started: only now may the file be released.
    let build = held.build;
    drop(held);
    Ok(Launched { process, pid, build })
}

/// CreateProcessW on exactly `exe` (no search), no window, no inherited
/// handles. The caller holds `exe` open (read sharing only) across this call.
fn spawn_held(exe: &Path, cwd: &Path, args: &[OsString]) -> Result<(safe_fs::Handle, u32), String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW,
    };
    let mut cmd = command_line(exe, args)?;
    let app = safe_fs::wide(exe);
    let dir = safe_fs::wide(cwd);
    // SAFETY: STARTUPINFOW is a plain C struct (integers, nullable pointers
    // and handles); all-zero is a valid value meaning "nothing set", and cb
    // is set to its size next.
    let mut si: STARTUPINFOW = unsafe { std::mem::zeroed() };
    si.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
    // SAFETY: PROCESS_INFORMATION is two handles and two u32s; all-zero is
    // valid. It is only an output, read after a successful call.
    let mut pi: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `app` and `dir` are NUL-terminated paths and `cmd` is a mutable,
    // NUL-terminated buffer (`command_line` ends it with 0 and keeps it under
    // 32,767 characters), as CreateProcessW requires since it may write into
    // the command line; all three live across the call. Null process/thread
    // attributes and environment are allowed (defaults; the environment is
    // inherited). `si` is initialised with cb set; `pi` is a valid out
    // pointer whose handles become ours on success.
    let ok = unsafe {
        CreateProcessW(
            app.as_ptr(),
            cmd.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            std::ptr::null(),
            dir.as_ptr(),
            &si,
            &mut pi,
        )
    };
    if ok == 0 {
        return Err(format!("PresentMon couldn't be started ({}). Nothing was run.", std::io::Error::last_os_error()));
    }
    // SAFETY: the call succeeded, so `pi.hThread` is a new, valid thread
    // handle that only we hold; it isn't needed, and nothing else closes it,
    // so CloseHandle runs once on it. (`pi.hProcess` moves to the Handle.)
    unsafe { CloseHandle(pi.hThread) };
    Ok((safe_fs::Handle(pi.hProcess), pi.dwProcessId))
}

/// The command line: the exe path quoted, then each argument quoted as the
/// Microsoft C runtime parses it. Pure. Refuses NUL characters.
pub(crate) fn command_line(exe: &Path, args: &[OsString]) -> Result<Vec<u16>, String> {
    use std::os::windows::ffi::OsStrExt;
    let mut out: Vec<u16> = Vec::new();
    let exe: Vec<u16> = exe.as_os_str().encode_wide().collect();
    if exe.contains(&('"' as u16)) {
        return Err("The PresentMon path can't be quoted. Nothing was run.".into());
    }
    out.push('"' as u16);
    out.extend_from_slice(&exe);
    out.push('"' as u16);
    for a in args {
        let a: Vec<u16> = a.encode_wide().collect();
        out.push(' ' as u16);
        push_arg(&mut out, &a);
    }
    if out.contains(&0) {
        return Err("A PresentMon argument holds a NUL character. Nothing was run.".into());
    }
    if out.len() >= 32_767 {
        return Err("The PresentMon command line is too long. Nothing was run.".into());
    }
    out.push(0);
    Ok(out)
}

fn push_arg(out: &mut Vec<u16>, arg: &[u16]) {
    let (bs, quote, space, tab) = ('\\' as u16, '"' as u16, ' ' as u16, '\t' as u16);
    let needs = arg.is_empty() || arg.iter().any(|&c| c == space || c == tab || c == quote);
    if !needs {
        out.extend_from_slice(arg);
        return;
    }
    out.push(quote);
    let mut backslashes = 0usize;
    for &c in arg {
        if c == bs {
            backslashes += 1;
        } else {
            if c == quote {
                // Double the backslashes before a quote, then escape the quote.
                out.extend(std::iter::repeat_n(bs, backslashes + 1));
            }
            backslashes = 0;
        }
        out.push(c);
    }
    // Backslashes before the closing quote are doubled.
    out.extend(std::iter::repeat_n(bs, backslashes));
    out.push(quote);
}

#[cfg(test)]
mod tests;
