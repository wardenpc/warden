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
//! goes into a "Warden speed test" folder that Warden creates, which is
//! removed afterwards only if it's empty.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const BLOCK: usize = 1 << 20;
const SMALL: usize = 4096;
const MAX_BYTES: u64 = 1 << 30;
const WRITE_CAP: Duration = Duration::from_secs(8);
const READ_CAP: Duration = Duration::from_secs(5);
const RANDOM_CAP: Duration = Duration::from_secs(4);
const PARALLEL: usize = 32;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct BenchResult {
    pub letter: String,
    pub file_bytes: u64,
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

fn wide(p: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    p.as_os_str().encode_wide().chain([0]).collect()
}

fn open(path: &Path, create: bool) -> Result<Handle, String> {
    use windows_sys::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_TEMPORARY, FILE_FLAG_DELETE_ON_CLOSE, FILE_FLAG_NO_BUFFERING,
        FILE_FLAG_WRITE_THROUGH, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    let w = wide(path);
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

/// Where the test file goes on `letter` ("C:"), and the folder Warden created
/// for it (to remove afterwards), if any.
fn location(letter: &str, system: bool) -> Result<(PathBuf, Option<PathBuf>), String> {
    let name = format!(
        "warden-speedtest-{}-{}.tmp",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    );
    if system {
        return Ok((std::env::temp_dir().join(name), None));
    }
    let dir = PathBuf::from(format!(r"{letter}\Warden speed test"));
    let created = if dir.exists() {
        None
    } else {
        std::fs::create_dir(&dir)
            .map_err(|e| format!("Windows didn't let Warden create a folder on {letter} ({e})"))?;
        Some(dir.clone())
    };
    Ok((dir.join(name), created))
}

/// Run the test on the volume `letter`. Blocking (about 25 s at most).
pub fn run(letter: &str, system: bool) -> Result<BenchResult, String> {
    let (path, made_dir) = location(letter, system)?;
    let r = run_at(&path, letter);
    if let Some(d) = made_dir {
        // Only succeeds when empty: anything else in it is left alone.
        let _ = std::fs::remove_dir(d);
    }
    r
}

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
    let t = Instant::now();
    let total: u64 = std::thread::scope(|s| {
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
                            break;
                        }
                        k += 1;
                    }
                    k
                })
            })
            .collect();
        joins.into_iter().map(|j| j.join().unwrap_or(0)).sum()
    });
    let rand_qd32_iops = total as f64 / t.elapsed().as_secs_f64();
    drop(handles);
    drop(main); // deletes the file

    Ok(BenchResult {
        letter: letter.into(),
        file_bytes: written,
        seq_write_mbs,
        seq_read_mbs,
        rand_qd1_iops,
        rand_qd1_us,
        rand_qd32_iops,
    })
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

    #[test]
    #[ignore = "writes up to 1 GB and takes about 25 s; run by hand"]
    fn measures_system_drive() {
        let r = run("C:", true).unwrap();
        println!("{r:#?}");
        println!("{}", interpret(&r, Some("NVMe SSD")));
        assert!(r.seq_read_mbs > 1.0);
    }
}
