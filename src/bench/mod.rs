//! Benchmark import and analysis (v0.4). Offline only: Warden reads CSV files
//! the user exported from PresentMon or CapFrameX. It never launches, controls
//! or watches those tools or any game.
//!
//! Layout (plan section 1): parsing, metrics, persistence, comparison and
//! reports are separate modules; the UI only calls the functions here.
//! - `model`   shared types
//! - `parse`, `metrics`, `store`
//! - `compare`, `report`
//!
//! Import flow (UI worker thread):
//! 1. [`parse::parse_file`] streams the file once (SHA-256, progress, Cancel).
//! 2. If it holds several applications, the user picks one (no detection).
//! 3. [`parse::ParsedFile::check_app`] applies the import rules.
//! 4. [`store::find_duplicate`] (same file bytes and application).
//! 5. [`take_session`] builds the session; [`store::save_session`] saves it.

pub mod capture_time;
pub mod compare;
pub mod context;
pub mod hitch;
pub mod metrics;
pub mod model;
pub mod parse;
// 0.9.0 auto-benchmarking, detection only. Hidden: tests and test-instance builds.
#[cfg(any(test, feature = "test-instance"))]
pub mod presentmon;
pub mod report;
pub mod scenario;
pub mod sensor_link;
pub mod sensors;
pub mod store;
pub mod trial;
pub mod verdict;
pub mod warmup;

use crate::ident::Uuid;
use model::{SeriesInfo, Session, SessionMeta};
use parse::ParsedFile;

