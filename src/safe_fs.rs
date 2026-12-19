//! File operations that never follow links, for code an elevated Warden runs.
//!
//! An elevated Warden still writes to folders the signed-in user controls
//! (`%LOCALAPPDATA%\Warden`, `%TEMP%`). Any program the user runs can put a
//! link there: a symbolic link, a hard link, or a junction (also one into an
//! object-manager directory). Followed by an elevated write, copy or rename,
//! such a link turns it into a write to a file the user couldn't otherwise
//! touch. So every write here:
//!
//! - holds the parent folder open without `FILE_SHARE_DELETE`, so it can't be
//!   renamed, replaced or deleted while the write happens, and Windows also
//!   refuses to rename any folder above it (tested:
//!   `a_locked_folder_and_the_folders_above_it_cant_be_renamed`);
//! - when elevated, takes that lock hand over hand from the drive root down
//!   ([`lock_chain`]), refusing any folder on the way that is a link, so the
//!   folder locked is the one at the path and no link can be swapped in later;
//! - deletes a stale temp entry without following it, then creates the temp
//!   file with `CREATE_NEW` and `FILE_FLAG_OPEN_REPARSE_POINT`. If anything
//!   reappears at that name in between, the create fails;
//! - moves the temp file into place. A move replaces a link itself, never its
//!   target.
//!
//! Reads that feed elevated decisions use [`read_plain_file`]: one handle, no
//! link followed, refused unless it's an ordinary file with a single name.
#![deny(clippy::undocumented_unsafe_blocks)]

use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileDispositionInfo, GetFileInformationByHandle, MoveFileExW, SetFileInformationByHandle,
    BY_HANDLE_FILE_INFORMATION, DELETE, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, OPEN_EXISTING, READ_CONTROL,
};

pub(crate) const REPARSE: u32 = 0x400; // FILE_ATTRIBUTE_REPARSE_POINT
pub(crate) const DIRECTORY: u32 = 0x10; // FILE_ATTRIBUTE_DIRECTORY
const SHARE_ALL: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
/// Others may read and write, but not rename or delete, while it's held.
const SHARE_NO_DELETE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

pub(crate) struct Handle(pub(crate) HANDLE);
impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: every Handle is built from a handle that was just checked to
        // be valid and is owned by nothing else (`open_no_follow`: not
        // INVALID_HANDLE_VALUE; pmtrust: the process handle of a successful
        // process creation), and a Handle whose raw value is moved elsewhere
        // is forgotten, not dropped (`read_plain_file`). So CloseHandle runs
        // exactly once, on an open handle.
        unsafe { CloseHandle(self.0) };
    }
}

pub(crate) fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain(std::iter::once(0)).collect()
}

fn other(msg: String) -> io::Error {
    io::Error::other(msg)
}

#[cfg(test)]
thread_local! {
    static TEST_STRICT: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

/// Tests: force the elevated-only checks on or off for this thread.
#[cfg(test)]
pub fn set_test_strict(v: Option<bool>) {
    TEST_STRICT.with(|s| s.set(v));
}

/// The folder-above checks matter only when elevated: unelevated, a link can
/// only lead somewhere the user could write anyway, and refusing would break
/// setups that legitimately move AppData with a junction.
fn strict() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_STRICT.with(|s| s.get()) {
        return v;
    }
    crate::util::is_admin()
}

/// Open `path` without following a link at its last component. `Ok(None)`:
/// nothing there.
pub(crate) fn open_no_follow(path: &Path, access: u32, share: u32) -> io::Result<Option<Handle>> {
    let w = wide(path);
    // SAFETY: `w` is a NUL-terminated path that lives across the call; null
    // security attributes and template are allowed by CreateFileW. The result
    // is checked against INVALID_HANDLE_VALUE before `Handle` takes it.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            share,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        let e = io::Error::last_os_error();
        let code = e.raw_os_error().unwrap_or(0) as u32;
        if code == ERROR_FILE_NOT_FOUND || code == ERROR_PATH_NOT_FOUND {
            return Ok(None);
        }
        return Err(e);
    }
    Ok(Some(Handle(h)))
}

pub(crate) struct Info {
    pub attrs: u32,
    pub links: u32,
    /// The file's identity: volume serial number and file index. Two handles
    /// with the same id are the same file, whatever paths led to them.
    pub id: (u32, u64),
}

