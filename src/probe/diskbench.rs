//! User-started storage speed test (v0.6, phase 3).
//!
//! Writes one new temporary file (at most 1 GB) and reads it back, all
//! unbuffered so Windows' cache doesn't flatter the result:
//! - sequential write and read in 1 MB blocks,
//! - 4 KB random reads one at a time (QD1: how quickly a single request is answered),
//! - 4 KB random reads with 32 requests in flight (from 32 threads).
//!
//! Safety: the file is created with CREATE_NEW (never overwrites anything)
//! and FILE_FLAG_DELETE_ON_CLOSE, so Windows deletes it when the last handle
//! closes, even if Warden crashes. On drives other than the system drive it
//! goes into a "Warden speed test" folder that Warden creates. Warden notes
//! that folder in its own data folder and removes it after the test. If
//! Warden closes mid-test, it stops the test and removes the folder on the
//! way out; if that can't finish in time (or Warden crashed), the next start
//! removes it. A leftover folder is only ever removed when it holds nothing
//! but Warden's own test files, and never when it is a link.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const BLOCK: usize = 1 << 20;
const SMALL: usize = 4096;
const MAX_BYTES: u64 = 1 << 30;
const WRITE_CAP: Duration = Duration::from_secs(8);
const READ_CAP: Duration = Duration::from_secs(5);
const RANDOM_CAP: Duration = Duration::from_secs(4);
const PARALLEL: usize = 32;

/// The folder Warden makes at the root of a drive other than the system drive.
const FOLDER: &str = "Warden speed test";
/// In Warden's data folder: the speed test folders Warden made and hasn't removed yet.
const RECORD: &str = "speedtest-folders.txt";
/// Start of every test file name (`warden-speedtest-<pid>-<nanos>.tmp`).
const FILE_PREFIX: &str = "warden-speedtest-";

/// Set when Warden is closing: a running test stops at its next step.
static CANCEL: AtomicBool = AtomicBool::new(false);
/// A test is running (cleared only after its folder has been removed).
static ACTIVE: AtomicBool = AtomicBool::new(false);
/// One read-modify-write of the record file at a time.
static RECORD_LOCK: Mutex<()> = Mutex::new(());

fn cancelled() -> bool {
    CANCEL.load(Ordering::Relaxed)
}

/// Marks a test as running until dropped.
struct Running;

impl Running {
    fn start() -> Running {
        CANCEL.store(false, Ordering::SeqCst);
        ACTIVE.store(true, Ordering::SeqCst);
        Running
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        ACTIVE.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BenchResult {
    pub letter: String,
    pub seq_write_mbs: f64,
    pub seq_read_mbs: f64,
    pub rand_qd1_iops: f64,
    /// Average time per request at QD1, microseconds.
    pub rand_qd1_us: f64,
    pub rand_qd32_iops: f64,
}

impl BenchResult {
    fn mbs(iops: f64) -> f64 {
        iops * SMALL as f64 / 1e6
    }
    pub fn rand_qd1_mbs(&self) -> f64 {
        Self::mbs(self.rand_qd1_iops)
    }
    pub fn rand_qd32_mbs(&self) -> f64 {
        Self::mbs(self.rand_qd32_iops)
    }
}

/// A 4096-aligned buffer, as unbuffered I/O requires.
struct Aligned {
    ptr: *mut u8,
    len: usize,
}

impl Aligned {
    fn new(len: usize) -> Aligned {
        let layout = std::alloc::Layout::from_size_align(len, 4096).expect("layout");
        // SAFETY: non-zero size, valid layout.
        let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
        assert!(!ptr.is_null(), "allocation failed");
        Aligned { ptr, len }
    }
    fn as_mut(&mut self) -> &mut [u8] {
        // SAFETY: ptr is valid for len bytes and uniquely owned.
        unsafe { std::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Aligned {
    fn drop(&mut self) {
        // SAFETY: allocated with this layout in `new`.
        unsafe { std::alloc::dealloc(self.ptr, std::alloc::Layout::from_size_align(self.len, 4096).expect("layout")) };
    }
}

unsafe impl Send for Aligned {}

struct Handle(windows_sys::Win32::Foundation::HANDLE);

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: a handle from CreateFileW.
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0) };
    }
}

unsafe impl Send for Handle {}
unsafe impl Sync for Handle {}

fn open(path: &Path, create: bool) -> Result<Handle, String> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING,
        FILE_FLAG_WRITE_THROUGH, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let w = crate::safe_fs::wide(path);
    let mut flags = FILE_FLAG_NO_BUFFERING | FILE_FLAG_WRITE_THROUGH;
    let (access, disposition) = if create {
        flags |= FILE_FLAG_DELETE_ON_CLOSE | FILE_ATTRIBUTE_TEMPORARY;
        (GENERIC_READ | GENERIC_WRITE, CREATE_NEW)
    } else {
        (GENERIC_READ, OPEN_EXISTING)
    };
    // SAFETY: valid path; the handle is closed by `Handle`.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            disposition,
            flags,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(Handle(h))
}

