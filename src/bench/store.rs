//! Benchmark persistence (plan section 2.A "Storage and identity").
//!
//! Layout under `<base>` (normally `%LOCALAPPDATA%\Warden\benchmarks`):
//! - `index.json`: versioned list of `SessionMeta` (a cache, rebuildable).
//! - `<uuid>.frames`: one file per session, self-describing:
//!   magic `WDNF`, format version (u32 LE), series count (u32 LE), header
//!   length (u32 LE), header JSON (UTF-8: session metadata + extras), then for
//!   each series a frame count (u64 LE) followed by that many f32 LE frame
//!   intervals in ms. Absolute timestamps are never stored.
//!
//! Every function takes the base directory, so tests use temporary folders.
//! File names are validated with `Uuid::parse` before anything is read or
//! deleted. A damaged `index.json` is renamed (never deleted) and rebuilt
//! from the frame files. A newer `index.json` is never written.

use std::fs;
use std::io::{self, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use super::model::{Series, Session, SessionMeta, MAX_FRAMES_PER_SERIES};
use crate::ident::Uuid;

pub const INDEX_FILE: &str = "index.json";
pub const INDEX_VERSION: u32 = 1;
pub const FRAME_MAGIC: [u8; 4] = *b"WDNF";
pub const FRAME_VERSION: u32 = 1;
pub const FRAME_EXT: &str = "frames";
/// Session metadata format version written into `SessionMeta::version`.
pub const META_VERSION: u32 = 1;
const MAX_HEADER_BYTES: u32 = 16 * 1024 * 1024;
const MAX_SERIES: u32 = 16;

/// Serialises index read-modify-write cycles within this process.
static LOCK: Mutex<()> = Mutex::new(());

/// `<data_dir>/benchmarks`.
pub fn bench_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("benchmarks")
}

/// Facts about the import that are not part of `SessionMeta` but are kept in
/// the frame file header.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Extras {
    /// Last − first capture timestamp (s) of the chosen application (reference only).
    #[serde(default)]
    pub timestamp_span_s: Option<f64>,
    /// File rows skipped because their field count did not match the header.
    #[serde(default)]
    pub skipped_rows: u64,
    /// Label of the application entry chosen at import (may include PID).
    #[serde(default)]
    pub app_label: String,
    /// Rows per `FrameType` value, when the file has that column.
    #[serde(default)]
    pub frame_types: Vec<(String, u64)>,
}

#[derive(Serialize, Deserialize)]
struct FrameHeader {
    meta: SessionMeta,
    #[serde(default)]
    extras: Extras,
}

#[derive(Serialize, Deserialize)]
struct IndexFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    sessions: Vec<SessionMeta>,
}