pub(crate) fn info(h: HANDLE) -> io::Result<Info> {
    // SAFETY: BY_HANDLE_FILE_INFORMATION is plain integers and FILETIMEs;
    // all-zero is a valid value.
    let mut i: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: `i` is a valid, correctly typed out struct for
    // GetFileInformationByHandle. `h` is a handle the caller keeps open
    // across the call; a wrong or closed handle only makes the call fail.
    if unsafe { GetFileInformationByHandle(h, &mut i) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(Info {
        attrs: i.dwFileAttributes,
        links: i.nNumberOfLinks,
        id: (i.dwVolumeSerialNumber, (u64::from(i.nFileIndexHigh) << 32) | u64::from(i.nFileIndexLow)),
    })
}

/// Hold a real folder (not a link) open so that it can't be renamed, replaced
/// or deleted, and no folder above it can be renamed, until the handle is
/// dropped. `Ok(None)`: missing. The handle can also read its permissions.
pub(crate) fn lock_dir(path: &Path) -> io::Result<Option<Handle>> {
    // FILE_LIST_DIRECTORY matters: Windows only enforces sharing against a
    // handle opened for data access, not for attributes alone.
    let access = FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | READ_CONTROL;
    let Some(h) = open_no_follow(path, access, SHARE_NO_DELETE)? else {
        return Ok(None);
    };
    let i = info(h.0)?;
    if i.attrs & REPARSE != 0 {
        return Err(other(format!("{} is a link or junction to another location", path.display())));
    }
    if i.attrs & DIRECTORY == 0 {
        return Err(other(format!("{} isn't a folder", path.display())));
    }
    Ok(Some(h))
}

/// Lock `dir` and, on the way, check every folder above it, hand over hand
/// from the drive root down: each folder is locked (and refused if it's a
/// link) while the one above it is still locked, and only then is the upper
/// lock released, because a locked folder keeps every folder above it from
/// being renamed. So each open, though made by full path, can only resolve
/// through folders already locked and found real, and no junction swapped in
/// or out at any moment can redirect it (audit A2-05: locking the parent first
/// and checking the folders above afterwards could lock a junction's target
/// while the folders actually on the path stayed free to change).
pub(crate) fn lock_chain(dir: &Path) -> io::Result<Handle> {
    use std::path::Component;
    if dir.components().any(|c| matches!(c, Component::CurDir | Component::ParentDir)) {
        return Err(other(format!("{} isn't a plain folder path", dir.display())));
    }
    // Drive roots (no file name) can't be links or be renamed.
    let mut chain: Vec<&Path> = dir.ancestors().filter(|a| a.file_name().is_some()).collect();
    chain.reverse();
    let mut held: Option<Handle> = None;
    for a in chain {
        let h = lock_dir(a)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} doesn't exist", a.display())))?;
        // Assigning drops the upper lock only now that this one protects it.
        held = Some(h);
    }
    held.ok_or_else(|| other(format!("{} has no folder to lock", dir.display())))
}

/// Lock the folder `path` is in, so it can't be renamed, replaced or deleted
/// until the handle is dropped. Elevated, the lock is taken by
/// [`lock_chain`], so the folder and every folder above it are also real
/// folders, not links, and stay so.
pub(crate) fn lock_parent(path: &Path) -> io::Result<Handle> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| other(format!("{} has no folder", path.display())))?;
    if strict() {
        return lock_chain(parent);
    }
    lock_dir(parent)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} doesn't exist", parent.display())))
}