/// Positional read or write of `buf` at `offset`.
fn io(h: &Handle, buf: &mut [u8], offset: u64, write: bool) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::OVERLAPPED;
    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    ov.Anonymous.Anonymous.Offset = offset as u32;
    ov.Anonymous.Anonymous.OffsetHigh = (offset >> 32) as u32;
    let mut done = 0u32;
    // SAFETY: valid handle, aligned buffer of buf.len() bytes, offset via OVERLAPPED on a synchronous handle.
    let ok = unsafe {
        if write {
            WriteFile(h.0, buf.as_ptr(), buf.len() as u32, &mut done, &mut ov)
        } else {
            ReadFile(h.0, buf.as_mut_ptr(), buf.len() as u32, &mut done, &mut ov)
        }
    };
    ok != 0 && done as usize == buf.len()
}

/// Small fast random numbers (xorshift); not for security.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

/// A name Warden itself gives a test file: `warden-speedtest-<digits>-<digits>.tmp`.
#[cfg(test)] // names the test files; cleanup never deletes files
fn is_test_file_name(name: &str) -> bool {
    let Some(mid) = name.strip_prefix(FILE_PREFIX).and_then(|r| r.strip_suffix(".tmp")) else {
        return false;
    };
    let mut parts = mid.split('-');
    let ok = |p: Option<&str>| p.is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()));
    ok(parts.next()) && ok(parts.next()) && parts.next().is_none()
}

