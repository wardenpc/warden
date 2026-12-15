//! User-initiated bufferbloat test: latency at idle vs. under download/upload load.
//!
//! Latency: ICMP echo (IcmpSendEcho, user mode) every 200 ms.
//! Load: Windows' built-in curl.exe against Cloudflare's public speed-test endpoint,
//! with strictly bounded request sizes, run counts and durations.

use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::net_trace::{resolve_v4, EchoOutcome, Icmp};

/// Shown to the user before the test runs.
pub const EXPLANATION: &str = "\
What is bufferbloat? When your connection is busy (a download, a cloud backup, someone \
streaming), routers and modems can queue up far more data than they need to. Every packet \
then waits in that queue, so your game's packets arrive late even though nothing is \"broken\". \
The result is lag spikes and rubber-banding whenever anything else uses the connection.

What this test does: it measures your ping to the latency target (1.1.1.1 by default) three \
times: first while the connection is idle, then while it saturates your download, then while \
it saturates your upload. The load is generated with Windows' built-in curl.exe against \
Cloudflare's public speed-test endpoint (speed.cloudflare.com). The grade is based on how \
much your ping rises under load compared to idle.

Data used: roughly your connection speed multiplied by the phase length (for example about \
100 MB down and 20 MB up on a 100/20 Mbps line with 8-second phases). Hard limits: the \
download phase never uses more than 500 MB and the upload phase never more than 150 MB, no \
matter how fast your connection is. Once a limit is reached the load stops early. Setting a \
speed cap lowers this further. You can cancel at any time, and all transfers stop immediately.

Limitations: other devices and apps on your network add noise, and Wi-Fi adds its own latency \
variation. Some ISPs shape speed-test traffic differently from other traffic. Results also \
depend on the test endpoint and the route to it. If you set a speed cap below your line \
speed, the link may not saturate and bufferbloat can be under-reported.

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
}

