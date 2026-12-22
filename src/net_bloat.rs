//! User-initiated bufferbloat test: latency at idle vs. under download/upload load.
//!
//! Latency: ICMP echo (IcmpSendEcho, user mode) every 200 ms.
//! Load: Windows' built-in curl.exe against Cloudflare's public speed-test endpoint,
//! with strictly bounded request sizes, run counts and durations.
//! Phases: idle, download, upload, then (optionally) download and upload at once.

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::net_trace::{resolve_v4, EchoOutcome, Icmp};
use crate::util::lock;

/// Shown to the user before the test runs.
pub const EXPLANATION: &str = "\
What is bufferbloat? When your connection is busy (a download, a cloud backup, someone \
streaming), routers and modems can queue up far more data than they need to. Every packet \
then waits in that queue, so your game's packets arrive late even though nothing is \"broken\". \
The result is lag spikes and rubber-banding whenever anything else uses the connection.

What this test does: it measures your ping to the latency target (1.1.1.1 by default) in up \
to four phases: first while the connection is idle, then while it fills your download, then \
while it fills your upload, and finally while it fills both at once (like a game running next \
to a download and a cloud backup). The load is generated with Windows' built-in curl.exe \
against Cloudflare's public speed-test endpoint (speed.cloudflare.com). The grade is based on \
how much your typical (median) ping rises under load compared to idle, in the worst loaded \
phase. The 95th percentile, the slowest 1 in 20 pings, is shown as well, because short spikes \
are what you notice in a game.

Was the line really full? A test that does not fill your connection cannot show all of its \
bufferbloat. Warden checks whether the load stopped at your speed cap and, in the combined \
phase, compares the speed reached with what each direction reached on its own. If the line \
may not have been full, the grade is marked as possibly understating bufferbloat.

Data used: roughly your connection speed multiplied by the phase length, for each loaded \
phase (for example about 200 MB down and 40 MB up on a 100/20 Mbps line with 8-second \
phases, including the combined phase). Hard limits: each download phase never uses more than \
500 MB and each upload phase never more than 150 MB, no matter how fast your connection is, \
so the whole test stays under 1,000 MB down and 300 MB up. Once a limit is reached the load \
stops early. Setting a speed cap or turning off the combined phase lowers this further. You \
can cancel at any time, and all transfers stop immediately.

Limitations: other devices and apps on your network add noise, and Wi-Fi adds its own latency \
variation. Some ISPs shape speed-test traffic differently from other traffic. Results also \
depend on the test endpoint and the route to it. If you set a speed cap below your line \
speed, the link may not fill and bufferbloat can be under-reported.