/// Build a new session from application entry `app` of a parsed file, moving
/// its frames out of `file`. Runs `check_app` first.
pub fn take_session(
    file: &mut ParsedFile,
    app: usize,
    id: Uuid,
    imported_at: u64,
) -> Result<(Session, store::Extras), String> {
    file.check_app(app)?;
    let entry = &mut file.apps[app];
    let series = std::mem::take(&mut entry.series);
    let infos: Vec<SeriesInfo> = series
        .iter()
        .map(|s| SeriesInfo {
            kind: s.kind,
            frames: s.frames.len() as u64,
            invalid: s.invalid,
            unavailable: s.unavailable,
            duration_s: s.frames.iter().map(|v| *v as f64).sum::<f64>() / 1000.0,
        })
        .collect();
    // Run length from the frame times themselves (file timestamps differ by tool).
    let len_s = infos.iter().map(|i| i.duration_s).fold(0.0, f64::max);
    let captured_at = capture_time::start(
        file.format,
        &file.file_name,
        entry.first_t_s,
        len_s,
        file.modified,
        capture_time::local_to_utc,
    );
    let stem =
        std::path::Path::new(&file.file_name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let meta = SessionMeta {
        version: store::META_VERSION,
        id,
        title: if stem.is_empty() { entry.label.clone() } else { stem },
        game: String::new(),
        notes: String::new(),
        application: entry.application.clone(),
        format: file.format,
        tool_version: None,
        file_name: file.file_name.clone(),
        file_size: file.file_size,
        file_sha256: file.sha256.clone(),
        imported_at,
        captured_at,
        dropped: entry.dropped,
        series: infos,
        context: None,
    };
    let extras = store::Extras {
        timestamp_span_s: entry.timestamp_span_s,
        skipped_rows: file.malformed_rows,
        app_label: entry.label.clone(),
        frame_types: entry.frame_types.clone(),
    };
    Ok((Session { meta, series }, extras))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::metrics::{analyze, Sample};
    use crate::bench::model::{Avail, Dropped, MeasurementKind, Metrics, SourceFormat};
    use crate::bench::parse::tests::{fixture_dir, parse_fixture};
    use crate::bench::parse::{parse_file, ImportControl};
    use crate::bench::store::tests::TempDir;
    use std::path::{Path, PathBuf};
    use std::time::Instant;

    fn exact_ctl() -> ImportControl {
        ImportControl { keep_exact: true, ..Default::default() }
    }

    fn rel_ok(a: f64, b: f64, scale: f64) -> bool {
        (a - b).abs() <= 1e-6 * scale.max(a.abs()).max(b.abs()).max(1e-12)
    }

    fn opt(a: &Avail<f64>) -> Option<f64> {
        a.value()
    }

    /// Display rounding used by the UI: FPS 1 decimal, ms 2 decimals.
    fn shown(m: &Metrics) -> Vec<String> {
        let f = |v: Option<f64>, d: usize| v.map(|x| format!("{x:.d$}")).unwrap_or_else(|| "n/a".into());
        vec![
            format!("{}", m.frames),
            f(Some(m.duration_s), 2),
            f(Some(m.avg_fps), 1),
            f(Some(m.avg_ms), 2),
            f(Some(m.median_ms), 2),
            f(opt(&m.p99_ms), 2),
            f(opt(&m.p999_ms), 2),
            f(opt(&m.p99_fps), 1),
            f(opt(&m.p999_fps), 1),
            f(opt(&m.slowest_1pct_avg_fps), 1),
            f(opt(&m.slowest_01pct_avg_fps), 1),
            f(Some(m.std_dev_ms), 2),
            f(Some(m.mean_abs_delta_ms), 2),
            f(Some(m.spikes.threshold_ms), 2),
            format!("{}", m.spikes.indices.len()),
            f(Some(m.spikes.per_minute), 1),
        ]
    }

    /// f32 justification (plan 2.A): metrics from the exact parsed f64 values
    /// and from the stored f32 values agree after display rounding, and every
    /// raw value within 1e-6 relative (dispersion metrics relative to the mean
    /// frame time, the scale they are read against).
    fn assert_f32_agrees(exact: &[f64], stored: &[f32], what: &str) {
        let a = analyze(exact, None);
        let b = analyze(stored, None);
        let (a, b) = match (a, b) {
            (Ok(a), Ok(b)) => (a.metrics, b.metrics),
            (Err(x), Err(y)) => {
                assert_eq!(x, y, "{what}");
                return;
            }
            other => panic!("{what}: {other:?}"),
        };
        // Displayed values must match. The only tolerated difference is a value
        // that lies on a display rounding boundary (e.g. exactly 3.175 ms): there
        // the 6e-8 relative f32 step can tip the last digit, exactly as any
        // other representation change would; f64 itself is ambiguous there.
        let (sa, sb) = (shown(&a), shown(&b));
        for (i, (x, y)) in sa.iter().zip(&sb).enumerate() {
            if x == y {
                continue;
            }
            let (vx, vy): (f64, f64) = (x.parse().unwrap(), y.parse().unwrap());
            let decimals = x.split('.').nth(1).map(|d| d.len()).unwrap_or(0) as i32;
            let unit = 10f64.powi(-decimals);
            assert!((vx - vy).abs() <= unit * 1.0001, "{what}: displayed value {i} differs: {x} vs {y}");
            let raw = (vx.min(vy) + unit / 2.0).max(1e-12);
            let mut raws = vec![
                a.avg_ms,
                a.median_ms,
                a.avg_fps,
                a.duration_s,
                a.std_dev_ms,
                a.mean_abs_delta_ms,
                a.spikes.threshold_ms,
            ];
            for v in [&a.p99_ms, &a.p999_ms, &a.p99_fps, &a.p999_fps, &a.slowest_1pct_avg_fps, &a.slowest_01pct_avg_fps]
            {
                raws.extend(v.value());
            }
            assert!(
                raws.iter().any(|v| (v - raw).abs() <= 1e-6 * raw),
                "{what}: displayed value {i} differs ({x} vs {y}) and is not on a rounding boundary"
            );
            println!("NOTE {what}: value {i} sits on a rounding boundary ({x} vs {y}); tolerated");
        }
        let scale = a.avg_ms;
        let pairs = [
            (a.duration_s, b.duration_s, 0.0),
            (a.avg_fps, b.avg_fps, 0.0),
            (a.avg_ms, b.avg_ms, 0.0),
            (a.median_ms, b.median_ms, 0.0),
            (a.std_dev_ms, b.std_dev_ms, scale),
            (a.mean_abs_delta_ms, b.mean_abs_delta_ms, scale),
            (a.spikes.threshold_ms, b.spikes.threshold_ms, 0.0),
        ];
        for (i, (x, y, s)) in pairs.iter().enumerate() {
            assert!(rel_ok(*x, *y, *s), "{what}: raw value {i} {x} vs {y}");
        }
        for (x, y) in [
            (&a.p99_ms, &b.p99_ms),
            (&a.p999_ms, &b.p999_ms),
            (&a.p99_fps, &b.p99_fps),
            (&a.p999_fps, &b.p999_fps),
            (&a.slowest_1pct_avg_fps, &b.slowest_1pct_avg_fps),
            (&a.slowest_01pct_avg_fps, &b.slowest_01pct_avg_fps),
        ] {
            match (x, y) {
                (Avail::Value(x), Avail::Value(y)) => assert!(rel_ok(*x, *y, 0.0), "{what}: {x} vs {y}"),
                (Avail::Unavailable(x), Avail::Unavailable(y)) => assert_eq!(x, y),
                _ => panic!("{what}: availability differs"),
            }
        }
        assert_eq!(a.spikes.indices, b.spikes.indices, "{what}: spikes");
    }

    /// Parse → check → store in a temp dir → reload → metrics, with the f32
    /// check for every series. Returns the stored sessions.
    fn end_to_end(path: &Path) -> Vec<(Session, store::Extras)> {
        let what = path.file_name().unwrap().to_string_lossy().to_string();
        let mut f = parse_file(path, &exact_ctl()).unwrap_or_else(|e| panic!("{what}: {e}"));
        let dir = TempDir::new("e2e");
        let mut out = Vec::new();
        for i in 0..f.apps.len() {
            if f.check_app(i).is_err() {
                continue;
            }
            let exact = f.apps[i].exact.clone();
            let label = f.apps[i].label.clone();
            let (s, ex) = take_session(&mut f, i, Uuid::new_v4().unwrap(), 1).unwrap();
            store::save_session(&dir.0, &s, &ex).unwrap();
            let (back, ex2) = store::load_session(&dir.0, &s.meta.id).unwrap();
            assert_eq!(back.series, s.series, "{what}/{label}: frames are stored bit-exactly");
            // serde_json may differ by one ULP when reading an f64 back.
            let mut m1 = back.meta.clone();
            let mut m2 = s.meta.clone();
            for (a, b) in m1.series.iter_mut().zip(m2.series.iter_mut()) {
                assert!(rel_ok(a.duration_s, b.duration_s, 0.0));
                a.duration_s = 0.0;
                b.duration_s = 0.0;
            }
            assert_eq!(m1, m2, "{what}/{label}");
            let (mut e1, mut e2) = (ex2.clone(), ex.clone());
            match (e1.timestamp_span_s.take(), e2.timestamp_span_s.take()) {
                (Some(a), Some(b)) => assert!(rel_ok(a, b, 0.0)),
                (a, b) => assert_eq!(a, b),
            }
            assert_eq!(e1, e2);
            for (si, series) in back.series.iter().enumerate() {
                assert_eq!(exact[si].len(), series.frames.len());
                assert_f32_agrees(&exact[si], &series.frames, &format!("{what}/{label}/{:?}", series.kind));
            }
            out.push((back, ex2));
        }
        out
    }

    /// Real captures from a reference PC, with their original names (kept out of git):
    /// the run's start comes from the file name. Read-only.
    #[test]
    #[ignore]
    fn real_capture_times() {
        let dir = fixture_dir().join("real");
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut seen = 0;
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("PresentMon-") || name.starts_with("CapFrameX-")) {
                continue;
            }
            let mut f = parse_file(&e.path(), &ImportControl::default()).unwrap();
            let i = f.apps.iter().position(|a| a.application.as_deref() == Some("GenshinImpact.exe")).unwrap();
            let (s, _) = take_session(&mut f, i, Uuid::new_v4().unwrap(), 0).unwrap();
            let at = s.meta.captured_at.expect("capture time from the file name");
            let len = s.meta.series[0].duration_s;
            println!("{name}: starts {at} (UTC), {len:.1} s");
            // Both captures were taken on 2026-12-12 between 08:56 and 09:03 local (UTC-5).
            let day = 20_799 * 86_400;
            assert!((day + 13 * 3600 + 55 * 60..day + 14 * 3600 + 3 * 60).contains(&at), "{at}");
            seen += 1;
        }
        println!("{seen} real captures checked");
    }

    #[test]
    fn synthetic_fixtures_end_to_end() {
        let mut imported = 0;
        let mut names: Vec<PathBuf> =
            std::fs::read_dir(fixture_dir()).unwrap().map(|e| e.unwrap().path()).filter(|p| p.is_file()).collect();
        names.sort();
        for p in names {
            if parse_file(&p, &ImportControl::default()).is_ok() {
                imported += end_to_end(&p).len();
            }
        }
        assert!(imported >= 10, "{imported}");
    }

    #[test]
    fn take_session_moves_frames_and_records_meta() {
        let mut f = parse_fixture("SYNTHETIC-presentmon1.csv").unwrap();
        let id = Uuid::new_v4().unwrap();
        let (s, ex) = take_session(&mut f, 0, id, 42).unwrap();
        assert_eq!(s.meta.id, id);
        assert_eq!(s.meta.title, "SYNTHETIC-presentmon1");
        assert_eq!(s.meta.game, "", "never detected");
        assert_eq!(s.meta.imported_at, 42);
        assert_eq!(s.meta.dropped, Dropped::Reported(2));
        assert_eq!(s.meta.series.len(), 2);
        assert_eq!(s.meta.series[0].frames, 20);
        assert!(f.apps[0].series.is_empty(), "moved, not copied");
        assert_eq!(ex.app_label, "SyntheticGame.exe");
        let mut bad = parse_fixture("SYNTHETIC-invalid-values.csv").unwrap();
        assert!(take_session(&mut bad, 0, id, 1).is_err());
    }

    // -----------------------------------------------------------------------
    // Maintainer-supplied real exports (tests/fixtures/bench/real/*.csv)
    // -----------------------------------------------------------------------

    fn real_dir() -> PathBuf {
        fixture_dir().join("real")
    }

    #[test]
    fn real_exports_end_to_end() {
        let mut files: Vec<PathBuf> =
            std::fs::read_dir(real_dir()).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default();
        files.retain(|p| p.extension().map(|e| e.eq_ignore_ascii_case("csv")).unwrap_or(false));
        files.sort();
        if files.is_empty() {
            println!("NOTE: no real exports in tests/fixtures/bench/real; real-file compatibility NOT VERIFIED.");
            return;
        }
        for p in files {
            let sessions = end_to_end(&p);
            assert!(!sessions.is_empty(), "{}: nothing importable", p.display());
            for (s, ex) in &sessions {
                println!("{}: {} ({:?})", p.file_name().unwrap().to_string_lossy(), ex.app_label, s.meta.format);
                for series in &s.series {
                    let m = metrics::compute(&series.frames, series.kind).unwrap();
                    println!(
                        "  {:?}: n={} avg={:.3} FPS P99 FPS={:?} unavailable={} invalid={}",
                        series.kind,
                        m.frames,
                        m.avg_fps,
                        m.p99_fps.value(),
                        series.unavailable,
                        series.invalid.total()
                    );
                }
            }
        }
    }

    /// Values checked independently with PowerShell (Import-Csv / Measure-Object)
    /// over the raw columns; see docs/benchmark-metrics.md.
    #[test]
    fn real_presentmon_known_values() {
        let p = real_dir().join("REAL-presentmon-genshin-2026-12-12.csv");
        if !p.exists() {
            println!("NOTE: real PresentMon export not present; skipped.");
            return;
        }
        let f = parse_file(&p, &exact_ctl()).unwrap();
        assert_eq!(f.format, SourceFormat::PresentMon2);
        assert_eq!(f.encoding, parse::TextEncoding::Utf8Bom);
        assert_eq!(f.data_rows, 63_247);
        assert_eq!(f.malformed_rows, 0);
        let labels: Vec<&str> = f.apps.iter().map(|a| a.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "firefox.exe",
                "dwm.exe (PID 2004, swap chain 0x0)",
                "GenshinImpact.exe",
                "dwm.exe (PID 2004, swap chain 0x100000000)"
            ]
        );
        let g = &f.apps[2];
        assert_eq!(g.rows, 56_461);
        assert_eq!(g.dropped, Dropped::NotReported);
        assert!(g.frame_types.is_empty());
        assert_eq!(g.series.len(), 2, "no FrameTime column");
        let pres = &g.series[0];
        assert_eq!(pres.kind, Some(MeasurementKind::PresentInterval));
        assert_eq!(pres.frames.len(), 56_461);
        assert_eq!(pres.invalid.total(), 0);
        let disp = &g.series[1];
        assert_eq!(disp.kind, Some(MeasurementKind::DisplayInterval));
        assert_eq!(disp.unavailable, 939);
        assert_eq!(disp.frames.len(), 55_522);
        assert_eq!(disp.invalid.total(), 0);
        let m = metrics::compute(&g.exact[0], pres.kind).unwrap();
        assert!((m.duration_s * 1000.0 - 161046.4886).abs() < 1e-3, "{}", m.duration_s);
        assert!((m.avg_fps - 350.588_208_975).abs() < 1e-6, "{}", m.avg_fps);
        assert_eq!(m.median_ms, 2.6454);
        assert_eq!(m.p99_ms.value(), Some(4.7708));
        assert_eq!(m.p999_ms.value(), Some(18.9647));
        assert!((m.slowest_1pct_avg_fps.value().unwrap() - 81.896_944_277).abs() < 1e-6);
        assert!((m.slowest_01pct_avg_fps.value().unwrap() - 14.630_179_478).abs() < 1e-6);
        let d = metrics::compute(&g.exact[1], disp.kind).unwrap();
        assert!((d.avg_fps - 344.760_929_504).abs() < 1e-6, "{}", d.avg_fps);
        assert!((g.timestamp_span_s.unwrap() - (161046.8349 - 2.9183) / 1000.0).abs() < 1e-9);
    }

    #[test]
    fn real_capframex_known_values() {
        let p = real_dir().join("REAL-capframex-genshin-2026-12-12.csv");
        if !p.exists() {
            println!("NOTE: real CapFrameX export not present; skipped.");
            return;
        }
        let f = parse_file(&p, &exact_ctl()).unwrap();
        assert_eq!(f.format, SourceFormat::CapFrameX);
        assert_eq!(f.encoding, parse::TextEncoding::Utf8);
        assert_eq!(f.data_rows, 44_214);
        assert_eq!(f.malformed_rows, 0);
        assert_eq!(f.apps.len(), 1);
        let g = &f.apps[0];
        assert_eq!(g.label, "GenshinImpact.exe");
        assert_eq!(g.dropped, Dropped::NotReported);
        assert_eq!(g.frame_types, vec![("Application".to_string(), 44_214)]);
        assert_eq!(g.series[0].frames.len(), 44_214);
        assert_eq!(g.series[1].frames.len(), 44_214);
        assert_eq!(g.series[1].unavailable, 0);
        let m = metrics::compute(&g.exact[0], g.series[0].kind).unwrap();
        assert!((m.duration_s * 1000.0 - 120096.8756).abs() < 1e-3, "{}", m.duration_s);
        assert!((m.avg_fps - 368.152_791_479).abs() < 1e-6, "{}", m.avg_fps);
        assert_eq!(m.median_ms, 2.3979);
        assert_eq!(m.p99_ms.value(), Some(4.5268));
        assert_eq!(m.p999_ms.value(), Some(36.9932));
        assert!((m.slowest_1pct_avg_fps.value().unwrap() - 49.212_823_120).abs() < 1e-6);
        assert!((m.slowest_01pct_avg_fps.value().unwrap() - 7.829_476_098).abs() < 1e-6);
        let d = metrics::compute(&g.exact[1], g.series[1].kind).unwrap();
        assert!((d.avg_fps - 368.161_291_903).abs() < 1e-6, "{}", d.avg_fps);
        // `TimeInSeconds` holds milliseconds in this export.
        assert!((g.timestamp_span_s.unwrap() - (643190.0919 - 523096.858) / 1000.0).abs() < 1e-9);
        assert!(f.check_app(0).is_ok());
    }

    // -----------------------------------------------------------------------
    // Large-import measurement (run manually in release mode):
    //   cargo test --release -- --ignored large_import_measurements --nocapture
    // -----------------------------------------------------------------------

    fn working_set() -> (u64, u64) {
        use windows_sys::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        // SAFETY: valid out-struct with its size; the pseudo-handle needs no closing.
        unsafe {
            let mut c: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
            c.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
            GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb);
            (c.WorkingSetSize as u64, c.PeakWorkingSetSize as u64)
        }
    }

    fn write_big_csv(path: &Path, frames: usize) {
        use std::io::Write;
        let mut w = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path).unwrap());
        writeln!(w, "# SYNTHETIC large-import measurement file").unwrap();
        writeln!(
            w,
            "Application,ProcessID,SwapChainAddress,TimeInMs,MsBetweenPresents,MsBetweenDisplayChange,FrameTime"
        )
        .unwrap();
        let mut x: u64 = 0x2545_F491_4F6C_DD1D;
        let mut t = 0.0f64;
        for i in 0..frames {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            let base = 3.0 + (x % 1000) as f64 / 100.0; // 3 .. 13 ms
            let v = if i % 997 == 0 { base * 4.0 } else { base };
            t += v;
            writeln!(w, "Game.exe,1,0x1,{t:.4},{v:.4},{:.4},{:.4}", v + 0.0123, v - 0.0123).unwrap();
        }
        w.flush().unwrap();
    }

    #[test]
    #[ignore]
    fn large_import_measurements() {
        let dir = TempDir::new("large");
        println!("Large-import measurement (development machine only)");
        let mut last_peak = working_set().1;
        for &n in &[1_000_000usize, 2_500_000, 5_000_000] {
            let csv = dir.0.join(format!("SYNTHETIC-large-{n}.csv"));
            write_big_csv(&csv, n);
            let size = std::fs::metadata(&csv).unwrap().len();
            let (ws0, _) = working_set();

            let t = Instant::now();
            let mut f = parse_file(&csv, &ImportControl::default()).unwrap();
            let parse_s = t.elapsed().as_secs_f64();
            let app = &f.apps[0];

            let t = Instant::now();
            for s in &app.series {
                let mut c = s.frames.clone();
                c.sort_unstable_by(|a, b| a.total_order(b));
                std::hint::black_box(&c);
            }
            let sort_s = t.elapsed().as_secs_f64();

            let t = Instant::now();
            let analyses: Vec<_> = app.series.iter().map(|s| analyze(&s.frames, s.kind).unwrap()).collect();
            let analyze_s = t.elapsed().as_secs_f64();

            let t = Instant::now();
            let graphs: Vec<_> = app.series.iter().map(|s| metrics::GraphIndex::new(&s.frames)).collect();
            let graph_build_s = t.elapsed().as_secs_f64();
            let g = &graphs[0];
            let t = Instant::now();
            let reps = 100;
            let mut pts = 0;
            for _ in 0..reps {
                pts += g.points(&app.series[0].frames, 0.0, g.total_s(), 1500).len();
            }
            let graph_full_ms = t.elapsed().as_secs_f64() * 1000.0 / reps as f64;
            let t = Instant::now();
            let mid = g.total_s() / 2.0;
            for _ in 0..reps {
                pts += g.points(&app.series[0].frames, mid, mid + g.total_s() / 50.0, 1500).len();
            }
            let graph_zoom_ms = t.elapsed().as_secs_f64() * 1000.0 / reps as f64;
            std::hint::black_box(pts);

            let store_dir = dir.0.join(format!("store-{n}"));
            let t = Instant::now();
            let (s, ex) = take_session(&mut f, 0, Uuid::new_v4().unwrap(), 1).unwrap();
            store::save_session(&store_dir, &s, &ex).unwrap();
            let save_s = t.elapsed().as_secs_f64();
            let id = s.meta.id;
            drop(s);
            let t = Instant::now();
            let (back, _) = store::load_session(&store_dir, &id).unwrap();
            let load_s = t.elapsed().as_secs_f64();
            let frame_file = std::fs::metadata(store::frame_path(&store_dir, &id)).unwrap().len();
            let (_, peak) = working_set();
            // Sizes run in ascending order, so this size sets the new peak.
            assert!(peak >= last_peak);
            let peak_increase = peak.saturating_sub(ws0);
            last_peak = peak;
            drop(back);
            drop(analyses);
            drop(graphs);
            drop(f);

            // Cancel latency: cancel once half of the file has been read.
            let ctl = std::sync::Arc::new(ImportControl::default());
            let c2 = ctl.clone();
            let p2 = csv.clone();
            let h = std::thread::spawn(move || parse_file(&p2, &c2));
            while ctl.bytes_read.load(std::sync::atomic::Ordering::Relaxed) < size / 2 {
                std::thread::yield_now();
            }
            let t = Instant::now();
            ctl.cancel();
            let r = h.join().unwrap();
            let cancel_ms = t.elapsed().as_secs_f64() * 1000.0;
            assert!(matches!(r, Err(parse::ParseError::Cancelled)), "parse was not cancelled");

            println!(
                "frames={n} series=3 csv={:.1} MB | parse {parse_s:.2} s | sort 3 series {sort_s:.3} s | \
                 metrics+histogram 3 series {analyze_s:.3} s | graph index {graph_build_s:.3} s, query full {graph_full_ms:.3} ms, \
                 zoomed {graph_zoom_ms:.3} ms | save {save_s:.2} s ({:.1} MB frame file), load {load_s:.2} s | \
                 peak working set +{:.0} MB (process peak {:.0} MB) | cancel {cancel_ms:.1} ms",
                size as f64 / 1e6,
                frame_file as f64 / 1e6,
                peak_increase as f64 / 1_048_576.0,
                peak as f64 / 1_048_576.0,
            );
            let _ = std::fs::remove_file(&csv);
        }
    }
}