impl Default for BloatConfig {
    fn default() -> Self {
        BloatConfig { phase_secs: 8, down_limit_mbps: None, up_limit_mbps: None, ping_target: "1.1.1.1".into() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BloatPhase {
    Idle,
    Download,
    Upload,
}

#[derive(Clone, Debug, Default)]
pub struct PhaseResult {
    pub median_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub jitter_ms: f64,
    pub loss_pct: f64,
    pub samples: usize,
    /// Achieved throughput during the phase (None for idle or if unmeasurable).
    pub throughput_mbps: Option<f64>,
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
    /// "A+".."F" from added latency under load; None if not computable.
    pub grade: Option<String>,
    /// Worst loaded median minus idle median (ms, >= 0); set together with `grade`.
    pub added_ms: Option<f64>,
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
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

fn phase_index(p: BloatPhase) -> usize {
    match p {
        BloatPhase::Idle => 0,
        BloatPhase::Download => 1,
        BloatPhase::Upload => 2,
    }
}

fn phase_from_code(c: u8) -> Option<BloatPhase> {
    match c {
        1 => Some(BloatPhase::Idle),
        2 => Some(BloatPhase::Download),
        3 => Some(BloatPhase::Upload),
        _ => None,
    }
}

fn phase_code(p: Option<BloatPhase>) -> u8 {
    p.map(|p| phase_index(p) as u8 + 1).unwrap_or(0)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

struct Shared {
    progress: Arc<Mutex<BloatProgress>>,
    cancel: Arc<AtomicBool>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    /// Phase the prober tags samples with (0 = not sampling).
    cur_phase: AtomicU8,
    prober_busy: AtomicBool,
    stop_prober: AtomicBool,
    samples: Mutex<[Vec<Option<f64>>; 3]>,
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
        samples: Mutex::new([Vec::new(), Vec::new(), Vec::new()]),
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
    if let Some(m) = cfg.down_limit_mbps.filter(|&m| m > 0) {
        sh.note(format!(
            "Download load capped at {m} Mbps. If that is below your line speed, bufferbloat may be under-reported."
        ));
    }
    if let Some(m) = cfg.up_limit_mbps.filter(|&m| m > 0) {
        sh.note(format!(
            "Upload load capped at {m} Mbps. If that is below your line speed, bufferbloat may be under-reported."
        ));
    }

    // Latency prober.
    let psh = Arc::clone(sh);
    let thread = std::thread::Builder::new()
        .name("warden-bloat-ping".into())
        .spawn(move || prober(psh, dest))
        .map_err(|e| format!("Could not start latency prober: {e}"))?;
    let _prober = ProberGuard { shared: Arc::clone(sh), thread: Some(thread) };

    // Phase 1: idle.
    let Some(idle) = run_phase(sh, BloatPhase::Idle, phase_secs, None) else { return Ok(()) };
    let idle = idle.result;
    sh.update(|p| p.idle = Some(idle.clone()));

    // Phase 2: download.
    let dl_spec =
        LoadSpec { streams: DOWN_STREAMS, max_runs: MAX_RUNS_DOWN, kind: LoadKind::Download { rate: down_rate } };
    let Some(download) = run_phase(sh, BloatPhase::Download, phase_secs, Some(&dl_spec)) else { return Ok(()) };
    sh.update(|p| p.download = Some(download.result.clone()));

    // Phase 3: upload (bounded temp payload, deleted on every exit path).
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
    let upload = run_phase(sh, BloatPhase::Upload, phase_secs, Some(&ul_spec));
    drop(file);
    let Some(upload) = upload else { return Ok(()) };
    sh.update(|p| p.upload = Some(upload.result.clone()));

    // Grade.
    let loaded: Vec<Option<f64>> =
        [&download, &upload].iter().filter(|o| o.load_ok).map(|o| o.result.median_ms).collect();
    let grade = compute_grade(idle.median_ms, &loaded);
    let added = added_latency(idle.median_ms, &loaded);
    if grade.is_none() {
        if idle.median_ms.is_none() {
            sh.note("No ping replies at idle, so no grade could be computed (is ICMP to the target blocked?).");
        } else if loaded.is_empty() {
            sh.note("No load could be generated, so no grade was computed.");
        } else {
            sh.note("No ping replies under load, so no grade could be computed.");
        }
    }
    sh.update(|p| {
        p.grade = grade.map(str::to_string);
        p.added_ms = added;
    });
    Ok(())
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
pub fn max_data_bytes(cfg: &BloatConfig) -> (u64, u64) {
    (
        phase_max_bytes(cfg.down_limit_mbps, cfg.phase_secs, MAX_DOWN_PHASE_BYTES),
        phase_max_bytes(cfg.up_limit_mbps, cfg.phase_secs, MAX_UP_PHASE_BYTES),
    )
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
    let guard = TempFile(path);
    let mut f = std::io::BufWriter::new(std::fs::File::create(&guard.0)?);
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
    load_ok: bool,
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
        let mut a: Vec<String> =
            ["-s", "-f", "-o", "NUL", "--connect-timeout", "5", "--max-time"].iter().map(|s| s.to_string()).collect();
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

    fn label(&self) -> &'static str {
        match self.kind {
            LoadKind::Download { .. } => "Download",
            LoadKind::Upload { .. } => "Upload",
        }
    }
}

/// Bytes for one download request: rate × remaining time, bounded by the endpoint limit.
fn download_request_bytes(per_stream_rate: u64, remaining_secs: f64) -> u64 {
    let secs = remaining_secs.ceil().max(1.0) as u64;
    per_stream_rate.saturating_mul(secs).clamp(MIN_DOWN_REQ, MAX_DOWN_BYTES_PER_REQ)
}

fn spawn_curl(args: &[String]) -> std::io::Result<Child> {
    Command::new(curl_path())
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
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

/// Runs one phase. Returns None when cancelled.
fn run_phase(sh: &Arc<Shared>, phase: BloatPhase, phase_secs: u32, load: Option<&LoadSpec>) -> Option<PhaseOutcome> {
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

    let mut streams: Vec<Stream> = Vec::new();
    let mut results: Vec<RunResult> = Vec::new();
    let mut spawn_err: Option<String> = None;
    let mut runs_exhausted = false;
    let mut data_limit_hit = false;
    // Bytes reserved / used against the phase budget (see `next_run_bytes`).
    let mut committed: u64 = 0;
    let mut last_end = start;

    if let Some(spec) = load {
        for _ in 0..spec.streams {
            let mut s = Stream::default();
            match next_run_bytes(spec.wanted_bytes(phase_secs as f64), committed, spec.budget(), spec.min_bytes()) {
                Some(n) => match spawn_curl(&spec.args(phase_secs as f64, n)) {
                    Ok(c) => {
                        s.child = Some(c);
                        s.runs = 1;
                        s.reserved = n;
                        committed += n;
                    }
                    Err(e) => spawn_err = Some(e.to_string()),
                },
                None => data_limit_hit = true,
            }
            streams.push(s);
        }
    }

    let mut last_ui = Instant::now();
    loop {
        if sh.cancelled() {
            kill_all(&mut streams, &mut results);
            sh.cur_phase.store(0, Ordering::SeqCst);
            return None;
        }
        let elapsed = start.elapsed();
        if elapsed >= total {
            break;
        }
        if let Some(spec) = load {
            for s in streams.iter_mut() {
                let exited = match s.child.as_mut() {
                    Some(c) => matches!(c.try_wait(), Ok(Some(_))),
                    None => false,
                };
                if !exited {
                    continue;
                }
                let Some(child) = s.child.take() else { continue };
                let r = collect(child);
                last_end = Instant::now();
                committed = settle_run(committed, s.reserved, r.parsed.map(|p| p.1));
                s.reserved = 0;
                let ok = r.exit_code == Some(0);
                results.push(r);
                let remaining = total.saturating_sub(start.elapsed()).as_secs_f64();
                if ok && remaining >= MIN_RESTART_SECS {
                    if s.runs >= spec.max_runs {
                        runs_exhausted = true;
                    } else {
                        match next_run_bytes(spec.wanted_bytes(remaining), committed, spec.budget(), spec.min_bytes()) {
                            Some(n) => {
                                if let Ok(c) = spawn_curl(&spec.args(remaining, n)) {
                                    s.child = Some(c);
                                    s.runs += 1;
                                    s.reserved = n;
                                    committed += n;
                                }
                            }
                            None => data_limit_hit = true,
                        }
                    }
                }
            }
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
        let curls_running = streams.iter_mut().any(|s| match s.child.as_mut() {
            Some(c) => !matches!(c.try_wait(), Ok(Some(_))),
            None => false,
        });
        if !curls_running && !sh.prober_busy.load(Ordering::SeqCst) {
            break;
        }
        if sh.cancelled() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if streams.iter().any(|s| s.child.is_some()) {
        last_end = Instant::now();
    }
    kill_all(&mut streams, &mut results);
    if sh.cancelled() {
        return None;
    }

    let samples = lock(&sh.samples)[phase_index(phase)].clone();
    let mut result = phase_stats(&samples);
    let mut load_ok = true;

    if let Some(spec) = load {
        let label = spec.label();
        let good: Vec<&RunResult> = results.iter().filter(|r| matches!(r.exit_code, Some(0) | Some(28))).collect();
        let bytes: f64 = good.iter().filter_map(|r| r.parsed.map(|p| p.1)).sum();
        load_ok = !good.is_empty() && bytes > 0.0;
        if !load_ok {
            let code = results.iter().find_map(|r| r.exit_code.filter(|&c| c != 0 && c != 28));
            let why = match (&spawn_err, code) {
                (Some(e), _) => format!("curl.exe could not be started: {e}"),
                (None, Some(c)) => format!("curl exit code {c}: {}", curl_error_text(c)),
                (None, None) => "no data was transferred".to_string(),
            };
            sh.note(format!(
                "{label} load could not be generated ({why}). Check that you are online and that speed.cloudflare.com is reachable. Latency for this phase is shown but not graded."
            ));
            result.throughput_mbps = None;
        } else {
            let wall = last_end.duration_since(start).as_secs_f64().max(0.5);
            let parsed_any = good.iter().any(|r| r.parsed.is_some());
            if parsed_any {
                result.throughput_mbps = Some(bytes * 8.0 / 1e6 / wall);
            } else {
                result.throughput_mbps = None;
                sh.note(format!("{label} throughput could not be read from curl's output."));
            }
            if data_limit_hit {
                sh.note(format!(
                    "Data limit reached: {label} load stopped before the phase ended at the {} MB per-phase limit. On very fast links bufferbloat may be under-reported.",
                    spec.budget() / 1_000_000
                ));
            } else if runs_exhausted {
                sh.note(format!(
                    "{label} load stopped before the phase ended because the per-phase request limit was reached. On very fast links bufferbloat may be under-reported."
                ));
            }
        }
    }
    Some(PhaseOutcome { result, load_ok })
}

// ---------------------------------------------------------------------------
// Statistics and grading
// ---------------------------------------------------------------------------

fn median(sorted: &[f64]) -> Option<f64> {
    let n = sorted.len();
    if n == 0 {
        return None;
    }
    Some(if n % 2 == 1 { sorted[n / 2] } else { (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0 })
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
        median_ms: median(&sorted),
        p95_ms: p95(&sorted),
        jitter_ms,
        loss_pct,
        samples: samples.len(),
        throughput_mbps: None,
    }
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

/// Worse loaded median minus idle median (clamped at 0); None if not computable.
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
        // 100 Mbps × (8 + 1) s = 112.5 MB; 20 Mbps × 9 s = 22.5 MB.
        let cfg =
            BloatConfig { phase_secs: 8, down_limit_mbps: Some(100), up_limit_mbps: Some(20), ..Default::default() };
        assert_eq!(max_data_bytes(&cfg), (112_500_000, 22_500_000));
        // Uncapped → the hard budgets.
        let cfg = BloatConfig { phase_secs: 15, down_limit_mbps: None, up_limit_mbps: None, ..Default::default() };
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
        assert_eq!(MAX_DOWN_PHASE_BYTES, 500_000_000);
        assert_eq!(MAX_UP_PHASE_BYTES, 150_000_000);
    }

    /// Bounded live run: 5 s phases, 20 Mbps down / 5 Mbps up caps (≈12.5 MB + 3 MB).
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