/// The session list plus anything the user should know about it.
#[derive(Clone, Debug, Default)]
pub struct Library {
    /// Newest import first.
    pub sessions: Vec<SessionMeta>,
    /// Set when `index.json` comes from a newer Warden: nothing is written.
    pub read_only: Option<String>,
    /// Recovery notes (renamed index, rebuilt sessions, unreadable files).
    pub notes: Vec<String>,
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

/// Path of a session's frame file. The name comes from a `Uuid`, which only
/// formats as 8-4-4-4-12 hex, so it can't name anything else.
pub fn frame_path(base: &Path, id: &Uuid) -> PathBuf {
    base.join(format!("{id}.{FRAME_EXT}"))
}

/// Session id of a frame-file name, or None if the name isn't `<uuid>.frames`.
pub fn id_from_file_name(name: &str) -> Option<Uuid> {
    let stem = name.strip_suffix(&format!(".{FRAME_EXT}"))?;
    Uuid::parse(stem)
}

/// Write `path` via `<path>.tmp` + flush + sync + rename, never through a
/// link (`safe_fs::replace_file_with`).
fn write_atomic(path: &Path, write: impl FnOnce(&mut BufWriter<&mut fs::File>) -> io::Result<()>) -> io::Result<()> {
    crate::safe_fs::replace_file_with(path, |f| {
        let mut w = BufWriter::with_capacity(256 * 1024, f);
        write(&mut w)?;
        w.flush()
    })
}

// ---------------------------------------------------------------------------
// Frame files
// ---------------------------------------------------------------------------

fn write_frames(path: &Path, header: &FrameHeader, series: &[Series]) -> io::Result<()> {
    let json = serde_json::to_vec(header).map_err(io::Error::other)?;
    if json.len() > MAX_HEADER_BYTES as usize || series.len() > MAX_SERIES as usize {
        return Err(io::Error::other("session metadata too large"));
    }
    write_atomic(path, |w| {
        w.write_all(&FRAME_MAGIC)?;
        w.write_all(&FRAME_VERSION.to_le_bytes())?;
        w.write_all(&(series.len() as u32).to_le_bytes())?;
        w.write_all(&(json.len() as u32).to_le_bytes())?;
        w.write_all(&json)?;
        let mut buf = Vec::with_capacity(64 * 1024);
        for s in series {
            w.write_all(&(s.frames.len() as u64).to_le_bytes())?;
            for chunk in s.frames.chunks(16 * 1024) {
                buf.clear();
                for v in chunk {
                    buf.extend_from_slice(&v.to_le_bytes());
                }
                w.write_all(&buf)?;
            }
        }
        Ok(())
    })
}

fn read_u32(r: &mut impl Read) -> io::Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Read the header of a frame file; returns the reader positioned at the series.
fn read_header(path: &Path) -> io::Result<(FrameHeader, u32, BufReader<fs::File>)> {
    let mut r = BufReader::with_capacity(256 * 1024, fs::File::open(path)?);
    let mut magic = [0u8; 4];
    r.read_exact(&mut magic)?;
    if magic != FRAME_MAGIC {
        return Err(bad("not a Warden frame file"));
    }
    let version = read_u32(&mut r)?;
    if version > FRAME_VERSION {
        return Err(bad("written by a newer Warden"));
    }
    let count = read_u32(&mut r)?;
    if count > MAX_SERIES {
        return Err(bad("damaged header (series count)"));
    }
    let len = read_u32(&mut r)?;
    if len > MAX_HEADER_BYTES {
        return Err(bad("damaged header (length)"));
    }
    let mut json = vec![0u8; len as usize];
    r.read_exact(&mut json)?;
    let header: FrameHeader = serde_json::from_slice(&json).map_err(|e| bad(&format!("damaged header: {e}")))?;
    if header.meta.series.len() != count as usize {
        return Err(bad("damaged header (series list)"));
    }
    Ok((header, count, r))
}

fn read_frames(path: &Path, expect: &Uuid) -> io::Result<(FrameHeader, Vec<Series>)> {
    let (header, count, mut r) = read_header(path)?;
    if header.meta.id != *expect {
        return Err(bad("session id does not match the file name"));
    }
    let mut series = Vec::with_capacity(count as usize);
    let mut buf = vec![0u8; 64 * 1024];
    for info in &header.meta.series {
        let mut n8 = [0u8; 8];
        r.read_exact(&mut n8)?;
        let n = u64::from_le_bytes(n8);
        if n > MAX_FRAMES_PER_SERIES as u64 || n != info.frames {
            return Err(bad("damaged series length"));
        }
        let mut frames = Vec::with_capacity(n as usize);
        let mut left = n as usize * 4;
        while left > 0 {
            let take = left.min(buf.len());
            r.read_exact(&mut buf[..take])?;
            frames.extend(buf[..take].as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)));
            left -= take;
        }
        series.push(Series { kind: info.kind, frames, invalid: info.invalid, unavailable: info.unavailable });
    }
    let mut extra = [0u8; 1];
    if r.read(&mut extra)? != 0 {
        return Err(bad("unexpected data after the last series"));
    }
    Ok((header, series))
}

// ---------------------------------------------------------------------------
// Index
// ---------------------------------------------------------------------------

fn write_index(base: &Path, sessions: &[SessionMeta]) -> io::Result<()> {
    let idx = IndexFile { version: INDEX_VERSION, sessions: sessions.to_vec() };
    let json = serde_json::to_vec_pretty(&idx).map_err(io::Error::other)?;
    write_atomic(&base.join(INDEX_FILE), |w| w.write_all(&json))
}