fn dispose(h: &Handle) -> io::Result<()> {
    let d = FILE_DISPOSITION_INFO { DeleteFile: 1 };
    // SAFETY: `h` is an open Handle (callers open it with DELETE) borrowed
    // across the call. For FileDispositionInfo, SetFileInformationByHandle
    // reads a FILE_DISPOSITION_INFO: `d` is one, alive on this frame, and the
    // size passed is its own size, so the API reads only inside it.
    let ok = unsafe {
        SetFileInformationByHandle(
            h.0,
            FileDispositionInfo,
            &d as *const FILE_DISPOSITION_INFO as *const core::ffi::c_void,
            std::mem::size_of_val(&d) as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Remove the entry at `path` itself (a file, or a link of any kind), never
/// what a link points to. Missing is fine; a real folder is refused.
pub(crate) fn remove_entry(path: &Path) -> io::Result<()> {
    let Some(h) = open_no_follow(path, DELETE | FILE_READ_ATTRIBUTES, SHARE_ALL)? else {
        return Ok(());
    };
    let i = info(h.0)?;
    if i.attrs & DIRECTORY != 0 && i.attrs & REPARSE == 0 {
        return Err(other(format!("{} is a folder", path.display())));
    }
    dispose(&h)
}

/// Delete an ordinary file by handle. Missing is fine. Anything unexpected (a
/// link, a folder, a file with more than one name) is refused and left.
pub(crate) fn delete_plain_file(path: &Path) -> io::Result<()> {
    let Some(h) = open_no_follow(path, DELETE | FILE_READ_ATTRIBUTES, SHARE_ALL)? else {
        return Ok(());
    };
    let i = info(h.0)?;
    if i.attrs & (REPARSE | DIRECTORY) != 0 || i.links != 1 {
        return Err(other(format!("{} isn't an ordinary file, so Warden won't delete it", path.display())));
    }
    dispose(&h)
}

/// Read an ordinary file through one handle, never following a link. `Ok(None)`:
/// missing. A link, a folder, or a file with more than one name (a hard link
/// another program could have made to a file elsewhere) is refused.
pub(crate) fn read_plain_file(path: &Path) -> io::Result<Option<Vec<u8>>> {
    let Some(h) = open_no_follow(path, FILE_GENERIC_READ, FILE_SHARE_READ)? else {
        return Ok(None);
    };
    let i = info(h.0)?;
    if i.attrs & (REPARSE | DIRECTORY) != 0 || i.links != 1 {
        return Err(other(format!("{} isn't an ordinary file, so Warden won't read it", path.display())));
    }
    // SAFETY: `h.0` is a valid file handle from `open_no_follow`, owned only
    // by `h`. Ownership moves to the File (which closes it once on drop), and
    // `h` is forgotten on the next line, with nothing that can panic between,
    // so its Drop never closes the same handle: from_raw_handle's
    // sole-owner requirement holds.
    let f = unsafe { std::fs::File::from_raw_handle(h.0 as _) };
    std::mem::forget(h);
    read_file_capped(f, path, MAX_DATA_FILE_BYTES).map(Some)
}

/// The largest data file Warden reads into memory. Its own records (backups,
/// History, settings, profiles, saved states) are a few megabytes at most; a
/// larger file wasn't written by Warden, and reading it whole could exhaust
/// memory. Refused with [`io::ErrorKind::FileTooLarge`], which every loader
/// handles like any other read error: the file is never saved over.
pub const MAX_DATA_FILE_BYTES: u64 = 64 * 1024 * 1024;

fn too_large(path: &Path, cap: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::FileTooLarge,
        format!("{} is larger than {} MB, so Warden didn't read it", path.display(), cap / (1024 * 1024)),
    )
}

/// Read an open file whole, refusing one over `cap` bytes: by its size
/// first, then by what was actually read (a file that grows meanwhile).
fn read_file_capped(f: std::fs::File, path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    use std::io::Read;
    if f.metadata()?.len() > cap {
        return Err(too_large(path, cap));
    }
    let mut buf = Vec::new();
    f.take(cap + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > cap {
        return Err(too_large(path, cap));
    }
    Ok(buf)
}

/// `std::fs::read` for Warden's data files, refusing one larger than
/// [`MAX_DATA_FILE_BYTES`] before reading it. Follows links as
/// `std::fs::read` does (reads that feed elevated decisions use
/// [`read_user_file`]).
pub fn read_data_file(path: &Path) -> io::Result<Vec<u8>> {
    read_data_file_with_cap(path, MAX_DATA_FILE_BYTES)
}

/// [`read_data_file`] as text without a leading byte-order mark, for small
/// files whose loss costs nothing. None: missing, unreadable, too large or
/// not UTF-8.
pub fn read_data_text(path: &Path) -> Option<String> {
    let t = String::from_utf8(read_data_file(path).ok()?).ok()?;
    Some(crate::backup::strip_bom(t))
}

/// [`read_data_file`] with another limit (tests use a small one).
pub(crate) fn read_data_file_with_cap(path: &Path, cap: u64) -> io::Result<Vec<u8>> {
    read_file_capped(std::fs::File::open(path)?, path, cap)
}

/// Read a file from a folder other programs can change. Elevated, only an
/// ordinary file is read (no link of any kind is followed, see
/// [`read_plain_file`]); unelevated, a link can only lead where the user could
/// read anyway, so it is read normally. Either way a file larger than
/// [`MAX_DATA_FILE_BYTES`] is refused.
pub fn read_user_file(path: &Path) -> io::Result<Vec<u8>> {
    if !strict() {
        return read_data_file(path);
    }
    read_plain_file(path)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} doesn't exist", path.display())))
}

/// Create a new file; fails if anything (file, link, folder) is already at
/// that name, and never follows a link to create its target.
fn create_new(path: &Path) -> io::Result<std::fs::File> {
    std::fs::OpenOptions::new().write(true).create_new(true).custom_flags(FILE_FLAG_OPEN_REPARSE_POINT).open(path)
}

fn tmp_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(".tmp");
    path.with_file_name(name)
}

fn move_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (f, t) = (wide(from), wide(to));
    // SAFETY: `f` and `t` are NUL-terminated paths that live across the call;
    // MoveFileExW only reads them.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Replace `path` in one step: `<name>.tmp` written and flushed, then moved
/// over it with write-through, all while the folder is locked (module docs).
/// The old file stays intact until the move.
pub fn replace_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    replace_file_with(path, |f| f.write_all(bytes))
}