What fixes it: changing DNS servers does NOT fix bufferbloat, and no PC tweak can fix a queue \
that lives in your router or modem. The real fix is Smart Queue Management (SQM) on your \
router, using algorithms such as CAKE or fq_codel (sometimes labelled \"QoS\", \"Smart QoS\" \
or \"Adaptive QoS\"), set to slightly below your measured line speed.";

#[derive(Clone, Debug)]
pub struct BloatConfig {
    /// Seconds per phase (idle, download, upload). Clamped to 5..=15.
    pub phase_secs: u32,
    /// Optional caps; None = uncapped (still bounded by phase duration).
    pub down_limit_mbps: Option<u32>,
    pub up_limit_mbps: Option<u32>,
    /// Latency probe target (IPv4 or hostname). Default "1.1.1.1".
    pub ping_target: String,
    /// Run a fourth phase that downloads and uploads at the same time (same caps
    /// and per-phase data limits as the single-direction phases).
    pub combined: bool,
    /// This PC was downloading or uploading just before the test (Run anyway).
    pub started_busy: bool,
}

impl Default for BloatConfig {
    fn default() -> Self {
        BloatConfig {
            phase_secs: 8,
            down_limit_mbps: None,
            up_limit_mbps: None,
            ping_target: "1.1.1.1".into(),
            combined: true,
            started_busy: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BloatPhase {
    Idle,
    Download,
    Upload,
    /// Download and upload at the same time.
    Both,
}

#[derive(Clone, Debug, Default)]
pub struct PhaseResult {
    pub median_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub jitter_ms: f64,
    pub loss_pct: f64,
    pub samples: usize,
    /// Achieved throughput during the phase (None for idle or if unmeasurable).
    /// In the combined phase this is the download side.
    pub throughput_mbps: Option<f64>,
    /// Combined phase only: the upload side's throughput.
    pub upload_mbps: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct BloatProgress {
    pub running: bool,
    pub finished: bool,
    pub cancelled: bool,
    pub phase: Option<BloatPhase>,
    pub phase_elapsed_secs: f32,
    pub idle: Option<PhaseResult>,
    pub download: Option<PhaseResult>,
    pub upload: Option<PhaseResult>,
    /// Combined phase (download and upload at once); None when not run.
    pub both: Option<PhaseResult>,
    /// "A+".."F" from added latency under load; None if not computable.
    pub grade: Option<String>,
    /// Worst loaded median minus idle median (ms, >= 0); set together with `grade`.
    pub added_ms: Option<f64>,
    /// Worst loaded 95th percentile minus idle 95th percentile (ms, >= 0). Reported
    /// next to the grade; the grade itself stays median-based.
    pub added_p95_ms: Option<f64>,
    /// The line may not have been full in a graded phase (speed cap reached, data
    /// limit reached, or the combined phase fell well short of the single-direction
    /// speeds), so the grade may understate bufferbloat. Reasons are in `notes`.
    pub may_understate: bool,
    /// Live latency samples for the graph: (phase, rtt ms or None = loss).
    pub live: Vec<(BloatPhase, Option<f64>)>,
    pub error: Option<String>,
    /// Honest caveats discovered during the run (e.g. load generator unavailable).
    pub notes: Vec<String>,
}

pub struct BloatHandle {
    cancel: Arc<AtomicBool>,
}

impl BloatHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

// ---------------------------------------------------------------------------
// Constants / bounds
// ---------------------------------------------------------------------------

/// Windows' built-in curl.exe (%SystemRoot%\System32), so non-C: installs work.
fn curl_path() -> std::path::PathBuf {
    crate::util::tool_path("curl.exe")
}
const DOWN_URL: &str = "https://speed.cloudflare.com/__down?bytes=";
const UP_URL: &str = "https://speed.cloudflare.com/__up";
/// The endpoint answers 403 for requests of 100 MB or more.
const MAX_DOWN_BYTES_PER_REQ: u64 = 99_000_000;
/// Assumed per-stream rate when uncapped (only used to size requests).
const DEFAULT_STREAM_RATE: u64 = 60_000_000;
const DOWN_STREAMS: usize = 4;
const UP_STREAMS: usize = 2;
const MAX_UP_FILE: u64 = 50_000_000;
/// Hard per-phase data budgets (bytes requested / reported by curl, summed over all runs).
pub const MAX_DOWN_PHASE_BYTES: u64 = 500_000_000;
pub const MAX_UP_PHASE_BYTES: u64 = 150_000_000;
/// Smallest download request worth starting.
const MIN_DOWN_REQ: u64 = 100_000;
/// A stream that finishes early may be restarted, at most this many runs in total.
const MAX_RUNS_DOWN: u32 = 4;
const MAX_RUNS_UP: u32 = 6;
/// Only restart a stream if at least this much of the phase remains.
const MIN_RESTART_SECS: f64 = 1.5;
const PROBE_INTERVAL_MS: u64 = 200;
const PROBE_TIMEOUT_MS: u32 = 1000;
const LIVE_CAP: usize = 600;
const END_GRACE: Duration = Duration::from_millis(1500);

fn phase_index(p: BloatPhase) -> usize {
    match p {
        BloatPhase::Idle => 0,
        BloatPhase::Download => 1,
        BloatPhase::Upload => 2,
        BloatPhase::Both => 3,
    }
}

fn phase_from_code(c: u8) -> Option<BloatPhase> {
    match c {
        1 => Some(BloatPhase::Idle),
        2 => Some(BloatPhase::Download),
        3 => Some(BloatPhase::Upload),
        4 => Some(BloatPhase::Both),
        _ => None,
    }
}

fn phase_code(p: Option<BloatPhase>) -> u8 {
    p.map(|p| phase_index(p) as u8 + 1).unwrap_or(0)
}

struct Shared {
    progress: Arc<Mutex<BloatProgress>>,
    cancel: Arc<AtomicBool>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    /// Phase the prober tags samples with (0 = not sampling).
    cur_phase: AtomicU8,
    prober_busy: AtomicBool,
    stop_prober: AtomicBool,
    samples: Mutex<[Vec<Option<f64>>; 4]>,
}

impl Shared {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }
    fn update(&self, f: impl FnOnce(&mut BloatProgress)) {
        {
            let mut p = lock(&self.progress);
            f(&mut p);
        }
        (self.on_update)();
    }
    fn note(&self, s: impl Into<String>) {
        let s = s.into();
        self.update(|p| p.notes.push(s));
    }
}

pub fn start(
    config: BloatConfig,
    progress: Arc<Mutex<BloatProgress>>,
    on_update: impl Fn() + Send + Sync + 'static,
) -> BloatHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let shared = Arc::new(Shared {
        progress: Arc::clone(&progress),
        cancel: Arc::clone(&cancel),
        on_update: Arc::new(on_update),
        cur_phase: AtomicU8::new(0),
        prober_busy: AtomicBool::new(false),
        stop_prober: AtomicBool::new(false),
        samples: Mutex::new([Vec::new(), Vec::new(), Vec::new(), Vec::new()]),
    });
    shared.update(|p| *p = BloatProgress { running: true, ..Default::default() });

    let sh = Arc::clone(&shared);
    let spawned = std::thread::Builder::new().name("warden-bloat".into()).spawn(move || {
        let res = crate::crash::guarded(|| run_test(&sh, &config));
        sh.cur_phase.store(0, Ordering::SeqCst);
        let cancelled = sh.cancelled();
        sh.update(|p| {
            if let Err(e) = res {
                p.error = Some(e);
            }
            p.cancelled = cancelled;
            p.phase = None;
            p.running = false;
            p.finished = true;
        });
    });
    if let Err(e) = spawned {
        shared.update(|p| {
            p.error = Some(format!("Could not start bufferbloat test thread: {e}"));
            p.running = false;
            p.finished = true;
        });
    }
    BloatHandle { cancel }
}

/// Stops and joins the prober thread when dropped (every exit path).
struct ProberGuard {
    shared: Arc<Shared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ProberGuard {
    fn drop(&mut self) {
        self.shared.stop_prober.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Deletes the upload payload file when dropped (every exit path).
struct TempFile(PathBuf);

impl Drop for TempFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run_test(sh: &Arc<Shared>, cfg: &BloatConfig) -> Result<(), String> {
    let phase_secs = cfg.phase_secs.clamp(5, 15);
    let target = if cfg.ping_target.trim().is_empty() { "1.1.1.1" } else { cfg.ping_target.trim() };
    let dest = resolve_v4(target)?;
    if !curl_path().is_file() {
        return Err("curl.exe not available".into());
    }

    let down_rate = cfg.down_limit_mbps.filter(|&m| m > 0).map(|m| stream_rate(m, DOWN_STREAMS));
    let up_rate = cfg.up_limit_mbps.filter(|&m| m > 0).map(|m| stream_rate(m, UP_STREAMS));

    // Latency prober.
    let psh = Arc::clone(sh);
    let thread = std::thread::Builder::new()
        .name("warden-bloat-ping".into())
        .spawn(move || prober(psh, dest))
        .map_err(|e| format!("Could not start latency prober: {e}"))?;
    let _prober = ProberGuard { shared: Arc::clone(sh), thread: Some(thread) };

    // Phase 1: idle.
    let Some(idle) = run_phase(sh, BloatPhase::Idle, phase_secs, &[]) else { return Ok(()) };
    let idle = idle.result;
    sh.update(|p| p.idle = Some(idle.clone()));

    // Phase 2: download.
    let dl_spec =
        LoadSpec { streams: DOWN_STREAMS, max_runs: MAX_RUNS_DOWN, kind: LoadKind::Download { rate: down_rate } };
    let Some(download) = run_phase(sh, BloatPhase::Download, phase_secs, &[&dl_spec]) else { return Ok(()) };
    sh.update(|p| p.download = Some(download.result.clone()));

    // Phase 3: upload (bounded temp payload, deleted on every exit path; the
    // combined phase reuses it).
    let per_stream = up_rate.unwrap_or(DEFAULT_STREAM_RATE);
    let size = MAX_UP_FILE.min(per_stream.saturating_mul(phase_secs as u64)).max(64 * 1024);
    let file = create_payload(size, &sh.cancel).map_err(|e| format!("Could not create upload payload: {e}"))?;
    if sh.cancelled() {
        return Ok(());
    }
    let ul_spec = LoadSpec {
        streams: UP_STREAMS,
        max_runs: MAX_RUNS_UP,
        kind: LoadKind::Upload { rate: up_rate, file: file.0.clone(), size },
    };
    let Some(upload) = run_phase(sh, BloatPhase::Upload, phase_secs, &[&ul_spec]) else { return Ok(()) };
    sh.update(|p| p.upload = Some(upload.result.clone()));

    // Phase 4 (optional): download and upload at once, same caps and per-phase limits.
    let both = if cfg.combined {
        let Some(both) = run_phase(sh, BloatPhase::Both, phase_secs, &[&dl_spec, &ul_spec]) else { return Ok(()) };
        sh.update(|p| p.both = Some(both.result.clone()));
        Some(both)
    } else {
        None
    };
    drop(file);
    grade_run(sh, cfg, &idle, &download, &upload, both.as_ref());
    Ok(())
}

/// Notes, caveats and the grade from the measured phases.
fn grade_run(
    sh: &Shared,
    cfg: &BloatConfig,
    idle: &PhaseResult,
    download: &PhaseOutcome,
    upload: &PhaseOutcome,
    both: Option<&PhaseOutcome>,
) {
    // Was the line actually full? Caveats only; they never lower the grade.
    let mut may_understate = cfg.started_busy;
    if cfg.started_busy {
        sh.note(BUSY_START_NOTE);
    }
    for (o, cap, label) in [(download, cfg.down_limit_mbps, "Download"), (upload, cfg.up_limit_mbps, "Upload")] {
        if o.load_ok && cap_limited(cap, o.result.throughput_mbps) {
            may_understate = true;
            sh.note(format!(
                "{label} load reached your {} Mbps speed cap, so the line itself may not have been full. \
                 Bufferbloat may be understated; a higher cap or no cap tests it fully.",
                cap.unwrap_or(0)
            ));
        }
    }
    if let Some(b) = both.filter(|b| b.load_ok) {
        let down_share = load_share(download.result.throughput_mbps, b.result.throughput_mbps);
        let up_share = load_share(upload.result.throughput_mbps, b.result.upload_mbps);
        match combined_line_full(down_share, up_share) {
            Some(true) => {}
            Some(false) => {
                may_understate = true;
                sh.note(format!(
                    "In the combined phase the load reached {} of the download speed and {} of the upload \
                     speed measured on their own, so the line may not have been full. Bufferbloat may be \
                     understated.",
                    fmt_share(down_share),
                    fmt_share(up_share)
                ));
            }
            None => sh.note(
                "Could not compare the combined phase's speed with the single-direction phases, so it is \
                 unknown whether the line was full during it.",
            ),
        }
    }

    // Grade (median-based, as before) plus the 95th-percentile rise for context.
    let loads: Vec<(&PhaseOutcome, &str)> =
        [Some((download, "Download")), Some((upload, "Upload")), both.map(|b| (b, "Combined"))]
            .into_iter()
            .flatten()
            .filter(|(o, _)| o.load_ok)
            .collect();
    for (_, label) in loads.iter().filter(|(o, _)| !o.long_enough) {
        may_understate = true;
        sh.note(format!("{label} phase: the load ended in under {} s, too short to grade.", MIN_LOADED_MS / 1000.0));
    }
    let graded: Vec<&PhaseOutcome> = loads.iter().map(|(o, _)| *o).filter(|o| o.long_enough).collect();
    // A data or request limit stopped the load early (already explained in a note).
    if graded.iter().any(|o| o.limited) {
        may_understate = true;
    }
    // Pings lost only while the line was busy are the worst case of
    // bufferbloat, so they count in the grade as the full wait for a reply.
    let loaded: Vec<Option<f64>> = graded.iter().map(|o| graded_median(&o.replies, &o.result, idle.loss_pct)).collect();
    if graded.iter().any(|o| excess_lost(&o.result, idle.loss_pct) > 0) {
        let worst = graded.iter().map(|o| o.result.loss_pct).fold(0.0, f64::max);
        sh.note(format!(
            "Up to {worst:.0}% of pings got no reply within {PROBE_TIMEOUT_MS} ms under load, more than at idle. The \
             grade counts the time without a reply as {PROBE_TIMEOUT_MS} ms; the table's median and 95th percentile use replies only."
        ));
    }
    let loaded_p95: Vec<Option<f64>> = graded.iter().map(|o| o.result.p95_ms).collect();
    let grade = compute_grade(idle.median_ms, &loaded);
    let added = added_latency(idle.median_ms, &loaded);
    let added_p95 = added_latency(idle.p95_ms, &loaded_p95);
    if grade.is_none() {
        if idle.median_ms.is_none() {
            sh.note("No ping replies at idle, so no grade could be computed (is ICMP to the target blocked?).");
        } else if loads.is_empty() {
            sh.note("No load could be generated, so no grade was computed.");
        } else if loaded.is_empty() {
            sh.note("No load ran long enough, so no grade was computed.");
        } else {
            sh.note("No ping replies under load, so no grade could be computed.");
        }
    }
    sh.update(|p| {
        p.grade = grade.map(str::to_string);
        p.added_ms = added;
        // From replies only, so it says nothing when lost pings make the median worse.
        p.added_p95_ms = added_p95.filter(|p95| grade.is_some() && added.is_none_or(|a| *p95 >= a));
        p.may_understate = grade.is_some() && may_understate;
    });
}

/// Upper bound of the bytes one load phase can move: the speed cap × phase length
/// (+1 s slack for curl's rate limiter), never more than the hard phase budget.
pub fn phase_max_bytes(limit_mbps: Option<u32>, phase_secs: u32, budget: u64) -> u64 {
    let secs = phase_secs.clamp(5, 15) as u64 + 1;
    match limit_mbps.filter(|&m| m > 0) {
        Some(m) => (m as u64 * 1_000_000 / 8).saturating_mul(secs).min(budget),
        None => budget,
    }
}

/// Worst-case (download, upload) bytes for a whole test with this configuration.
/// Each direction loads the line in its own phase and again in the combined phase.
pub fn max_data_bytes(cfg: &BloatConfig) -> (u64, u64) {
    let phases = if cfg.combined { 2 } else { 1 };
    (
        phase_max_bytes(cfg.down_limit_mbps, cfg.phase_secs, MAX_DOWN_PHASE_BYTES) * phases,
        phase_max_bytes(cfg.up_limit_mbps, cfg.phase_secs, MAX_UP_PHASE_BYTES) * phases,
    )
}

/// Number of phases a run with this configuration measures (idle included).
pub fn phase_count(cfg: &BloatConfig) -> u32 {
    if cfg.combined {
        4
    } else {
        3
    }
}

/// Size of the next run within the phase budget: `wanted` trimmed to what is left,
/// or None when less than `min` remains (the budget is exhausted).
fn next_run_bytes(wanted: u64, committed: u64, budget: u64, min: u64) -> Option<u64> {
    let n = wanted.min(budget.saturating_sub(committed));
    if n == 0 || n < min {
        None
    } else {
        Some(n)
    }
}

/// Replace a finished run's reservation with the bytes curl reported (never more than
/// reserved; the full reservation when curl's output could not be read).
fn settle_run(committed: u64, reserved: u64, reported: Option<f64>) -> u64 {
    let used = match reported {
        Some(b) if b.is_finite() && b >= 0.0 => (b.ceil() as u64).min(reserved),
        _ => reserved,
    };
    committed.saturating_sub(reserved).saturating_add(used)
}

/// Bytes/second per stream for a total cap in Mbps.
fn stream_rate(mbps: u32, streams: usize) -> u64 {
    ((mbps as u64 * 1_000_000 / 8) / streams as u64).max(1000)
}

fn create_payload(size: u64, cancel: &AtomicBool) -> std::io::Result<TempFile> {
    let nanos =
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
    let path = std::env::temp_dir().join(format!("warden_bloat_{}_{nanos}.bin", std::process::id()));
    // A new file only: never opens or follows anything already at this name (a planted
    // link in %TEMP%), which matters when Warden runs as administrator.
    let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)?;
    let guard = TempFile(path);
    let mut f = std::io::BufWriter::new(file);
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15 ^ nanos as u64;
    let mut buf = vec![0u8; 1 << 20];
    let mut left = size;
    while left > 0 {
        if cancel.load(Ordering::SeqCst) {
            break;
        }
        for chunk in buf.chunks_mut(8) {
            // xorshift64: incompressible filler.
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let b = state.to_le_bytes();
            chunk.copy_from_slice(&b[..chunk.len()]);
        }
        let n = left.min(buf.len() as u64) as usize;
        f.write_all(&buf[..n])?;
        left -= n as u64;
    }
    f.flush()?;
    Ok(guard)
}

// ---------------------------------------------------------------------------
// Latency prober
// ---------------------------------------------------------------------------

fn prober(sh: Arc<Shared>, dest: std::net::Ipv4Addr) {
    let mut icmp = match Icmp::open() {
        Ok(i) => i,
        Err(e) => {
            sh.note(format!("Latency probing unavailable: {e}"));
            return;
        }
    };
    while !sh.stop_prober.load(Ordering::SeqCst) {
        let t0 = Instant::now();
        if let Some(phase) = phase_from_code(sh.cur_phase.load(Ordering::SeqCst)) {
            sh.prober_busy.store(true, Ordering::SeqCst);
            let rtt = match icmp.echo(dest, None, PROBE_TIMEOUT_MS) {
                EchoOutcome::Reached { rtt_ms, .. } => Some(rtt_ms),
                _ => None,
            };
            lock(&sh.samples)[phase_index(phase)].push(rtt);
            sh.update(|p| {
                if p.live.len() >= LIVE_CAP {
                    let excess = p.live.len() + 1 - LIVE_CAP;
                    p.live.drain(..excess);
                }
                p.live.push((phase, rtt));
            });
            sh.prober_busy.store(false, Ordering::SeqCst);
        }
        let deadline = t0 + Duration::from_millis(PROBE_INTERVAL_MS);
        while !sh.stop_prober.load(Ordering::SeqCst) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(20)));
        }
    }
}

// ---------------------------------------------------------------------------
// Phases and load generation
// ---------------------------------------------------------------------------

enum LoadKind {
    Download {
        rate: Option<u64>,
    },
    /// `size` = payload file length (every run uploads at most this much).
    Upload {
        rate: Option<u64>,
        file: PathBuf,
        size: u64,
    },
}

struct LoadSpec {
    streams: usize,
    max_runs: u32,
    kind: LoadKind,
}

#[derive(Clone)]
struct PhaseOutcome {
    result: PhaseResult,
    /// Every load of the phase actually moved data (idle: always true).
    load_ok: bool,
    /// A data or request limit, or an error, stopped a load before the phase ended.
    limited: bool,
    /// The pings cover at least MIN_LOADED_MS.
    long_enough: bool,
    /// The replies' times, in order.
    replies: Vec<f64>,
}

#[derive(Default)]
struct Stream {
    child: Option<Child>,
    runs: u32,
    /// Bytes reserved from the phase budget for the running request.
    reserved: u64,
}

#[derive(Debug)]
struct RunResult {
    exit_code: Option<i32>,
    /// (speed bytes/s, size bytes) from `-w`.
    parsed: Option<(f64, f64)>,
}

impl LoadSpec {
    /// Bytes a new run would like to move with `remaining_secs` of the phase left.
    fn wanted_bytes(&self, remaining_secs: f64) -> u64 {
        match &self.kind {
            LoadKind::Download { rate } => download_request_bytes(rate.unwrap_or(DEFAULT_STREAM_RATE), remaining_secs),
            LoadKind::Upload { size, .. } => *size,
        }
    }

    /// Smallest run worth starting (an upload always sends the whole payload file).
    fn min_bytes(&self) -> u64 {
        match &self.kind {
            LoadKind::Download { .. } => MIN_DOWN_REQ,
            LoadKind::Upload { size, .. } => (*size).max(1),
        }
    }

    fn budget(&self) -> u64 {
        match self.kind {
            LoadKind::Download { .. } => MAX_DOWN_PHASE_BYTES,
            LoadKind::Upload { .. } => MAX_UP_PHASE_BYTES,
        }
    }

    /// curl arguments for one run; `bytes` = download request size (ignored for uploads,
    /// whose size is the payload file).
    fn args(&self, remaining_secs: f64, bytes: u64) -> Vec<String> {
        let max_time = format!("{:.1}", remaining_secs.max(1.0));
        // "-q" must come first: curl then reads no config file (.curlrc). Warden can run as
        // administrator, and a config in the user's folders could add URLs or output files.
        let mut a: Vec<String> = ["-q", "-s", "-f", "-o", "NUL", "--connect-timeout", "5", "--max-time"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        a.push(max_time);
        match &self.kind {
            LoadKind::Download { rate } => {
                if let Some(r) = rate {
                    a.push("--limit-rate".into());
                    a.push(r.to_string());
                }
                a.push("-w".into());
                a.push("%{speed_download} %{size_download}".into());
                a.push(format!("{DOWN_URL}{}", bytes.clamp(1, MAX_DOWN_BYTES_PER_REQ)));
            }
            LoadKind::Upload { rate, file, .. } => {
                if let Some(r) = rate {
                    a.push("--limit-rate".into());
                    a.push(r.to_string());
                }
                a.extend(
                    [
                        "-w",
                        "%{speed_upload} %{size_upload}",
                        "-X",
                        "POST",
                        "-H",
                        "Content-Type: application/octet-stream",
                        "--data-binary",
                    ]
                    .iter()
                    .map(|s| s.to_string()),
                );
                a.push(format!("@{}", file.display()));
                a.push(UP_URL.into());
            }
        }
        a
    }
}

/// Bytes for one download request: rate × remaining time, bounded by the endpoint limit.
fn download_request_bytes(per_stream_rate: u64, remaining_secs: f64) -> u64 {
    let secs = remaining_secs.ceil().max(1.0) as u64;
    per_stream_rate.saturating_mul(secs).clamp(MIN_DOWN_REQ, MAX_DOWN_BYTES_PER_REQ)
}

/// curl from System32 with Warden's clean tool environment (no user variables such
/// as CURL_HOME or proxies) and `-q` first in `args` (no config file).
fn spawn_curl(args: &[String]) -> std::io::Result<Child> {
    crate::util::tool_command("curl.exe")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
}

fn collect(mut child: Child) -> RunResult {
    let status = child.wait().ok();
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    RunResult { exit_code: status.and_then(|s| s.code()), parsed: parse_curl_output(&out) }
}

fn kill_all(streams: &mut [Stream], results: &mut Vec<RunResult>) {
    for s in streams.iter_mut() {
        if let Some(mut c) = s.child.take() {
            let _ = c.kill();
            results.push(collect(c));
        }
    }
}

/// Parse curl `-w "%{speed_x} %{size_x}"` output → (bytes/s, bytes).
fn parse_curl_output(s: &str) -> Option<(f64, f64)> {
    let mut it = s.split_whitespace();
    let speed: f64 = it.next()?.trim().replace(',', ".").parse().ok()?;
    let size: f64 = it.next()?.trim().replace(',', ".").parse().ok()?;
    if speed.is_finite() && size.is_finite() && speed >= 0.0 && size >= 0.0 {
        Some((speed, size))
    } else {
        None
    }
}

fn curl_error_text(code: i32) -> &'static str {
    match code {
        5 | 6 => "could not resolve host (offline or DNS blocked?)",
        7 => "could not connect (offline or blocked by a firewall?)",
        22 => "the test server refused the request",
        35 | 60 => "TLS/SSL error (proxy or interception?)",
        52 | 56 => "connection dropped",
        _ => "transfer failed",
    }
}

/// One load (download or upload) inside a phase: its curl streams, finished runs and
/// its own share of the per-phase data budget.
struct LoadRun<'a> {
    spec: &'a LoadSpec,
    streams: Vec<Stream>,
    results: Vec<RunResult>,
    spawn_err: Option<String>,
    runs_exhausted: bool,
    data_limit_hit: bool,
    /// A stream ended with an error (refused, dropped) well before the phase did.
    cut_short: bool,
    /// Bytes reserved / used against the phase budget (see `next_run_bytes`).
    committed: u64,
    last_end: Instant,
}

impl<'a> LoadRun<'a> {
    fn start(spec: &'a LoadSpec, phase_secs: u32, start: Instant) -> Self {
        let mut l = LoadRun {
            spec,
            streams: Vec::new(),
            results: Vec::new(),
            spawn_err: None,
            runs_exhausted: false,
            data_limit_hit: false,
            cut_short: false,
            committed: 0,
            last_end: start,
        };
        for _ in 0..spec.streams {
            let mut s = Stream::default();
            match next_run_bytes(spec.wanted_bytes(phase_secs as f64), l.committed, spec.budget(), spec.min_bytes()) {
                Some(n) => match spawn_curl(&spec.args(phase_secs as f64, n)) {
                    Ok(c) => {
                        s.child = Some(c);
                        s.runs = 1;
                        s.reserved = n;
                        l.committed += n;
                    }
                    Err(e) => l.spawn_err = Some(e.to_string()),
                },
                None => l.data_limit_hit = true,
            }
            l.streams.push(s);
        }
        l
    }

    /// Collects finished runs and restarts streams while enough of the phase remains.
    fn poll(&mut self, total: Duration, start: Instant) {
        let spec = self.spec;
        for s in self.streams.iter_mut() {
            let exited = match s.child.as_mut() {
                Some(c) => matches!(c.try_wait(), Ok(Some(_))),
                None => false,
            };
            if !exited {
                continue;
            }
            let Some(child) = s.child.take() else { continue };
            let r = collect(child);
            self.last_end = Instant::now();
            self.committed = settle_run(self.committed, s.reserved, r.parsed.map(|p| p.1));
            s.reserved = 0;
            let ok = r.exit_code == Some(0);
            self.results.push(r);
            let remaining = total.saturating_sub(start.elapsed()).as_secs_f64();
            if !ok && remaining >= MIN_RESTART_SECS {
                self.cut_short = true;
            }
            if ok && remaining >= MIN_RESTART_SECS {
                if s.runs >= spec.max_runs {
                    self.runs_exhausted = true;
                } else {
                    match next_run_bytes(spec.wanted_bytes(remaining), self.committed, spec.budget(), spec.min_bytes())
                    {
                        Some(n) => {
                            if let Ok(c) = spawn_curl(&spec.args(remaining, n)) {
                                s.child = Some(c);
                                s.runs += 1;
                                s.reserved = n;
                                self.committed += n;
                            }
                        }
                        None => self.data_limit_hit = true,
                    }
                }
            }
        }
    }

    /// Nothing is running and nothing was restarted: this load is over.
    fn ended(&self) -> bool {
        self.streams.iter().all(|s| s.child.is_none())
    }

    fn any_running(&mut self) -> bool {
        self.streams.iter_mut().any(|s| match s.child.as_mut() {
            Some(c) => !matches!(c.try_wait(), Ok(Some(_))),
            None => false,
        })
    }

    /// Kills what is still running; a stream still busy at the end counts as active
    /// until now for the throughput figure.
    fn stop(&mut self) {
        if self.streams.iter().any(|s| s.child.is_some()) {
            self.last_end = Instant::now();
        }
        kill_all(&mut self.streams, &mut self.results);
    }

    /// (load moved data, throughput in Mbps, stopped early by a limit); explains
    /// failures and limits in notes. `label` names the load ("Download load").
    fn finish(&self, sh: &Shared, start: Instant, label: &str) -> (bool, Option<f64>, bool) {
        let good: Vec<&RunResult> = self.results.iter().filter(|r| matches!(r.exit_code, Some(0) | Some(28))).collect();
        let bytes: f64 = good.iter().filter_map(|r| r.parsed.map(|p| p.1)).sum();
        if good.is_empty() || bytes <= 0.0 {
            let code = self.results.iter().find_map(|r| r.exit_code.filter(|&c| c != 0 && c != 28));
            let why = match (&self.spawn_err, code) {
                (Some(e), _) => format!("curl.exe could not be started: {e}"),
                (None, Some(c)) => format!("curl exit code {c}: {}", curl_error_text(c)),
                (None, None) => "no data was transferred".to_string(),
            };
            sh.note(format!(
                "{label} could not be generated ({why}). Check that you are online and that speed.cloudflare.com is reachable. Latency for this phase is shown but not graded."
            ));
            return (false, None, false);
        }
        let wall = self.last_end.duration_since(start).as_secs_f64().max(0.5);
        let throughput = if good.iter().any(|r| r.parsed.is_some()) {
            Some(bytes * 8.0 / 1e6 / wall)
        } else {
            sh.note(format!("{label}: throughput could not be read from curl's output."));
            None
        };
        if self.data_limit_hit {
            sh.note(format!(
                "Data limit reached: {label} stopped before the phase ended at the {} MB per-phase limit. Only pings sent until then count. On very fast links bufferbloat may be under-reported.",
                self.spec.budget() / 1_000_000
            ));
        } else if self.runs_exhausted {
            sh.note(format!(
                "{label} stopped before the phase ended because the per-phase request limit was reached. Only pings sent until then count. On very fast links bufferbloat may be under-reported."
            ));
        }
        if self.cut_short {
            sh.note(format!(
                "{label}: at least one transfer ended with an error before the phase did, so the line may not have \
                 been full for all of it. Bufferbloat may be under-reported."
            ));
        }
        (true, throughput, self.data_limit_hit || self.runs_exhausted || self.cut_short)
    }
}

/// Pure: with `ended` of a phase's `loads` over, (stop its pings, end it).
/// Pings sent after a load ended would dilute the ones under load. The other
/// load of the combined phase still runs to its end, for its speed.
fn after_loads_ended(ended: usize, loads: usize) -> (bool, bool) {
    (ended > 0, loads > 0 && ended == loads)
}

/// Runs one phase with zero (idle), one or two (combined) loads at once.
/// Returns None when cancelled.
fn run_phase(sh: &Arc<Shared>, phase: BloatPhase, phase_secs: u32, loads: &[&LoadSpec]) -> Option<PhaseOutcome> {
    if sh.cancelled() {
        return None;
    }
    let total = Duration::from_secs(phase_secs as u64);
    let start = Instant::now();
    sh.cur_phase.store(phase_code(Some(phase)), Ordering::SeqCst);
    sh.update(|p| {
        p.phase = Some(phase);
        p.phase_elapsed_secs = 0.0;
    });

    let mut runs: Vec<LoadRun<'_>> = loads.iter().map(|spec| LoadRun::start(spec, phase_secs, start)).collect();

    let mut last_ui = Instant::now();
    loop {
        if sh.cancelled() {
            for l in runs.iter_mut() {
                l.stop();
            }
            sh.cur_phase.store(0, Ordering::SeqCst);
            return None;
        }
        let elapsed = start.elapsed();
        if elapsed >= total {
            break;
        }
        for l in runs.iter_mut() {
            l.poll(total, start);
        }
        let ended = runs.iter().filter(|l| l.ended()).count();
        let (stop_pings, stop_phase) = after_loads_ended(ended, runs.len());
        if stop_pings {
            sh.cur_phase.store(0, Ordering::SeqCst);
        }
        if stop_phase {
            break;
        }
        if last_ui.elapsed() >= Duration::from_millis(200) {
            last_ui = Instant::now();
            let secs = elapsed.as_secs_f32();
            sh.update(|p| p.phase_elapsed_secs = secs);
        }
        std::thread::sleep(Duration::from_millis(50));
    }

    // Phase over: stop tagging samples, let an in-flight echo land.
    sh.cur_phase.store(0, Ordering::SeqCst);
    sh.update(|p| p.phase_elapsed_secs = phase_secs as f32);
    let grace_end = Instant::now() + END_GRACE;
    while Instant::now() < grace_end {
        let curls_running = runs.iter_mut().any(|l| l.any_running());
        if !curls_running && !sh.prober_busy.load(Ordering::SeqCst) {
            break;
        }
        if sh.cancelled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    for l in runs.iter_mut() {
        l.stop();
    }
    if sh.cancelled() {
        return None;
    }

    let samples = lock(&sh.samples)[phase_index(phase)].clone();
    let mut result = phase_stats(&samples);
    let mut load_ok = true;
    let mut limited = false;
    let mut throughputs: Vec<Option<f64>> = Vec::new();
    for l in &runs {
        let label = match (phase, &l.spec.kind) {
            (BloatPhase::Both, LoadKind::Download { .. }) => "Download load in the combined phase",
            (BloatPhase::Both, LoadKind::Upload { .. }) => "Upload load in the combined phase",
            (_, LoadKind::Download { .. }) => "Download load",
            (_, LoadKind::Upload { .. }) => "Upload load",
        };
        let (ok, mbps, lim) = l.finish(sh, start, label);
        load_ok &= ok;
        limited |= lim;
        throughputs.push(mbps);
    }
    result.throughput_mbps = throughputs.first().copied().flatten();
    if phase == BloatPhase::Both {
        result.upload_mbps = throughputs.get(1).copied().flatten();
    }
    Some(PhaseOutcome { result, ..phase_outcome(&samples, load_ok, limited) })
}

fn phase_outcome(samples: &[Option<f64>], load_ok: bool, limited: bool) -> PhaseOutcome {
    PhaseOutcome {
        result: phase_stats(samples),
        load_ok,
        limited,
        long_enough: covered_ms(samples) >= MIN_LOADED_MS,
        replies: samples.iter().flatten().copied().collect(),
    }
}

// ---------------------------------------------------------------------------
// Statistics and grading
// ---------------------------------------------------------------------------

/// A load that ended before its pings covered this long isn't graded.
const MIN_LOADED_MS: f64 = 2000.0;

/// Shown when the test was started while this PC was busy.
const BUSY_START_NOTE: &str = "This PC was downloading or uploading just before the test, so the idle ping may \
                               include that traffic. Bufferbloat may be understated.";

/// The time a phase's pings cover: the next one waits for the reply (or the
/// timeout), and at least PROBE_INTERVAL_MS.
fn covered_ms(samples: &[Option<f64>]) -> f64 {
    samples.iter().map(|s| s.unwrap_or(PROBE_TIMEOUT_MS as f64).max(PROBE_INTERVAL_MS as f64)).sum()
}

/// Nearest-rank 95th percentile.
fn p95(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    let rank = ((0.95 * n as f64).ceil() as usize).clamp(1, n);
    Some(sorted[rank - 1])
}

fn phase_stats(samples: &[Option<f64>]) -> PhaseResult {
    let ok: Vec<f64> = samples.iter().flatten().copied().collect();
    let mut sorted = ok.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let jitter_ms = if ok.len() >= 2 {
        ok.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (ok.len() - 1) as f64
    } else {
        0.0
    };
    let loss_pct =
        if samples.is_empty() { 0.0 } else { (samples.len() - ok.len()) as f64 * 100.0 / samples.len() as f64 };
    PhaseResult {
        median_ms: crate::util::median(&sorted),
        p95_ms: p95(&sorted),
        jitter_ms,
        loss_pct,
        samples: samples.len(),
        throughput_mbps: None,
        upload_mbps: None,
    }
}

// ---------------------------------------------------------------------------
// Was the line full?
// ---------------------------------------------------------------------------

/// A load counts as stopped by the speed cap when it reached this share of the cap.
const CAP_REACHED_SHARE: f64 = 0.85;
/// The combined phase counts as filling the line when one direction kept at least
/// this share of its own single-direction speed...
const COMBINED_ONE_SHARE: f64 = 0.7;
/// ...or both directions together reached this much (a half-duplex link such as
/// Wi-Fi splits its airtime, so about 50% + 50% means the air was full).
const COMBINED_SUM_SHARE: f64 = 1.0;

/// The load reached the user's speed cap, so the cap (not the line) was the limit and
/// the line itself may not have been full. False without a cap or a reading.
fn cap_limited(cap_mbps: Option<u32>, achieved_mbps: Option<f64>) -> bool {
    match (cap_mbps.filter(|&c| c > 0), achieved_mbps.filter(|v| v.is_finite())) {
        (Some(cap), Some(v)) => v >= cap as f64 * CAP_REACHED_SHARE,
        _ => false,
    }
}

/// Throughput reached in the combined phase as a share of the same direction's
/// single-direction phase (1.0 = the same speed). None without both readings.
fn load_share(alone_mbps: Option<f64>, combined_mbps: Option<f64>) -> Option<f64> {
    match (alone_mbps, combined_mbps) {
        (Some(a), Some(c)) if a.is_finite() && c.is_finite() && a > 0.0 => Some(c.max(0.0) / a),
        _ => None,
    }
}

/// Did the combined phase fill the line? Some(true) when one direction kept most of
/// its own speed or the two together add up to a full line; Some(false) when both
/// readings exist and fall short; None when it cannot be told.
fn combined_line_full(down_share: Option<f64>, up_share: Option<f64>) -> Option<bool> {
    match (down_share, up_share) {
        (Some(d), Some(u)) => Some(d.max(u) >= COMBINED_ONE_SHARE || d + u >= COMBINED_SUM_SHARE),
        (Some(x), None) | (None, Some(x)) if x >= COMBINED_ONE_SHARE => Some(true),
        _ => None,
    }
}

/// "73%" for a share; "an unknown share" without one.
fn fmt_share(share: Option<f64>) -> String {
    match share {
        Some(s) if s.is_finite() => format!("{:.0}%", s * 100.0),
        _ => "an unknown share".into(),
    }
}

/// How many of a loaded phase's pings were lost beyond the share lost at idle
/// (a server or line that drops pings anyway doesn't count as bufferbloat).
fn excess_lost(r: &PhaseResult, idle_loss_pct: f64) -> usize {
    (((r.loss_pct - idle_loss_pct) / 100.0 * r.samples as f64).round().max(0.0)) as usize
}

/// How many pings fit in the time one lost ping takes: the next one is only
/// sent after the full wait.
const LOST_PING_SLOTS: usize = (PROBE_TIMEOUT_MS as u64 / PROBE_INTERVAL_MS) as usize;

/// The loaded median the grade uses: replies, plus each ping lost beyond the
/// idle share as a full timeout for the time it took, so a line that is dead
/// for most of the phase can't be judged by the few replies in between.
fn graded_median(replies: &[f64], r: &PhaseResult, idle_loss_pct: f64) -> Option<f64> {
    let mut v = replies.to_vec();
    v.resize(v.len() + excess_lost(r, idle_loss_pct) * LOST_PING_SLOTS, PROBE_TIMEOUT_MS as f64);
    v.sort_by(f64::total_cmp);
    crate::util::median(&v)
}

fn grade_for(added_ms: f64) -> &'static str {
    if added_ms < 5.0 {
        "A+"
    } else if added_ms < 30.0 {
        "A"
    } else if added_ms < 60.0 {
        "B"
    } else if added_ms < 200.0 {
        "C"
    } else if added_ms < 400.0 {
        "D"
    } else {
        "F"
    }
}

/// Grade from the worse loaded median vs. idle median. `loaded` holds the medians of
/// phases whose load was actually generated.
fn compute_grade(idle_median: Option<f64>, loaded: &[Option<f64>]) -> Option<&'static str> {
    added_latency(idle_median, loaded).map(grade_for)
}