/// Move a damaged index aside as `index.corrupt-<unix time>.json`.
fn set_aside(base: &Path) -> io::Result<PathBuf> {
    let t = crate::util::now();
    let mut i = 0;
    loop {
        let name = if i == 0 { format!("index.corrupt-{t}.json") } else { format!("index.corrupt-{t}-{i}.json") };
        let p = base.join(name);
        if !p.exists() {
            fs::rename(base.join(INDEX_FILE), &p)?;
            return Ok(p);
        }
        i += 1;
    }
}

/// Load (and repair) the library. Caller holds the lock.
fn load_locked(base: &Path) -> Result<Library, String> {
    fs::create_dir_all(base).map_err(|e| format!("Could not open the benchmarks folder: {e}"))?;
    let mut lib = Library::default();
    let mut dirty = false;

    match fs::read(base.join(INDEX_FILE)) {
        Ok(bytes) => {
            let version = serde_json::from_slice::<serde_json::Value>(&bytes)
                .ok()
                .and_then(|v| v.get("version").and_then(|x| x.as_u64()));
            match version {
                Some(v) if v > INDEX_VERSION as u64 => {
                    lib.read_only = Some(format!(
                        "The benchmark list was saved by a newer version of Warden (format {v}). It is shown read-only and won't be changed."
                    ));
                    if let Ok(idx) = serde_json::from_slice::<IndexFile>(&bytes) {
                        lib.sessions = idx.sessions;
                    }
                }
                _ => match serde_json::from_slice::<IndexFile>(&bytes) {
                    Ok(idx) => lib.sessions = idx.sessions,
                    Err(e) => {
                        let moved = set_aside(base).map_err(|e2| {
                            format!("The benchmark list is damaged ({e}) and could not be set aside: {e2}")
                        })?;
                        lib.notes.push(format!(
                            "The benchmark list was damaged and was kept as {}; sessions were rebuilt from their frame files.",
                            moved.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
                        ));
                        dirty = true;
                    }
                },
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Could not read the benchmark list: {e}")),
    }

    // Index entries must have a frame file; frame files not in the index are added back.
    let before = lib.sessions.len();
    lib.sessions.retain(|m| frame_path(base, &m.id).is_file());
    if lib.sessions.len() != before {
        lib.notes.push(format!(
            "Not shown, because the frame file is missing: {}.",
            crate::util::count(before - lib.sessions.len(), "session", "sessions")
        ));
        dirty = true;
    }
    let mut recovered = 0;
    let mut unreadable = Vec::new();
    if let Ok(rd) = fs::read_dir(base) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            // Only `<uuid>.frames` names are ever opened.
            let Some(id) = id_from_file_name(&name) else { continue };
            if lib.sessions.iter().any(|m| m.id == id) {
                continue;
            }
            match read_header(&e.path()) {
                Ok((h, _, _)) if h.meta.id == id => {
                    lib.sessions.push(h.meta);
                    recovered += 1;
                }
                Ok(_) => unreadable.push(format!("{name}: id does not match the file name")),
                Err(err) => unreadable.push(format!("{name}: {err}")),
            }
        }
    }
    if recovered > 0 {
        lib.notes
            .push(format!("Restored from the frame files: {}.", crate::util::count(recovered, "session", "sessions")));
        dirty = true;
    }
    for u in unreadable {
        lib.notes.push(format!("Skipped an unreadable frame file (left untouched): {u}"));
    }

    // De-duplicate ids defensively.
    let mut seen = std::collections::HashSet::new();
    lib.sessions.retain(|m| seen.insert(m.id));
    lib.sessions.sort_by(|a, b| b.imported_at.cmp(&a.imported_at).then(a.id.cmp(&b.id)));

    if dirty && lib.read_only.is_none() {
        write_index(base, &lib.sessions).map_err(|e| format!("Could not save the benchmark list: {e}"))?;
    }
    Ok(lib)
}