/// [`replace_file`] for content written in pieces.
pub fn replace_file_with(path: &Path, write: impl FnOnce(&mut std::fs::File) -> io::Result<()>) -> io::Result<()> {
    let _lock = lock_parent(path)?;
    let tmp = tmp_path(path);
    remove_entry(&tmp)?;
    let mut f = create_new(&tmp)?;
    let written = write(&mut f).and_then(|_| f.sync_all());
    drop(f);
    if let Err(e) = written {
        let _ = remove_entry(&tmp);
        return Err(e);
    }
    move_replace(&tmp, path).inspect_err(|_| {
        let _ = remove_entry(&tmp);
    })
}

/// Write a new file (never replacing anything already there), flushed.
pub fn write_new_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write;
    let _lock = lock_parent(path)?;
    let mut f = create_new(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Copy an ordinary file to a new name (never replacing anything). The source
/// is read without following links and must be an ordinary file.
pub fn copy_to_new(src: &Path, dst: &Path) -> io::Result<()> {
    let bytes = read_plain_file(src)?
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{} doesn't exist", src.display())))?;
    write_new_file(dst, &bytes)
}

/// Rename `from` to a new name in the same folder (never replacing anything).
/// A link is renamed itself, never its target. (Unused since the 0.7.0 move of
/// older DNS backups was replaced by the clean migration; kept with its test.)
#[allow(dead_code)]
pub fn rename_to_new(from: &Path, to: &Path) -> io::Result<()> {
    let _lock = lock_parent(from)?;
    if from.parent() != to.parent() {
        return Err(other("rename_to_new only renames within one folder".into()));
    }
    let (f, t) = (wide(from), wide(to));
    // SAFETY: `f` and `t` are NUL-terminated paths that live across the call;
    // MoveFileExW only reads them. (No REPLACE flag: fails if `to` exists.)
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Delete a folder and everything in it, for the uninstaller (elevated) on
/// a folder other programs can change. The folder above it is locked for the
/// whole delete (so no folder on the way can be swapped for a link) and,
/// elevated, checked to be a real folder all the way up. The folder itself
/// must not be a link. Links inside it are removed themselves, never what they
/// point to (Rust's `remove_dir_all` doesn't follow them). Missing: Ok.
pub fn remove_tree(dir: &Path) -> io::Result<()> {
    let _lock = lock_parent(dir)?;
    let Some(h) = open_no_follow(dir, FILE_READ_ATTRIBUTES, SHARE_ALL)? else {
        return Ok(());
    };
    if info(h.0)?.attrs & REPARSE != 0 {
        return Err(other(format!("{} is a link or junction, so it was left as it is", dir.display())));
    }
    drop(h);
    std::fs::remove_dir_all(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn scratch(tag: &str) -> Scratch {
        let d = std::env::temp_dir().join(format!("warden-safefs-{tag}-{}", std::process::id()));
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

    /// The property the write path relies on: while a folder is held open
    /// without FILE_SHARE_DELETE, neither it nor any folder above it can be
    /// renamed, so a path checked after taking the lock stays the same path.
    #[test]
    fn a_locked_folder_and_the_folders_above_it_cant_be_renamed() {
        let s = scratch("lock");
        let a = s.0.join("a");
        let b = a.join("b");
        std::fs::create_dir_all(&b).unwrap();
        let lock = lock_dir(&b).unwrap().unwrap();
        assert!(std::fs::rename(&b, a.join("moved")).is_err(), "the locked folder can't be renamed");
        assert!(std::fs::rename(&a, s.0.join("moved")).is_err(), "a folder above it can't be renamed");
        assert!(std::fs::remove_dir(&b).is_err(), "nor deleted");
        drop(lock);
        std::fs::rename(&a, s.0.join("moved")).unwrap();
    }

    /// Audit A2-05: the chain lock holds the folder at the path itself (its
    /// folders above can't be renamed while held), refuses a junction at any
    /// level and paths with `.` or `..`, and releases everything when dropped.
    #[test]
    fn the_chain_lock_holds_the_folder_at_the_path_and_refuses_links() {
        let s = scratch("chain");
        let b = s.0.join("a").join("b");
        std::fs::create_dir_all(&b).unwrap();
        let lock = lock_chain(&b).unwrap();
        assert!(std::fs::rename(s.0.join("a"), s.0.join("moved")).is_err(), "the folder above is held in place");
        assert!(std::fs::rename(&b, s.0.join("a").join("moved")).is_err(), "and the folder itself");
        drop(lock);
        std::fs::rename(s.0.join("a"), s.0.join("moved")).unwrap();

        let target = s.0.join("moved");
        let link = s.0.join("j");
        junction(&link, &target);
        assert!(lock_chain(&link).is_err(), "the folder itself is a junction");
        let e = lock_chain(&link.join("b")).err().unwrap().to_string();
        assert!(e.contains("link or junction"), "a folder above is a junction: {e}");
        assert!(lock_chain(&s.0.join("moved").join("..").join("moved")).is_err(), "'..' refused");
        assert!(lock_chain(&s.0.join("missing")).err().unwrap().kind() == io::ErrorKind::NotFound);
        std::fs::remove_dir(&link).unwrap();
        // Nothing is left locked: the target can be renamed again.
        std::fs::rename(&target, s.0.join("again")).unwrap();
    }

    #[test]
    fn replace_file_round_trip_and_stale_temp_entries() {
        let s = scratch("replace");
        let p = s.0.join("data.json");
        replace_file(&p, b"one").unwrap();
        replace_file(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert!(!s.0.join("data.json.tmp").exists());
        // A stale temp file from an interrupted write is replaced, not appended to.
        std::fs::write(s.0.join("data.json.tmp"), b"half").unwrap();
        replace_file(&p, b"three").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"three");
    }

    /// A junction planted at the temp name points at a folder holding a file
    /// of that name: the junction is removed, the folder it pointed to and the
    /// file in it are untouched.
    #[test]
    fn a_junction_at_the_temp_name_is_removed_not_followed() {
        let s = scratch("tmpjunction");
        let target = s.0.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"keep").unwrap();
        let dir = s.0.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        junction(&dir.join("data.json.tmp"), &target);
        replace_file(&dir.join("data.json"), b"new").unwrap();
        assert_eq!(std::fs::read(dir.join("data.json")).unwrap(), b"new");
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep");
    }

    /// The final name replaced by a move: a junction there makes the write
    /// fail (a move never replaces a folder) and its target is untouched.
    #[test]
    fn a_junction_at_the_final_name_fails_the_write_safely() {
        let s = scratch("finaljunction");
        let target = s.0.join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("keep.txt"), b"keep").unwrap();
        let dir = s.0.join("data");
        std::fs::create_dir_all(&dir).unwrap();
        junction(&dir.join("data.json"), &target);
        assert!(replace_file(&dir.join("data.json"), b"new").is_err());
        assert_eq!(std::fs::read(target.join("keep.txt")).unwrap(), b"keep");
        assert!(!dir.join("data.json.tmp").exists(), "temp cleaned up");
        std::fs::remove_dir(dir.join("data.json")).unwrap();
    }

    /// The redirection that matters most: the data folder itself (or a folder
    /// above it) replaced by a junction. Elevated, the write refuses; the
    /// junction's target gets nothing.
    #[test]
    fn a_junction_above_the_file_is_refused_when_elevated() {
        let s = scratch("parentjunction");
        let target = s.0.join("victim");
        std::fs::create_dir_all(&target).unwrap();
        let link = s.0.join("Warden");
        junction(&link, &target);
        set_test_strict(Some(true));
        assert!(replace_file(&link.join("data.json"), b"x").is_err(), "the folder itself is a junction");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        assert!(replace_file(&link.join("sub").join("data.json"), b"x").is_err(), "a folder above is a junction");
        assert!(write_new_file(&link.join("sub").join("new.json"), b"x").is_err());
        set_test_strict(None);
        assert!(!target.join("data.json").exists() && !target.join("sub").join("data.json").exists());
        assert!(!target.join("sub").join("new.json").exists());
        std::fs::remove_dir(&link).unwrap();
    }

    #[test]
    fn reads_and_deletes_refuse_links_and_extra_names() {
        let s = scratch("plain");
        let real = s.0.join("real.json");
        std::fs::write(&real, b"data").unwrap();
        assert_eq!(read_plain_file(&real).unwrap().unwrap(), b"data");
        assert_eq!(read_plain_file(&s.0.join("missing")).unwrap(), None);
        // A second name for the same file (hard link): refused both ways.
        std::fs::hard_link(&real, s.0.join("alias.json")).unwrap();
        assert!(read_plain_file(&s.0.join("alias.json")).is_err());
        assert!(delete_plain_file(&s.0.join("alias.json")).is_err());
        std::fs::remove_file(s.0.join("alias.json")).unwrap();
        // A junction: refused, target untouched.
        junction(&s.0.join("j"), &s.0);
        assert!(read_plain_file(&s.0.join("j")).is_err());
        assert!(delete_plain_file(&s.0.join("j")).is_err());
        assert!(real.exists());
        remove_entry(&s.0.join("j")).unwrap();
        assert!(real.exists(), "removing the junction leaves its target");
        delete_plain_file(&real).unwrap();
        assert!(!real.exists());
        delete_plain_file(&real).unwrap();
    }

    /// The uninstaller's delete of the per-user folder: links inside it are
    /// removed, never followed; a link in place of the folder or above it is
    /// refused.
    #[test]
    fn remove_tree_never_follows_links() {
        let s = scratch("tree");
        let victim = s.0.join("victim");
        std::fs::create_dir_all(&victim).unwrap();
        std::fs::write(victim.join("keep.txt"), b"keep").unwrap();
        let data = s.0.join("Warden");
        std::fs::create_dir_all(data.join("bench")).unwrap();
        std::fs::write(data.join("backup.json"), b"{}").unwrap();
        junction(&data.join("bench").join("link"), &victim);
        std::fs::hard_link(victim.join("keep.txt"), data.join("hard.txt")).unwrap();
        remove_tree(&data).unwrap();
        assert!(!data.exists());
        assert_eq!(std::fs::read(victim.join("keep.txt")).unwrap(), b"keep");
        remove_tree(&data).unwrap();

        junction(&data, &victim);
        assert!(remove_tree(&data).is_err(), "the folder itself is a junction");
        std::fs::remove_dir(&data).unwrap();

        let above = s.0.join("above");
        junction(&above, &s.0.join("victim"));
        std::fs::create_dir_all(victim.join("Warden")).unwrap();
        set_test_strict(Some(true));
        assert!(remove_tree(&above.join("Warden")).is_err(), "a folder above is a junction");
        set_test_strict(None);
        assert!(victim.join("Warden").exists() && victim.join("keep.txt").exists());
        std::fs::remove_dir(&above).unwrap();
    }

    #[test]
    fn copies_and_renames_never_replace() {
        let s = scratch("copy");
        let a = s.0.join("a.json");
        std::fs::write(&a, b"a").unwrap();
        copy_to_new(&a, &s.0.join("b.json")).unwrap();
        assert!(copy_to_new(&a, &s.0.join("b.json")).is_err(), "never overwrites");
        rename_to_new(&a, &s.0.join("c.json")).unwrap();
        assert!(rename_to_new(&s.0.join("c.json"), &s.0.join("b.json")).is_err());
        assert_eq!(std::fs::read(s.0.join("b.json")).unwrap(), b"a");
    }
}