fn is_link(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

/// Remove a speed test folder left behind, but only when it is a real folder
/// (not a link) that is empty or holds nothing but Warden's own test files.
/// Anything else in it means it is left alone. True when the folder is gone.
/// A drive that isn't attached (a USB drive unplugged) also reads as "not
/// found": that is "not now", so the note is kept for when it returns.
fn remove_leftover(dir: &Path) -> bool {
    let meta = match std::fs::symlink_metadata(dir) {
        Ok(m) => m,
        Err(e) => {
            return e.kind() == std::io::ErrorKind::NotFound && dir.parent().is_some_and(|root| root.exists());
        }
    };
    if is_link(&meta) || !meta.is_dir() {
        return false;
    }
    // Only an empty folder is removed: Warden never deletes files here. Its
    // test files are opened delete-on-close, so Windows removes them when
    // the test (or Warden) ends, even after a crash. remove_dir fails if
    // anything else is inside, and on a junction it removes only the link.
    std::fs::remove_dir(dir).is_ok()
}

/// A path Warden itself would record: `<letter>:\Warden speed test`.
fn is_drive_test_folder(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() > 3 && b[0].is_ascii_alphabetic() && &b[1..3] == b":\\" && &p[3..] == FOLDER
}

fn read_record(record: &Path) -> Vec<String> {
    crate::safe_fs::read_data_text(record)
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
        .unwrap_or_default()
}

fn write_record(record: &Path, lines: &[String]) {
    if lines.is_empty() {
        let _ = std::fs::remove_file(record);
    } else {
        let _ = crate::safe_fs::replace_file(record, (lines.join("\r\n") + "\r\n").as_bytes());
    }
}

/// Add (`add`) or drop `dir` in the record file.
fn note_folder(record: &Path, dir: &Path, add: bool) {
    let _g = RECORD_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let d = dir.to_string_lossy().into_owned();
    let mut lines = read_record(record);
    let had = lines.iter().any(|l| l.eq_ignore_ascii_case(&d));
    if add && !had {
        lines.push(d);
    } else if !add && had {
        lines.retain(|l| !l.eq_ignore_ascii_case(&d));
    } else {
        return;
    }
    write_record(record, &lines);
}

/// Remove the recorded folders that `valid` accepts; keep the ones that
/// couldn't be removed (for example a drive that isn't connected), drop the rest.
fn cleanup_listed(record: &Path, valid: impl Fn(&str) -> bool) {
    let _g = RECORD_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let lines = read_record(record);
    if lines.is_empty() {
        return;
    }
    let keep: Vec<String> = lines.into_iter().filter(|l| valid(l) && !remove_leftover(Path::new(l))).collect();
    write_record(record, &keep);
}

fn record_file() -> PathBuf {
    crate::util::data_dir().join(RECORD)
}

/// Once at Warden's start: remove speed test folders an earlier run left
/// behind (Warden closed or crashed mid-test). Only the folders Warden noted.
pub fn cleanup_leftovers() {
    if ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    cleanup_listed(&record_file(), is_drive_test_folder);
}

/// When Warden closes: stop a running test and wait a moment (at most `max`)
/// for it to remove its folder. Returns at once when no test runs.
pub fn stop_for_exit(max: Duration) {
    if !ACTIVE.load(Ordering::SeqCst) {
        return;
    }
    CANCEL.store(true, Ordering::SeqCst);
    let t = Instant::now();
    while ACTIVE.load(Ordering::SeqCst) && t.elapsed() < max {
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn test_file_name() -> String {
    format!(
        "{FILE_PREFIX}{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    )
}

/// Make the test folder `dir` for a test file, noting it in `record` first.
/// Returns the test file path and the folder to remove afterwards, if Warden made it.
fn prepare_folder(dir: &Path, record: &Path) -> Result<(PathBuf, Option<PathBuf>), String> {
    // An empty real folder there is one an earlier test left behind (Warden
    // 0.9.0 and earlier kept no record of it): it goes, and is made anew below
    // as Warden's, so it is removed after the test. remove_leftover never
    // removes a link, a file or a folder with anything in it: those are the user's.
    if remove_leftover(dir) {
        note_folder(record, dir, false);
    }
    let name = test_file_name();
    if std::fs::symlink_metadata(dir).is_ok() {
        // Something the user keeps there: used as it is, never removed.
        return Ok((dir.join(name), None));
    }
    // Noted before it exists, so even a crash right after leaves a note for the next start.
    note_folder(record, dir, true);
    if let Err(e) = std::fs::create_dir(dir) {
        note_folder(record, dir, false);
        return Err(e.to_string());
    }
    Ok((dir.join(name), Some(dir.to_path_buf())))
}

/// Remove the folder Warden made for a test, and its note once it's gone.
fn finish_folder(dir: &Path, record: &Path) {
    if remove_leftover(dir) {
        note_folder(record, dir, false);
    }
}

/// Is `path` on the drive `letter` ("C:")? The temporary folder can be moved
/// to another drive, and then a file there would measure that one instead.
fn on_drive(path: &Path, letter: &str) -> bool {
    path.to_string_lossy().get(..2).is_some_and(|d| d.eq_ignore_ascii_case(letter.trim_end_matches('\\')))
}

/// Run the test on the volume `letter`. Blocking (about 25 s at most).
pub fn run(letter: &str, system: bool) -> Result<BenchResult, String> {
    let _running = Running::start(); // dropped last: after the folder is removed
    let temp = std::env::temp_dir();
    if system && on_drive(&temp, letter) {
        return run_at(&temp.join(test_file_name()), letter);
    }
    let record = record_file();
    let dir = PathBuf::from(format!(r"{letter}\{FOLDER}"));
    let (path, made_dir) = prepare_folder(&dir, &record)
        .map_err(|e| format!("Windows didn't let Warden create a folder on {letter} ({e})"))?;
    let r = run_at(&path, letter);
    if let Some(d) = made_dir {
        finish_folder(&d, &record);
    }
    r
}

const STOPPED: &str = "The test was stopped because Warden is closing";

fn run_at(path: &Path, letter: &str) -> Result<BenchResult, String> {
    let main = open(path, true).map_err(|e| format!("Couldn't create the test file ({e})"))?;
    let mut buf = Aligned::new(BLOCK);
    let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
    // Incompressible data, so drives that compress don't look faster than they are.
    for chunk in buf.as_mut().as_chunks_mut::<8>().0 {
        chunk.copy_from_slice(&rng.next().to_le_bytes());
    }

    // Sequential write.
    let t = Instant::now();
    let mut written = 0u64;
    while written < MAX_BYTES && t.elapsed() < WRITE_CAP {
        if cancelled() {
            return Err(STOPPED.into());
        }
        if !io(&main, buf.as_mut(), written, true) {
            return Err(format!("Writing the test file failed ({})", std::io::Error::last_os_error()));
        }
        written += BLOCK as u64;
    }
    let seq_write_mbs = written as f64 / t.elapsed().as_secs_f64() / 1e6;

    // Sequential read (whole file, repeated until the time cap if fast).
    let t = Instant::now();
    let mut read = 0u64;
    'seq: while t.elapsed() < READ_CAP {
        let mut off = 0;
        while off < written {
            if !io(&main, buf.as_mut(), off, false) {
                return Err("Reading the test file failed".into());
            }
            off += BLOCK as u64;
            read += BLOCK as u64;
            if cancelled() {
                return Err(STOPPED.into());
            }
            if t.elapsed() >= READ_CAP {
                break 'seq;
            }
        }
    }
    let seq_read_mbs = read as f64 / t.elapsed().as_secs_f64() / 1e6;

    // Random 4 KB reads, one at a time.
    let blocks = written / SMALL as u64;
    let mut small = Aligned::new(SMALL);
    let t = Instant::now();
    let mut n = 0u64;
    while t.elapsed() < RANDOM_CAP {
        if cancelled() {
            return Err(STOPPED.into());
        }
        let off = (rng.next() % blocks) * SMALL as u64;
        if !io(&main, small.as_mut(), off, false) {
            return Err("Reading the test file failed".into());
        }
        n += 1;
    }
    let secs = t.elapsed().as_secs_f64();
    let rand_qd1_iops = n as f64 / secs;
    let rand_qd1_us = secs * 1e6 / n.max(1) as f64;

    // Random 4 KB reads, 32 in flight (one per thread, each with its own handle).
    let handles: Vec<Handle> = (0..PARALLEL).filter_map(|_| open(path, false).ok()).collect();
    if handles.len() != PARALLEL {
        return Err("Couldn't open the test file for the parallel test".into());
    }
    let parallel = parallel_reads(&handles, blocks);
    drop(handles);
    drop(main); // deletes the file
    if cancelled() {
        return Err(STOPPED.into());
    }
    let rand_qd32_iops = parallel.ok_or("Reading the test file failed")?;

    Ok(BenchResult { letter: letter.into(), seq_write_mbs, seq_read_mbs, rand_qd1_iops, rand_qd1_us, rand_qd32_iops })
}

/// Random 4 KB reads per second over the first `blocks` blocks, one thread per
/// handle. None when a read failed (a drive that dropped out isn't a slow drive).
fn parallel_reads(handles: &[Handle], blocks: u64) -> Option<f64> {
    let failed = AtomicBool::new(false);
    let t = Instant::now();
    let total: u64 = std::thread::scope(|s| {
        let failed = &failed;
        let joins: Vec<_> = handles
            .iter()
            .enumerate()
            .map(|(i, h)| {
                s.spawn(move || {
                    let mut b = Aligned::new(SMALL);
                    let mut r = Rng(0x2545_F491_4F6C_DD1D ^ ((i as u64 + 1) * 0x9E37));
                    let mut k = 0u64;
                    while t.elapsed() < RANDOM_CAP {
                        if !io(h, b.as_mut(), (r.next() % blocks) * SMALL as u64, false) {
                            failed.store(true, Ordering::Relaxed);
                            break;
                        }
                        k += 1;
                        if cancelled() || failed.load(Ordering::Relaxed) {
                            break;
                        }
                    }
                    k
                })
            })
            .collect();
        joins.into_iter().map(|j| j.join().unwrap_or(0)).sum()
    });
    let iops = total as f64 / t.elapsed().as_secs_f64();
    (!failed.into_inner()).then_some(iops)
}

/// Plain reading of a result for the drive's type ("NVMe SSD", "SATA SSD", "HDD").
pub fn interpret(r: &BenchResult, media: Option<&str>) -> String {
    let s = format!(
        "Sequential: {:.0} MB/s read, {:.0} MB/s write. Random 4 KB reads: {:.0} MB/s one at a time ({:.0} µs \
         each), {:.0} MB/s with 32 at once.",
        r.seq_read_mbs,
        r.seq_write_mbs,
        r.rand_qd1_mbs(),
        r.rand_qd1_us,
        r.rand_qd32_mbs()
    );
    let note = match media {
        Some(m) if m.contains("NVMe") => {
            if r.seq_read_mbs < 600.0 {
                " Sequential reads are below what even SATA drives reach, which is unusual for an NVMe drive: a \
                 nearly full drive, overheating or a slow PCIe link can cause it."
            } else {
                " Makers' figures (often 3,000–7,000 MB/s) use many requests at once; this test reads one large \
                 block at a time, so it comes in lower. Random reads one at a time matter most for game loading."
            }
        }
        Some(m) if m.contains("SSD") => {
            " SATA SSDs top out around 550 MB/s, so sequential results near that are normal."
        }
        Some(m) if m.contains("HDD") => {
            " Hard disks answer single random requests in milliseconds rather than microseconds, which is why \
             games load and stream textures much more slowly from them."
        }
        _ => "",
    };
    s + note + " A result, not a grade: it varies with how full and how warm the drive is."
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpretation_by_drive_type() {
        let r = BenchResult {
            seq_read_mbs: 3500.0,
            seq_write_mbs: 2000.0,
            rand_qd1_iops: 15000.0,
            rand_qd1_us: 66.0,
            rand_qd32_iops: 300000.0,
            ..Default::default()
        };
        let s = interpret(&r, Some("NVMe SSD"));
        assert!(s.contains("3500 MB/s read") && s.contains("not a grade"));
        let slow = BenchResult { seq_read_mbs: 400.0, ..r.clone() };
        assert!(interpret(&slow, Some("NVMe SSD")).contains("unusual"));
        assert!(interpret(&r, Some("HDD")).contains("milliseconds"));
        assert!((r.rand_qd1_mbs() - 61.44).abs() < 0.01);
    }

    #[test]
    fn test_file_is_gone_afterwards() {
        let dir = std::env::temp_dir();
        let before: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("warden-speedtest-"))
            .collect();
        // A small direct run: create, write a little, close: delete-on-close removes it.
        let path = dir.join(format!("warden-speedtest-unit-{}.tmp", std::process::id()));
        {
            let h = open(&path, true).unwrap();
            let mut b = Aligned::new(BLOCK);
            assert!(io(&h, b.as_mut(), 0, true));
            assert!(path.exists());
            assert!(open(&path, true).is_err(), "CREATE_NEW never overwrites");
        }
        assert!(!path.exists(), "deleted on close");
        let after = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("warden-speedtest-"))
            .count();
        assert_eq!(after, before.len());
    }

    /// A fresh folder under %TEMP% standing in for a drive root (never a real drive root).
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("warden-diskbench-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// Reads that fail in the 32-at-once part are an error, not a low number.
    #[test]
    fn a_failed_parallel_read_gives_no_result() {
        let dir = scratch("parallel");
        let path = dir.join("test.tmp");
        let main = open(&path, true).unwrap();
        assert!(io(&main, Aligned::new(BLOCK).as_mut(), 0, true));
        let handles: Vec<Handle> = (0..4).map(|_| open(&path, false).unwrap()).collect();
        // Nearly every block asked for lies past the end of the 1 MB file.
        assert_eq!(parallel_reads(&handles, 1 << 30), None);
        drop(handles);
        drop(main);
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn the_temporary_folder_is_used_only_on_the_tested_drive() {
        assert!(on_drive(Path::new(r"C:\Users\a\AppData\Local\Temp"), "C:"));
        assert!(on_drive(Path::new(r"c:\temp"), r"C:\"));
        assert!(!on_drive(Path::new(r"D:\Temp"), "C:"), "TEMP moved to another drive");
        assert!(!on_drive(Path::new(r"\\server\temp"), "C:"));
        assert!(!on_drive(Path::new(""), "C:"));
    }

    #[test]
    fn test_file_names() {
        assert!(is_test_file_name("warden-speedtest-1234-1700000000123456789.tmp"));
        assert!(is_test_file_name(&test_file_name()));
        assert!(!is_test_file_name("warden-speedtest-unit-12.tmp"));
        assert!(!is_test_file_name("warden-speedtest-1-2.tmp.txt"));
        assert!(!is_test_file_name("warden-speedtest-1-2-3.tmp"));
        assert!(!is_test_file_name("warden-speedtest--2.tmp"));
        assert!(!is_test_file_name("photo.jpg"));
    }

    #[test]
    fn recorded_paths_must_be_a_drive_test_folder() {
        assert!(is_drive_test_folder(r"D:\Warden speed test"));
        assert!(!is_drive_test_folder(r"D:\Users\Warden speed test"));
        assert!(!is_drive_test_folder(r"D:\Photos"));
        assert!(!is_drive_test_folder(r"\\server\share\Warden speed test"));
        assert!(!is_drive_test_folder(r"D:\"));
    }

    #[test]
    fn leftover_folder_removed_only_when_it_holds_just_test_files() {
        let root = scratch("leftover");
        // Missing: nothing to do.
        assert!(remove_leftover(&root.join(FOLDER)));
        // Empty: removed.
        let dir = root.join(FOLDER);
        std::fs::create_dir(&dir).unwrap();
        assert!(remove_leftover(&dir) && !dir.exists());
        // Files are never deleted, not even ones named like Warden's test
        // files (Windows removes the real ones itself: delete-on-close).
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("warden-speedtest-1-2.tmp"), b"x").unwrap();
        assert!(!remove_leftover(&dir) && dir.join("warden-speedtest-1-2.tmp").exists());
        std::fs::remove_file(dir.join("warden-speedtest-1-2.tmp")).unwrap();
        // A user file: everything left alone.
        std::fs::write(dir.join("warden-speedtest-1-2.tmp"), b"x").unwrap();
        std::fs::write(dir.join("notes.txt"), b"mine").unwrap();
        assert!(!remove_leftover(&dir));
        assert!(dir.join("notes.txt").exists() && dir.join("warden-speedtest-1-2.tmp").exists());
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        // A sub-folder, even an empty one, is not Warden's: left alone.
        std::fs::create_dir(dir.join("sub")).unwrap();
        assert!(!remove_leftover(&dir) && dir.join("sub").exists());
        // A file instead of a folder: left alone.
        let file = root.join("not a folder");
        std::fs::write(&file, b"x").unwrap();
        assert!(!remove_leftover(&file) && file.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_drive_that_is_not_attached_keeps_its_note() {
        // A root that doesn't exist stands in for an unplugged drive.
        let root = scratch("unplugged");
        let record = root.join(RECORD);
        let missing = root.join("no such drive").join(FOLDER);
        assert!(!remove_leftover(&missing), "not now, not gone");
        note_folder(&record, &missing, true);
        cleanup_listed(&record, |_| true);
        assert_eq!(read_record(&record), vec![missing.to_string_lossy().into_owned()]);
        // The drive is back and the folder is gone: the note goes too.
        std::fs::create_dir(root.join("no such drive")).unwrap();
        cleanup_listed(&record, |_| true);
        assert!(!record.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_empty_folder_from_an_older_warden_is_removed_after_the_test() {
        let root = scratch("older");
        let record = root.join(RECORD);
        let dir = root.join(FOLDER);
        std::fs::create_dir(&dir).unwrap(); // left by 0.9.0, never recorded
        let (path, made) = prepare_folder(&dir, &record).unwrap();
        assert_eq!(made.as_deref(), Some(dir.as_path()));
        assert!(dir.is_dir() && path.starts_with(&dir));
        assert_eq!(read_record(&record), vec![dir.to_string_lossy().into_owned()]);
        finish_folder(&dir, &record);
        assert!(!dir.exists() && !record.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_junction_is_never_followed_or_removed() {
        let root = scratch("junction");
        let target = root.join("target");
        std::fs::create_dir(&target).unwrap();
        let link = root.join(FOLDER);
        // Junctions need no special rights (symbolic links do).
        let ok = std::process::Command::new(crate::util::system_dir().join("cmd.exe"))
            .args(["/c", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "couldn't make a test junction");
        assert!(!remove_leftover(&link), "a link is refused");
        assert!(link.exists() && target.exists());
        std::fs::remove_dir(&link).unwrap(); // removes the junction itself
        assert!(target.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn folder_is_noted_while_it_exists_and_cleaned_next_start() {
        let root = scratch("record");
        let record = root.join(RECORD);
        let dir = root.join(FOLDER);
        let (path, made) = prepare_folder(&dir, &record).unwrap();
        assert_eq!(made.as_deref(), Some(dir.as_path()));
        assert!(dir.is_dir() && path.starts_with(&dir));
        assert_eq!(read_record(&record), vec![dir.to_string_lossy().into_owned()]);
        // A normal finish removes the folder and the note.
        finish_folder(&dir, &record);
        assert!(!dir.exists() && !record.exists());

        // Warden closed mid-test: the folder and the note remain (Windows
        // deletes the delete-on-close test file itself when Warden ends).
        let (_path, _) = prepare_folder(&dir, &record).unwrap();
        // The next start removes it.
        cleanup_listed(&record, |_| true);
        assert!(!dir.exists() && !record.exists());

        // A noted folder the user has since put files in: left alone, note kept for later.
        let (_, _) = prepare_folder(&dir, &record).unwrap();
        std::fs::write(dir.join("mine.txt"), b"mine").unwrap();
        cleanup_listed(&record, |_| true);
        assert!(dir.join("mine.txt").exists() && record.exists());
        // A note that isn't a drive's test folder is dropped without touching anything.
        cleanup_listed(&record, is_drive_test_folder);
        assert!(dir.join("mine.txt").exists() && !record.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn an_existing_folder_with_user_files_is_used_but_never_removed() {
        let root = scratch("existing");
        let record = root.join(RECORD);
        let dir = root.join(FOLDER);
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("mine.txt"), b"mine").unwrap();
        let (path, made) = prepare_folder(&dir, &record).unwrap();
        assert!(made.is_none() && path.starts_with(&dir) && !record.exists());
        assert!(dir.join("mine.txt").exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_closing_warden_stops_the_test_at_once() {
        let path = std::env::temp_dir().join(test_file_name());
        let r = {
            let _running = Running::start();
            CANCEL.store(true, Ordering::SeqCst);
            let t = Instant::now();
            let r = run_at(&path, "C:");
            // Nothing is written first. A full run takes about 25 s; a busy
            // PC alone can take a few to create the file.
            assert!(t.elapsed() < Duration::from_secs(10));
            r
        };
        assert_eq!(r, Err(STOPPED.to_string()));
        assert!(!path.exists(), "the test file is deleted");
    }

    #[test]
    fn stop_for_exit_returns_at_once_when_idle() {
        let t = Instant::now();
        stop_for_exit(Duration::from_secs(5));
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    #[ignore = "writes up to 1 GB and takes about 25 s; run by hand"]
    fn measures_system_drive() {
        let r = run("C:", true).unwrap();
        println!("{r:#?}");
        println!("{}", interpret(&r, Some("NVMe SSD")));
        assert!(r.seq_read_mbs > 1.0);
    }
}