fn writable(base: &Path) -> Result<Library, String> {
    let lib = load_locked(base)?;
    if let Some(r) = &lib.read_only {
        return Err(r.clone());
    }
    Ok(lib)
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Read the session list (repairing the index if needed).
pub fn load_library(base: &Path) -> Result<Library, String> {
    let _g = lock();
    load_locked(base)
}

/// The existing session imported from the same file bytes and application, if any.
pub fn find_duplicate(base: &Path, sha256: &str, application: Option<&str>) -> Result<Option<SessionMeta>, String> {
    let _g = lock();
    let lib = load_locked(base)?;
    Ok(lib.sessions.into_iter().find(|m| m.file_sha256 == sha256 && m.application.as_deref() == application))
}

/// Save a new session (frame file first, then the index).
pub fn save_session(base: &Path, session: &Session, extras: &Extras) -> Result<(), String> {
    let _g = lock();
    let mut lib = writable(base)?;
    if lib.sessions.iter().any(|m| m.id == session.meta.id) {
        return Err("A session with this id already exists.".into());
    }
    if session.meta.series.len() != session.series.len()
        || session.meta.series.iter().zip(&session.series).any(|(i, s)| i.frames != s.frames.len() as u64)
    {
        return Err("Internal error: session summary does not match its frames.".into());
    }
    let header = FrameHeader { meta: session.meta.clone(), extras: extras.clone() };
    write_frames(&frame_path(base, &session.meta.id), &header, &session.series)
        .map_err(|e| format!("Could not save the session: {e}"))?;
    lib.sessions.insert(0, session.meta.clone());
    write_index(base, &lib.sessions).map_err(|e| format!("Could not save the benchmark list: {e}"))
}

/// Load one session's frames.
pub fn load_session(base: &Path, id: &Uuid) -> Result<(Session, Extras), String> {
    let path = frame_path(base, id);
    // Defence in depth: the name we are about to read must be a session file name.
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if id_from_file_name(&name).as_ref() != Some(id) {
        return Err("Invalid session id.".into());
    }
    let (h, series) = read_frames(&path, id).map_err(|e| format!("Could not read the session: {e}"))?;
    Ok((Session { meta: h.meta, series }, h.extras))
}

/// Change the user-editable fields (title, game, notes). Rewrites the frame
/// file header (atomically) and the index.
pub fn edit_session(base: &Path, id: &Uuid, title: &str, game: &str, notes: &str) -> Result<SessionMeta, String> {
    let _g = lock();
    let mut lib = writable(base)?;
    let pos = lib.sessions.iter().position(|m| m.id == *id).ok_or("The session no longer exists.")?;
    let path = frame_path(base, id);
    let (mut h, series) = read_frames(&path, id).map_err(|e| format!("Could not read the session: {e}"))?;
    h.meta.title = title.trim().to_string();
    h.meta.game = game.trim().to_string();
    h.meta.notes = notes.trim_end().to_string();
    write_frames(&path, &h, &series).map_err(|e| format!("Could not save the session: {e}"))?;
    lib.sessions[pos] = h.meta.clone();
    write_index(base, &lib.sessions).map_err(|e| format!("Could not save the benchmark list: {e}"))?;
    Ok(h.meta)
}

/// Delete a session: its frame file and its index entry. Nothing else is touched.
pub fn delete_session(base: &Path, id: &Uuid) -> Result<(), String> {
    let _g = lock();
    let mut lib = writable(base)?;
    let path = frame_path(base, id);
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if id_from_file_name(&name).as_ref() != Some(id) {
        return Err("Invalid session id.".into());
    }
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("Could not delete the session file: {e}")),
    }
    // Its sensor summary goes with it (a failure here leaves only a small orphan file).
    let _ = super::sensor_link::remove(base, id);
    lib.sessions.retain(|m| m.id != *id);
    write_index(base, &lib.sessions).map_err(|e| format!("Could not save the benchmark list: {e}"))
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bench::model::{InvalidCounts, MeasurementKind, SeriesInfo, SourceFormat};

    /// A fresh folder under the system temp dir (never the real data dir).
    pub(crate) struct TempDir(pub PathBuf);

    impl TempDir {
        pub(crate) fn new(tag: &str) -> TempDir {
            let p = std::env::temp_dir().join(format!("warden-test-{tag}-{}", Uuid::new_v4().unwrap()));
            fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            // Only this test's own uniquely named temporary folder.
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Run `n` as the list shows it: imported at `at`, one minute at `fps`.
    pub(crate) fn run_meta(n: u8, at: u64, fps: f64) -> SessionMeta {
        let mut id = [0u8; 16];
        id[0] = n;
        SessionMeta {
            version: 1,
            id: Uuid::from_random_bytes(id),
            title: format!("run {n}"),
            game: String::new(),
            notes: String::new(),
            application: None,
            format: SourceFormat::PresentMon2,
            tool_version: None,
            file_name: String::new(),
            file_size: 0,
            file_sha256: String::new(),
            imported_at: at,
            captured_at: None,
            dropped: Default::default(),
            series: vec![SeriesInfo {
                kind: Some(MeasurementKind::PresentInterval),
                frames: (fps * 60.0) as u64,
                invalid: InvalidCounts::default(),
                unavailable: 0,
                duration_s: 60.0,
            }],
            context: None,
        }
    }

    pub(crate) fn sample_session(title: &str, sha: &str, frames: Vec<f32>) -> Session {
        let display: Vec<f32> = frames.iter().map(|v| v + 0.5).collect();
        let mk = |kind, f: &Vec<f32>| SeriesInfo {
            kind: Some(kind),
            frames: f.len() as u64,
            invalid: InvalidCounts { non_numeric: 1, ..Default::default() },
            unavailable: 2,
            duration_s: f.iter().map(|v| *v as f64).sum::<f64>() / 1000.0,
        };
        let meta = SessionMeta {
            version: META_VERSION,
            id: Uuid::new_v4().unwrap(),
            title: title.into(),
            game: String::new(),
            notes: String::new(),
            application: Some("SyntheticGame.exe".into()),
            format: SourceFormat::PresentMon1,
            tool_version: None,
            file_name: "x.csv".into(),
            file_size: 123,
            file_sha256: sha.into(),
            imported_at: crate::util::now(),
            captured_at: None,
            dropped: crate::bench::model::Dropped::Reported(3),
            series: vec![mk(MeasurementKind::PresentInterval, &frames), mk(MeasurementKind::DisplayInterval, &display)],
            context: None,
        };
        let series = vec![
            Series {
                kind: Some(MeasurementKind::PresentInterval),
                frames,
                invalid: InvalidCounts { non_numeric: 1, ..Default::default() },
                unavailable: 2,
            },
            Series {
                kind: Some(MeasurementKind::DisplayInterval),
                frames: display,
                invalid: InvalidCounts { non_numeric: 1, ..Default::default() },
                unavailable: 2,
            },
        ];
        Session { meta, series }
    }

    /// serde_json may read an f64 back one ULP off; compare those fields loosely.
    fn same_meta(a: &SessionMeta, b: &SessionMeta) {
        let (mut a, mut b) = (a.clone(), b.clone());
        for (x, y) in a.series.iter_mut().zip(b.series.iter_mut()) {
            assert!((x.duration_s - y.duration_s).abs() <= 1e-12 * x.duration_s.abs().max(1.0));
            x.duration_s = 0.0;
            y.duration_s = 0.0;
        }
        assert_eq!(a, b);
    }

    #[test]
    fn round_trip() {
        let d = TempDir::new("store-rt");
        let s = sample_session("Run 1", "aa", vec![16.6, 16.7, 33.3, 0.1234567]);
        let ex = Extras {
            timestamp_span_s: Some(1.5),
            skipped_rows: 2,
            app_label: "SyntheticGame.exe".into(),
            frame_types: vec![("Application".into(), 4)],
        };
        save_session(&d.0, &s, &ex).unwrap();
        let lib = load_library(&d.0).unwrap();
        assert_eq!(lib.sessions.len(), 1);
        same_meta(&lib.sessions[0], &s.meta);
        assert!(lib.notes.is_empty() && lib.read_only.is_none());
        let (back, ex2) = load_session(&d.0, &s.meta.id).unwrap();
        assert_eq!(back.series, s.series, "f32 values are stored bit-exactly");
        same_meta(&back.meta, &s.meta);
        assert_eq!(ex2, ex);
        // The frame file starts with the magic, version and series count.
        let bytes = fs::read(frame_path(&d.0, &s.meta.id)).unwrap();
        assert_eq!(&bytes[..4], b"WDNF");
        assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()), FRAME_VERSION);
        assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()), 2);
        // Index is versioned.
        let idx: serde_json::Value = serde_json::from_slice(&fs::read(d.0.join(INDEX_FILE)).unwrap()).unwrap();
        assert_eq!(idx["version"], INDEX_VERSION);
        // No temporary files left behind.
        let names: Vec<String> =
            fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".tmp")), "{names:?}");
    }

    #[test]
    fn duplicates_edit_and_delete() {
        let d = TempDir::new("store-edit");
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        let b = sample_session("B", "sha-b", vec![20.0; 5]);
        save_session(&d.0, &a, &Extras::default()).unwrap();
        save_session(&d.0, &b, &Extras::default()).unwrap();
        assert_eq!(find_duplicate(&d.0, "sha-a", Some("SyntheticGame.exe")).unwrap().unwrap().id, a.meta.id);
        assert!(find_duplicate(&d.0, "sha-a", Some("Other.exe")).unwrap().is_none());
        assert!(find_duplicate(&d.0, "sha-c", Some("SyntheticGame.exe")).unwrap().is_none());
        assert!(save_session(&d.0, &a, &Extras::default()).is_err(), "same id twice");

        let m = edit_session(&d.0, &a.meta.id, "  New title ", "Game X", "notes\n").unwrap();
        assert_eq!((m.title.as_str(), m.game.as_str(), m.notes.as_str()), ("New title", "Game X", "notes"));
        let (s, _) = load_session(&d.0, &a.meta.id).unwrap();
        assert_eq!(s.meta.title, "New title");
        assert_eq!(s.series, a.series);
        let lib = load_library(&d.0).unwrap();
        assert_eq!(lib.sessions.iter().find(|x| x.id == a.meta.id).unwrap().title, "New title");

        delete_session(&d.0, &a.meta.id).unwrap();
        assert!(!frame_path(&d.0, &a.meta.id).exists());
        let lib = load_library(&d.0).unwrap();
        assert_eq!(lib.sessions.len(), 1);
        assert_eq!(lib.sessions[0].id, b.meta.id);
        assert!(load_session(&d.0, &a.meta.id).is_err());
        // Deleting again is harmless.
        delete_session(&d.0, &a.meta.id).unwrap();
    }

    #[test]
    fn corrupt_index_is_set_aside_and_rebuilt() {
        let d = TempDir::new("store-corrupt");
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        let b = sample_session("B", "sha-b", vec![20.0; 7]);
        save_session(&d.0, &a, &Extras::default()).unwrap();
        save_session(&d.0, &b, &Extras::default()).unwrap();
        fs::write(d.0.join(INDEX_FILE), b"{ this is not json").unwrap();
        // Unrelated / unsafe names are never read or touched.
        fs::write(d.0.join("notes.txt"), b"keep me").unwrap();
        fs::write(d.0.join("..frames"), b"x").unwrap();
        fs::write(d.0.join("not-a-uuid.frames"), b"x").unwrap();

        let lib = load_library(&d.0).unwrap();
        let mut ids: Vec<Uuid> = lib.sessions.iter().map(|m| m.id).collect();
        ids.sort();
        let mut want = vec![a.meta.id, b.meta.id];
        want.sort();
        assert_eq!(ids, want);
        assert!(lib.notes.iter().any(|n| n.contains("damaged")), "{:?}", lib.notes);
        let corrupt: Vec<String> = fs::read_dir(&d.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("index.corrupt-") && n.ends_with(".json"))
            .collect();
        assert_eq!(corrupt.len(), 1);
        assert_eq!(fs::read(d.0.join(&corrupt[0])).unwrap(), b"{ this is not json");
        assert_eq!(fs::read(d.0.join("notes.txt")).unwrap(), b"keep me");
        assert!(d.0.join("not-a-uuid.frames").exists());
        // The rebuilt index is valid again.
        let again = load_library(&d.0).unwrap();
        assert_eq!(again.sessions.len(), 2);
        assert!(again.notes.is_empty(), "{:?}", again.notes);
    }

    #[test]
    fn damaged_frame_file_is_skipped_not_deleted() {
        let d = TempDir::new("store-damaged");
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        save_session(&d.0, &a, &Extras::default()).unwrap();
        let bogus = Uuid::new_v4().unwrap();
        fs::write(frame_path(&d.0, &bogus), b"WDNFgarbage").unwrap();
        let lib = load_library(&d.0).unwrap();
        assert_eq!(lib.sessions.len(), 1);
        assert!(lib.notes.iter().any(|n| n.contains("unreadable")), "{:?}", lib.notes);
        assert!(frame_path(&d.0, &bogus).exists());
        // Truncated real file: load fails cleanly.
        let p = frame_path(&d.0, &a.meta.id);
        let bytes = fs::read(&p).unwrap();
        fs::write(&p, &bytes[..bytes.len() - 3]).unwrap();
        assert!(load_session(&d.0, &a.meta.id).is_err());
    }

    #[test]
    fn missing_index_entries_are_recovered_and_orphans_dropped() {
        let d = TempDir::new("store-orphan");
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        let b = sample_session("B", "sha-b", vec![10.0; 5]);
        save_session(&d.0, &a, &Extras::default()).unwrap();
        save_session(&d.0, &b, &Extras::default()).unwrap();
        // Index only lists A (e.g. crash between frame write and index write)...
        write_index(&d.0, std::slice::from_ref(&a.meta)).unwrap();
        // ...and A's frame file is gone.
        fs::remove_file(frame_path(&d.0, &a.meta.id)).unwrap();
        let lib = load_library(&d.0).unwrap();
        assert_eq!(lib.sessions.len(), 1);
        assert_eq!(lib.sessions[0].id, b.meta.id);
    }

    #[test]
    fn newer_index_is_read_only() {
        let d = TempDir::new("store-newer");
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        save_session(&d.0, &a, &Extras::default()).unwrap();
        let mut v: serde_json::Value = serde_json::from_slice(&fs::read(d.0.join(INDEX_FILE)).unwrap()).unwrap();
        v["version"] = serde_json::json!(INDEX_VERSION + 1);
        let text = serde_json::to_vec(&v).unwrap();
        fs::write(d.0.join(INDEX_FILE), &text).unwrap();
        let lib = load_library(&d.0).unwrap();
        assert!(lib.read_only.is_some());
        assert_eq!(lib.sessions.len(), 1);
        let b = sample_session("B", "sha-b", vec![10.0; 5]);
        assert!(save_session(&d.0, &b, &Extras::default()).is_err());
        assert!(delete_session(&d.0, &a.meta.id).is_err());
        assert!(edit_session(&d.0, &a.meta.id, "x", "", "").is_err());
        assert_eq!(fs::read(d.0.join(INDEX_FILE)).unwrap(), text, "never overwritten");
        assert!(frame_path(&d.0, &a.meta.id).exists());
    }

    #[test]
    fn other_warden_data_is_untouched() {
        // Simulated data dir with v0.3 files next to the benchmarks folder.
        let d = TempDir::new("store-v03");
        let files = [("settings.json", "{\"theme\":\"x\"}"), ("history.json", "[]"), ("backup.json", "{}")];
        for (n, c) in files {
            fs::write(d.0.join(n), c).unwrap();
        }
        let base = bench_dir(&d.0);
        let a = sample_session("A", "sha-a", vec![10.0; 5]);
        save_session(&base, &a, &Extras::default()).unwrap();
        edit_session(&base, &a.meta.id, "t", "g", "n").unwrap();
        delete_session(&base, &a.meta.id).unwrap();
        for (n, c) in files {
            assert_eq!(fs::read_to_string(d.0.join(n)).unwrap(), c, "{n}");
        }
        let top: Vec<String> =
            fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
        assert_eq!(top.len(), 4, "{top:?}");
    }

    #[test]
    fn file_name_validation() {
        let u = Uuid::new_v4().unwrap();
        assert_eq!(id_from_file_name(&format!("{u}.frames")), Some(u));
        for bad in ["index.json", "x.frames", "..\\x.frames", &format!("{u}.frames.tmp"), &format!("{u}.json")] {
            assert_eq!(id_from_file_name(bad), None, "{bad}");
        }
        assert!(frame_path(Path::new("C:\\base"), &u).ends_with(format!("{u}.frames")));
    }
}