/// Worse loaded value minus the idle value (clamped at 0); None if not computable.
/// Used for medians (the grade) and for 95th percentiles (reported alongside).
fn added_latency(idle_median: Option<f64>, loaded: &[Option<f64>]) -> Option<f64> {
    let idle = idle_median?;
    let worst = loaded.iter().flatten().copied().fold(None, |acc: Option<f64>, v| Some(acc.map_or(v, |a| a.max(v))))?;
    Some((worst - idle).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_basic() {
        let s = phase_stats(&[Some(10.0), None, Some(20.0), Some(15.0)]);
        assert_eq!(s.samples, 4);
        assert_eq!(s.median_ms, Some(15.0));
        assert_eq!(s.p95_ms, Some(20.0));
        assert!((s.jitter_ms - 7.5).abs() < 1e-9);
        assert!((s.loss_pct - 25.0).abs() < 1e-9);
        assert!(s.throughput_mbps.is_none());
    }

    fn shared() -> Arc<Shared> {
        Arc::new(Shared {
            progress: Arc::default(),
            cancel: Arc::default(),
            on_update: Arc::new(|| {}),
            cur_phase: AtomicU8::new(0),
            prober_busy: AtomicBool::new(false),
            stop_prober: AtomicBool::new(false),
            samples: Mutex::default(),
        })
    }

    /// A fast line uses up the data limit early: the pings after that ran on a
    /// quiet line and must not count as under load. No curl, no pings here.
    #[test]
    fn a_phase_ends_when_its_load_does() {
        let over = LoadSpec { streams: 0, max_runs: 1, kind: LoadKind::Download { rate: None } };
        let sh = shared();
        let t0 = Instant::now();
        let out = run_phase(&sh, BloatPhase::Download, 4, &[&over]).unwrap();
        assert!(t0.elapsed() < Duration::from_secs(2), "{:?}", t0.elapsed());
        assert!(!out.long_enough);
        // The idle phase has no load to wait for and runs its full length.
        let t0 = Instant::now();
        run_phase(&sh, BloatPhase::Idle, 1, &[]).unwrap();
        assert!(t0.elapsed() >= Duration::from_secs(1));
        // (stop the pings, end the phase)
        assert_eq!(after_loads_ended(0, 1), (false, false));
        assert_eq!(after_loads_ended(1, 1), (true, true));
        assert_eq!(after_loads_ended(1, 2), (true, false));
        assert_eq!(after_loads_ended(2, 2), (true, true));
        assert_eq!(after_loads_ended(0, 0), (false, false));
    }

    fn outcome(samples: &[Option<f64>]) -> PhaseOutcome {
        phase_outcome(samples, true, false)
    }

    #[test]
    fn a_load_that_ended_too_soon_isnt_graded() {
        let idle = phase_stats(&[Some(12.0); 40]);
        let cfg = BloatConfig { combined: false, ..Default::default() };
        // Five pings (1 s): no grade from that phase, and it says so.
        let (sh, short, full) = (shared(), outcome(&[Some(250.0); 5]), outcome(&[Some(30.0); 40]));
        grade_run(&sh, &cfg, &idle, &full, &short, None);
        let p = lock(&sh.progress).clone();
        assert_eq!((p.grade.as_deref(), p.added_ms), (Some("A"), Some(18.0)));
        assert!(p.notes.iter().any(|n| n == "Upload phase: the load ended in under 2 s, too short to grade."));
        assert!(p.may_understate);
        let sh = shared();
        grade_run(&sh, &cfg, &idle, &short, &short, None);
        let p = lock(&sh.progress).clone();
        assert!(p.grade.is_none() && p.notes.iter().any(|n| n.contains("No load ran long enough")), "{:?}", p.notes);
        // Slow or lost pings take longer, so fewer of them cover the same time.
        assert!(outcome(&[Some(900.0); 3]).long_enough && outcome(&[None, None]).long_enough);
        assert!(outcome(&[Some(12.0); 10]).long_enough && !outcome(&[Some(12.0); 9]).long_enough);
    }

    /// Run anyway on a busy line: the idle ping may already be raised.
    #[test]
    fn a_busy_start_is_named_and_may_understate() {
        let (idle, load) = (phase_stats(&[Some(80.0); 40]), outcome(&[Some(90.0); 40]));
        for started_busy in [true, false] {
            let sh = shared();
            let cfg = BloatConfig { combined: false, started_busy, ..Default::default() };
            grade_run(&sh, &cfg, &idle, &load, &load, None);
            let p = lock(&sh.progress).clone();
            assert_eq!(p.grade.as_deref(), Some("A"));
            assert_eq!(p.may_understate, started_busy);
            assert_eq!(p.notes.iter().any(|n| n == BUSY_START_NOTE), started_busy, "{:?}", p.notes);
        }
        assert!(!BloatConfig::default().started_busy);
    }

    #[test]
    fn stats_even_and_empty() {
        let s = phase_stats(&[Some(1.0), Some(2.0), Some(3.0), Some(4.0)]);
        assert_eq!(s.median_ms, Some(2.5));
        let v: Vec<Option<f64>> = (1..=100).map(|i| Some(i as f64)).collect();
        assert_eq!(phase_stats(&v).p95_ms, Some(95.0));
        let e = phase_stats(&[None, None]);
        assert_eq!(e.median_ms, None);
        assert_eq!(e.p95_ms, None);
        assert_eq!(e.jitter_ms, 0.0);
        assert_eq!(e.loss_pct, 100.0);
        assert_eq!(phase_stats(&[]).loss_pct, 0.0);
    }

    #[test]
    fn grade_thresholds() {
        assert_eq!(grade_for(0.0), "A+");
        assert_eq!(grade_for(4.99), "A+");
        assert_eq!(grade_for(5.0), "A");
        assert_eq!(grade_for(29.9), "A");
        assert_eq!(grade_for(30.0), "B");
        assert_eq!(grade_for(60.0), "C");
        assert_eq!(grade_for(199.0), "C");
        assert_eq!(grade_for(200.0), "D");
        assert_eq!(grade_for(399.0), "D");
        assert_eq!(grade_for(400.0), "F");
    }

    #[test]
    fn pings_lost_only_under_load_count_in_the_grade() {
        let grade = |samples: &[Option<f64>], idle_loss: f64| {
            let r = phase_stats(samples);
            let replies: Vec<f64> = samples.iter().flatten().copied().collect();
            compute_grade(Some(10.0), &[graded_median(&replies, &r, idle_loss)])
        };
        assert_eq!(grade(&[None; 20], 0.0), Some("F"), "every ping lost under load");
        let mostly: Vec<Option<f64>> = (0..20).map(|i| (i < 8).then_some(12.0)).collect();
        assert_eq!(grade(&mostly, 0.0), Some("F"));
        assert_eq!(grade(&mostly, 60.0), Some("A+"), "the same loss at idle isn't bufferbloat");
        let few: Vec<Option<f64>> = (0..20).map(|i| (i > 0).then_some(12.0)).collect();
        assert_eq!(grade(&few, 0.0), Some("A+"), "a stray loss doesn't move the median");
        // 10 s with the line dead for 8: eight lost pings, ten replies.
        let dead: Vec<Option<f64>> = (0..18).map(|i| (i >= 8).then_some(12.0)).collect();
        assert_eq!(grade(&dead, 0.0), Some("F"), "judged by time, not by the number of pings");
        assert_eq!(graded_median(&[], &phase_stats(&[]), 0.0), None);
    }

    #[test]
    fn grade_compute() {
        assert_eq!(compute_grade(Some(10.0), &[Some(12.0), Some(50.0)]), Some("B"));
        assert_eq!(compute_grade(Some(10.0), &[Some(8.0)]), Some("A+"));
        assert_eq!(compute_grade(None, &[Some(50.0)]), None);
        assert_eq!(compute_grade(Some(10.0), &[]), None);
        assert_eq!(compute_grade(Some(10.0), &[None]), None);
        assert_eq!(compute_grade(Some(10.0), &[None, Some(300.0)]), Some("D"));
    }

    #[test]
    fn curl_output_parsing() {
        assert_eq!(parse_curl_output("1250000 10000000"), Some((1_250_000.0, 10_000_000.0)));
        assert_eq!(parse_curl_output("1250000.000 99.000\n"), Some((1_250_000.0, 99.0)));
        assert_eq!(parse_curl_output(""), None);
        assert_eq!(parse_curl_output("abc def"), None);
        assert_eq!(parse_curl_output("123"), None);
    }

    #[test]
    fn request_sizing_and_args() {
        assert_eq!(stream_rate(20, 4), 625_000);
        assert_eq!(download_request_bytes(625_000, 5.0), 3_125_000);
        assert_eq!(download_request_bytes(DEFAULT_STREAM_RATE, 15.0), MAX_DOWN_BYTES_PER_REQ);
        assert_eq!(download_request_bytes(1, 0.2), 100_000);
        let spec = LoadSpec { streams: 4, max_runs: 1, kind: LoadKind::Download { rate: Some(625_000) } };
        assert_eq!(spec.wanted_bytes(5.0), 3_125_000);
        assert_eq!(spec.budget(), MAX_DOWN_PHASE_BYTES);
        let a = spec.args(5.0, spec.wanted_bytes(5.0));
        assert!(a.contains(&"--limit-rate".to_string()) && a.contains(&"625000".to_string()));
        assert_eq!(a.last().unwrap(), "https://speed.cloudflare.com/__down?bytes=3125000");
        // A trimmed request size is used verbatim (never above the endpoint limit).
        assert_eq!(spec.args(5.0, 1_234_567).last().unwrap(), "https://speed.cloudflare.com/__down?bytes=1234567");
        assert!(spec.args(5.0, u64::MAX).last().unwrap().ends_with(&MAX_DOWN_BYTES_PER_REQ.to_string()));
        let up = LoadSpec {
            streams: 2,
            max_runs: 1,
            kind: LoadKind::Upload { rate: None, file: PathBuf::from(r"C:\t\x.bin"), size: 40_000_000 },
        };
        assert_eq!(up.wanted_bytes(3.0), 40_000_000);
        assert_eq!(up.min_bytes(), 40_000_000);
        assert_eq!(up.budget(), MAX_UP_PHASE_BYTES);
        let a = up.args(5.0, 0);
        assert_eq!(a[0], "-q", "curl must read no config file");
        assert_eq!(spec.args(5.0, 1)[0], "-q");
        assert!(!a.contains(&"--limit-rate".to_string()));
        assert!(a.contains(&r"@C:\t\x.bin".to_string()));
        assert_eq!(a.last().unwrap(), UP_URL);
    }

    #[test]
    fn budget_trims_and_stops() {
        // Plenty left: request as wanted.
        assert_eq!(next_run_bytes(99_000_000, 0, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ), Some(99_000_000));
        // Trimmed to what is left.
        assert_eq!(next_run_bytes(99_000_000, 450_000_000, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ), Some(50_000_000));
        // Less than the minimum left, or nothing left: stop.
        assert_eq!(next_run_bytes(99_000_000, 499_950_000, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ), None);
        assert_eq!(next_run_bytes(99_000_000, MAX_DOWN_PHASE_BYTES, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ), None);
        assert_eq!(next_run_bytes(99_000_000, u64::MAX, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ), None);
        // Uploads must fit whole: 2 × 50 MB + 1 more = 150 MB, then stop.
        assert_eq!(next_run_bytes(50_000_000, 100_000_000, MAX_UP_PHASE_BYTES, 50_000_000), Some(50_000_000));
        assert_eq!(next_run_bytes(50_000_000, 100_000_001, MAX_UP_PHASE_BYTES, 50_000_000), None);
        assert_eq!(next_run_bytes(0, 0, 10, 0), None);
    }

    #[test]
    fn budget_settles_to_reported_bytes() {
        // Finished early: only the reported bytes stay committed.
        assert_eq!(settle_run(300, 200, Some(50.0)), 150);
        assert_eq!(settle_run(300, 200, Some(49.2)), 150);
        // Never more than reserved, and unreadable output keeps the full reservation.
        assert_eq!(settle_run(300, 200, Some(1e12)), 300);
        assert_eq!(settle_run(300, 200, None), 300);
        assert_eq!(settle_run(300, 200, Some(f64::NAN)), 300);
        assert_eq!(settle_run(300, 200, Some(-1.0)), 300);
        assert_eq!(settle_run(0, 0, Some(10.0)), 0);
    }

    /// Simulates a phase where every run finishes instantly with its full size: the
    /// committed total can never exceed the budget.
    #[test]
    fn budget_never_exceeded_in_simulation() {
        for (wanted, budget, min) in [
            (99_000_000u64, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ),
            (37_000_000, MAX_DOWN_PHASE_BYTES, MIN_DOWN_REQ),
            (50_000_000, MAX_UP_PHASE_BYTES, 50_000_000),
            (7_000_000, MAX_UP_PHASE_BYTES, 7_000_000),
        ] {
            let mut committed = 0u64;
            let mut runs = 0;
            while let Some(n) = next_run_bytes(wanted, committed, budget, min) {
                committed += n;
                committed = settle_run(committed, n, Some(n as f64));
                runs += 1;
                assert!(runs < 1000);
            }
            assert!(committed <= budget, "{committed} > {budget}");
            assert!(budget - committed < min.max(1), "stopped too early: {committed}");
        }
    }

    #[test]
    fn data_estimates() {
        // 100 Mbps × (8 + 1) s = 112.5 MB; 20 Mbps × 9 s = 22.5 MB per phase.
        let mut cfg = BloatConfig {
            phase_secs: 8,
            down_limit_mbps: Some(100),
            up_limit_mbps: Some(20),
            combined: false,
            ..Default::default()
        };
        assert_eq!(max_data_bytes(&cfg), (112_500_000, 22_500_000));
        assert_eq!(phase_count(&cfg), 3);
        // The combined phase loads each direction a second time.
        cfg.combined = true;
        assert_eq!(max_data_bytes(&cfg), (225_000_000, 45_000_000));
        assert_eq!(phase_count(&cfg), 4);
        assert!(BloatConfig::default().combined);
        // Uncapped → the hard budgets, once per loaded phase.
        let mut cfg = BloatConfig { phase_secs: 15, down_limit_mbps: None, up_limit_mbps: None, ..Default::default() };
        assert_eq!(max_data_bytes(&cfg), (2 * MAX_DOWN_PHASE_BYTES, 2 * MAX_UP_PHASE_BYTES));
        cfg.combined = false;
        assert_eq!(max_data_bytes(&cfg), (MAX_DOWN_PHASE_BYTES, MAX_UP_PHASE_BYTES));
        // A cap above what the budget allows is still bounded by the budget.
        assert_eq!(phase_max_bytes(Some(10_000), 15, MAX_UP_PHASE_BYTES), MAX_UP_PHASE_BYTES);
        // Phase length is clamped like the test itself; 0 Mbps counts as no cap.
        assert_eq!(phase_max_bytes(Some(8), 100, u64::MAX), 16_000_000);
        assert_eq!(phase_max_bytes(Some(0), 8, 42), 42);
    }

    #[test]
    fn added_latency_values() {
        assert_eq!(added_latency(Some(10.0), &[Some(12.0), Some(50.0)]), Some(40.0));
        assert_eq!(added_latency(Some(10.0), &[Some(8.0)]), Some(0.0));
        assert_eq!(added_latency(None, &[Some(8.0)]), None);
        assert_eq!(added_latency(Some(10.0), &[None]), None);
    }

    /// The 95th percentile rise uses the same helper on p95 values: the tail of the
    /// worst loaded phase against the idle tail.
    #[test]
    fn p95_rise_from_phase_stats() {
        // Idle: steady 10 ms with one 30 ms spike in 40 samples (p95 = 10 ms).
        let mut idle: Vec<Option<f64>> = vec![Some(10.0); 39];
        idle.push(Some(30.0));
        // Loaded: median 20 ms, but the slowest 1 in 20 pings sit at 120 ms.
        let mut loaded: Vec<Option<f64>> = vec![Some(20.0); 36];
        loaded.extend([Some(120.0); 4]);
        let i = phase_stats(&idle);
        let l = phase_stats(&loaded);
        assert_eq!((i.median_ms, i.p95_ms), (Some(10.0), Some(10.0)));
        assert_eq!((l.median_ms, l.p95_ms), (Some(20.0), Some(120.0)));
        assert_eq!(added_latency(i.median_ms, &[l.median_ms]), Some(10.0));
        assert_eq!(added_latency(i.p95_ms, &[l.p95_ms]), Some(110.0));
        // Grade stays median-based: +10 ms is an A even with a spiky tail.
        assert_eq!(compute_grade(i.median_ms, &[l.median_ms]), Some("A"));
        // Lost pings don't count towards the percentile.
        let s = phase_stats(&[None, Some(5.0), None, Some(7.0)]);
        assert_eq!((s.median_ms, s.p95_ms, s.loss_pct), (Some(6.0), Some(7.0), 50.0));
        // Nearest rank: 20 samples → the 19th, 21 samples → the 20th.
        let v: Vec<Option<f64>> = (1..=20).map(|i| Some(i as f64)).collect();
        assert_eq!(phase_stats(&v).p95_ms, Some(19.0));
        let v: Vec<Option<f64>> = (1..=21).map(|i| Some(i as f64)).collect();
        assert_eq!(phase_stats(&v).p95_ms, Some(20.0));
        assert_eq!(phase_stats(&[Some(3.0)]).p95_ms, Some(3.0));
    }

    #[test]
    fn cap_reached_check() {
        // 100 Mbps cap: 90 Mbps reached the cap (the line may have had more), 60 did not.
        assert!(cap_limited(Some(100), Some(90.0)));
        assert!(cap_limited(Some(100), Some(85.0)));
        assert!(cap_limited(Some(100), Some(101.0)));
        assert!(!cap_limited(Some(100), Some(84.9)));
        assert!(!cap_limited(Some(100), Some(60.0)));
        // No cap, a 0 cap or no reading: nothing to say.
        assert!(!cap_limited(None, Some(900.0)));
        assert!(!cap_limited(Some(0), Some(900.0)));
        assert!(!cap_limited(Some(100), None));
        assert!(!cap_limited(Some(100), Some(f64::NAN)));
    }

    #[test]
    fn combined_share_values() {
        assert_eq!(load_share(Some(100.0), Some(80.0)), Some(0.8));
        assert_eq!(load_share(Some(100.0), Some(0.0)), Some(0.0));
        assert_eq!(load_share(Some(100.0), Some(-1.0)), Some(0.0));
        assert_eq!(load_share(Some(0.0), Some(80.0)), None);
        assert_eq!(load_share(None, Some(80.0)), None);
        assert_eq!(load_share(Some(100.0), None), None);
        assert_eq!(load_share(Some(f64::INFINITY), Some(1.0)), None);
        assert_eq!(fmt_share(Some(0.734)), "73%");
        assert_eq!(fmt_share(None), "an unknown share");
    }

    #[test]
    fn combined_line_full_logic() {
        // Full-duplex line kept both directions busy.
        assert_eq!(combined_line_full(Some(0.9), Some(0.95)), Some(true));
        // Upload full, download starved by it: still a full line (the upload queue).
        assert_eq!(combined_line_full(Some(0.2), Some(0.9)), Some(true));
        assert_eq!(combined_line_full(Some(0.7), Some(0.0)), Some(true));
        // Half-duplex Wi-Fi sharing airtime about evenly.
        assert_eq!(combined_line_full(Some(0.5), Some(0.5)), Some(true));
        assert_eq!(combined_line_full(Some(0.6), Some(0.45)), Some(true));
        // Both well short: the line may not have been full.
        assert_eq!(combined_line_full(Some(0.4), Some(0.4)), Some(false));
        assert_eq!(combined_line_full(Some(0.69), Some(0.3)), Some(false));
        assert_eq!(combined_line_full(Some(0.0), Some(0.0)), Some(false));
        // One reading only: enough if it is high, otherwise unknown.
        assert_eq!(combined_line_full(Some(0.8), None), Some(true));
        assert_eq!(combined_line_full(None, Some(0.75)), Some(true));
        assert_eq!(combined_line_full(Some(0.3), None), None);
        assert_eq!(combined_line_full(None, None), None);
    }

    #[test]
    fn phase_codes_round_trip() {
        for ph in [BloatPhase::Idle, BloatPhase::Download, BloatPhase::Upload, BloatPhase::Both] {
            assert_eq!(phase_from_code(phase_code(Some(ph))), Some(ph));
        }
        assert_eq!(phase_from_code(phase_code(None)), None);
        assert_eq!(phase_index(BloatPhase::Both), 3);
    }

    #[test]
    fn payload_file_bounded_and_deleted() {
        let never = AtomicBool::new(false);
        let f = create_payload(1_500_000, &never).unwrap();
        let p = f.0.clone();
        assert_eq!(std::fs::metadata(&p).unwrap().len(), 1_500_000);
        drop(f);
        assert!(!p.exists());
    }

    #[test]
    fn explanation_present() {
        assert!(EXPLANATION.contains("speed.cloudflare.com"));
        assert!(EXPLANATION.contains("DNS"));
        assert!(EXPLANATION.contains("500 MB") && EXPLANATION.contains("150 MB"));
        assert!(EXPLANATION.contains("1,000 MB down and 300 MB up"));
        assert!(EXPLANATION.contains("SQM") && EXPLANATION.contains("95th percentile"));
        assert_eq!(MAX_DOWN_PHASE_BYTES, 500_000_000);
        assert_eq!(MAX_UP_PHASE_BYTES, 150_000_000);
    }

    /// Bounded live run: 5 s phases, 20 Mbps down / 5 Mbps up caps, combined phase on
    /// (≈25 MB + 6 MB). Not run by default: it loads the line for about 20 s.
    /// `cargo test live_bloat -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bloat() {
        let p = Arc::new(Mutex::new(BloatProgress::default()));
        let cfg = BloatConfig {
            phase_secs: 5,
            down_limit_mbps: Some(20),
            up_limit_mbps: Some(5),
            ping_target: "1.1.1.1".into(),
            combined: true,
            started_busy: false,
        };
        let _h = start(cfg, Arc::clone(&p), || {});
        let t0 = Instant::now();
        while !lock(&p).finished && t0.elapsed().as_secs() < 60 {
            std::thread::sleep(Duration::from_millis(200));
        }
        let p = lock(&p);
        println!("error={:?} cancelled={} grade={:?}", p.error, p.cancelled, p.grade);
        println!("idle={:?}", p.idle);
        println!("download={:?}", p.download);
        println!("upload={:?}", p.upload);
        println!("both={:?}", p.both);
        println!("added_p95={:?} may_understate={}", p.added_p95_ms, p.may_understate);
        println!("live samples={}", p.live.len());
        for n in &p.notes {
            println!("note: {n}");
        }
        assert!(p.finished && !p.running);
    }

    /// Cancel shortly after start: must finish promptly, mark cancelled, leave no file.
    #[test]
    #[ignore]
    fn live_bloat_cancel() {
        let p = Arc::new(Mutex::new(BloatProgress::default()));
        let cfg = BloatConfig {
            phase_secs: 5,
            down_limit_mbps: Some(5),
            up_limit_mbps: Some(2),
            ping_target: "1.1.1.1".into(),
            combined: true,
            started_busy: false,
        };
        let h = start(cfg, Arc::clone(&p), || {});
        std::thread::sleep(Duration::from_millis(6500)); // into the download phase
        h.cancel();
        let t0 = Instant::now();
        while !lock(&p).finished && t0.elapsed().as_secs() < 10 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let p = lock(&p);
        println!("cancel took {:?}, cancelled={}", t0.elapsed(), p.cancelled);
        assert!(p.finished && p.cancelled && !p.running);
    }
}
