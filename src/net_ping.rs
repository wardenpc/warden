//! Background ICMP latency monitor (user-mode IcmpSendEcho only, no interaction with games).
//!
//! Lifecycle (docs/design/v0.4-features.md section 3). The monitor only runs while
//! `should_run` says so:
//! - the current page shows latency (Overview or DNS and latency), AND
//! - the window is visible (not minimised, not hidden to the tray), AND
//! - the user has not pressed Stop.
//!
//! "User stopped" is set only by the Stop button (`stop`) and cleared only by
//! an explicit user start (`start`: the Start button). Choosing a target
//! never starts the ping. An
//! automatic resume (`sync_lifecycle`) never clears it, so a user Stop holds
//! for the rest of the session, across page changes and minimise/restore.
//! Automatic pauses (`sync_lifecycle`) never set it.
//!
//! The UI-facing state needed for this (window visibility, user stop) lives
//! here rather than on `WardenApp`, so the decision has one owner.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY};

use crate::net_scanspike::{SpikeTracker, Summary as ScanSpikeSummary};
use crate::net_scanwatch::{ScanWatch, WatchStart};

const MAX_SAMPLES: usize = 120;
/// One echo every this many milliseconds.
pub const INTERVAL_MS: u64 = 500;
pub(crate) const TIMEOUT_MS: u32 = 1000;
pub(crate) const PAYLOAD_LEN: usize = 32;
const SLEEP_STEP_MS: u64 = 25;
/// Retry name resolution this often while the target cannot be resolved.
const RESOLVE_RETRY: Duration = Duration::from_secs(5);
const DEFAULT_TARGET: &str = "1.1.1.1";

#[derive(Clone, Copy, Debug, Default)]
pub struct PingStats {
    pub last: Option<f64>,
    pub avg: f64,
    pub min: f64,
    pub max: f64,
    /// Mean absolute difference between consecutive successful samples.
    pub jitter: f64,
    pub loss_pct: f64,
    pub count: usize,
}

/// What the lifecycle wants the monitor to do right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PingAction {
    Start,
    Stop,
    Nothing,
}

/// Pure lifecycle decision (unit-tested). `on_ping_page` = Overview or DNS and latency
/// is the current page; `visible` = not minimised and not hidden to the tray.
pub fn should_run(on_ping_page: bool, visible: bool, user_stopped: bool) -> bool {
    on_ping_page && visible && !user_stopped
}

/// `should_run` compared with the current state.
pub fn decide(on_ping_page: bool, visible: bool, user_stopped: bool, running: bool) -> PingAction {
    match (should_run(on_ping_page, visible, user_stopped), running) {
        (true, false) => PingAction::Start,
        (false, true) => PingAction::Stop,
        _ => PingAction::Nothing,
    }
}

struct State {
    target: String,
    samples: VecDeque<Option<f64>>,
    error: Option<String>,
    /// Window visible (lifecycle input; true until told otherwise).
    window_visible: bool,
    /// The user pressed Stop; only an explicit user start clears it.
    user_stopped: bool,
    /// Lag spikes and Wi-Fi scans of the whole run (not just the last 120
    /// samples), for the scan-spike detector.
    spikes: SpikeTracker,
    /// Windows' scan reports are heard for this run (the primary link is
    /// Wi-Fi and Windows accepted the registration).
    scan_watching: bool,
}

struct Inner {
    state: Mutex<State>,
    running: AtomicBool,
    /// Bumped on every target change; the worker re-resolves when it differs.
    generation: AtomicU64,
    /// Bumped (under the state lock) on every start/stop so a stale worker exits
    /// even after a quick restart and never records into the new run.
    session: AtomicU64,
    /// Worker threads that have not exited yet (leak check).
    workers: AtomicUsize,
}

/// Decrements the live-worker count when a worker thread ends (even on panic).
struct WorkerGuard(Arc<Inner>);

impl Drop for WorkerGuard {
    fn drop(&mut self) {
        self.0.workers.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Background ICMP latency monitor (one echo every `interval_ms`, default 500).
/// Cheap to clone/share: internally Arc-based.
#[derive(Clone)]
pub struct PingMonitor {
    inner: Arc<Inner>,
}

impl Default for PingMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl PingMonitor {
    pub fn new() -> Self {
        PingMonitor {
            inner: Arc::new(Inner {
                state: Mutex::new(State {
                    target: DEFAULT_TARGET.to_string(),
                    samples: VecDeque::with_capacity(MAX_SAMPLES),
                    error: None,
                    window_visible: true,
                    user_stopped: false,
                    spikes: SpikeTracker::new(),
                    scan_watching: false,
                }),
                running: AtomicBool::new(false),
                generation: AtomicU64::new(0),
                session: AtomicU64::new(0),
                workers: AtomicUsize::new(0),
            }),
        }
    }

    /// Hostname or IP. Changing target clears history.
    pub fn set_target(&self, host: &str) {
        let host = host.trim().to_string();
        let mut st = self.inner.lock();
        st.target = host;
        st.samples.clear();
        st.spikes = SpikeTracker::new();
        st.error = None;
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
    }

    pub fn target(&self) -> String {
        self.inner.lock().target.clone()
    }

    /// Explicit user start (the Start button; choosing a target doesn't start
    /// it): clears "user
    /// stopped" and starts the worker. `on_sample` is called after each sample
    /// (UI repaint). The UI only offers this while Network is shown, i.e. while
    /// the lifecycle allows running.
    pub fn start(&self, on_sample: impl Fn() + Send + Sync + 'static) {
        self.inner.lock().user_stopped = false;
        self.spawn_worker(on_sample);
    }

    /// Explicit user stop (Stop button, app exit): stays stopped until the user
    /// starts it again; automatic resumes do not override it.
    pub fn stop(&self) {
        self.inner.lock().user_stopped = true;
        self.halt();
    }

    /// Set "user stopped" without starting or stopping anything: at app start,
    /// from the saved choice. The lifecycle decides afterwards.
    pub fn set_user_stopped(&self, stopped: bool) {
        self.inner.lock().user_stopped = stopped;
    }

    /// Record whether the window is visible (lifecycle input).
    pub fn set_window_visible(&self, visible: bool) {
        self.inner.lock().window_visible = visible;
    }

    /// Apply the lifecycle decision: start or pause automatically. Never changes
    /// "user stopped". Returns what was done.
    pub fn sync_lifecycle(&self, on_ping_page: bool, on_sample: impl Fn() + Send + Sync + 'static) -> PingAction {
        let (visible, user_stopped) = {
            let st = self.inner.lock();
            (st.window_visible, st.user_stopped)
        };
        let action = decide(on_ping_page, visible, user_stopped, self.running());
        match action {
            PingAction::Start => self.spawn_worker(on_sample),
            PingAction::Stop => self.halt(),
            PingAction::Nothing => {}
        }
        action
    }

    /// Starts a new run (fresh samples) unless one is running.
    fn spawn_worker(&self, on_sample: impl Fn() + Send + Sync + 'static) {
        let session = {
            let mut st = self.inner.lock();
            if self.inner.running.swap(true, Ordering::SeqCst) {
                return; // already running
            }
            // Statistics always describe one continuous run, never a run with a
            // pause in the middle.
            st.samples.clear();
            st.spikes = SpikeTracker::new();
            st.scan_watching = false;
            self.inner.session.fetch_add(1, Ordering::SeqCst) + 1
        };
        let inner = Arc::clone(&self.inner);
        self.inner.workers.fetch_add(1, Ordering::SeqCst);
        let spawned = std::thread::Builder::new().name("warden-ping".into()).spawn(move || {
            let guard = WorkerGuard(inner);
            let ok =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(&guard.0, session, on_sample))).is_ok();
            // A panic leaves the run stopped, so Start works again (audit I2).
            if !ok && guard.0.session.load(Ordering::SeqCst) == session {
                guard.0.running.store(false, Ordering::SeqCst);
            }
        });
        if let Err(e) = spawned {
            self.inner.workers.fetch_sub(1, Ordering::SeqCst);
            self.inner.running.store(false, Ordering::SeqCst);
            self.inner.lock().error = Some(format!("Could not start ping thread: {e}"));
        }
    }

    /// Stops the current run (the worker exits within one sleep step, or after
    /// the echo in flight returns). Samples are kept for display and the report.
    fn halt(&self) {
        let _st = self.inner.lock();
        self.inner.running.store(false, Ordering::SeqCst);
        self.inner.session.fetch_add(1, Ordering::SeqCst);
    }

    pub fn running(&self) -> bool {
        self.inner.running.load(Ordering::SeqCst)
    }

    /// The user pressed Stop (and has not started it again).
    pub fn user_stopped(&self) -> bool {
        self.inner.lock().user_stopped
    }

    /// Worker threads still alive (normally 0 or 1; briefly 2 right after a
    /// quick stop/start while the old one finishes its last echo).
    #[cfg(test)]
    pub fn live_workers(&self) -> usize {
        self.inner.workers.load(Ordering::SeqCst)
    }

    /// Stats of the current run, or None when the monitor is not running (so
    /// nothing shows stale samples as live).
    pub fn live_stats(&self) -> Option<PingStats> {
        if self.running() {
            Some(self.stats())
        } else {
            None
        }
    }

    /// Last up to 120 samples, oldest first. None = timeout/loss.
    pub fn samples(&self) -> Vec<Option<f64>> {
        self.inner.lock().samples.iter().copied().collect()
    }

    pub fn stats(&self) -> PingStats {
        let st = self.inner.lock();
        compute_stats(st.samples.iter().copied())
    }

    /// Wi-Fi scan-spike counts of the current or last run, or None when the
    /// run isn't on a Wi-Fi link (or Windows didn't let Warden listen).
    pub fn scan_spikes(&self) -> Option<ScanSpikeSummary> {
        let st = self.inner.lock();
        st.scan_watching.then(|| st.spikes.summary())
    }

    /// Human-readable error (e.g. host could not be resolved), if any.
    pub fn error(&self) -> Option<String> {
        self.inner.lock().error.clone()
    }
}

fn compute_stats(samples: impl Iterator<Item = Option<f64>>) -> PingStats {
    let mut s = PingStats::default();
    let mut ok = 0usize;
    let mut sum = 0.0;
    let mut min = f64::INFINITY;
    let mut max = 0.0f64;
    let mut prev: Option<f64> = None;
    let mut jit_sum = 0.0;
    let mut jit_n = 0usize;
    for sample in samples {
        s.count += 1;
        s.last = sample;
        if let Some(v) = sample {
            ok += 1;
            sum += v;
            min = min.min(v);
            max = max.max(v);
            if let Some(p) = prev {
                jit_sum += (v - p).abs();
                jit_n += 1;
            }
            prev = Some(v);
        }
    }
    if ok > 0 {
        s.avg = sum / ok as f64;
        s.min = min;
        s.max = max;
    }
    if jit_n > 0 {
        s.jitter = jit_sum / jit_n as f64;
    }
    if s.count > 0 {
        s.loss_pct = (s.count - ok) as f64 * 100.0 / s.count as f64;
    }
    s
}

/// Resolve a host to its first IPv4 address.
pub(crate) fn resolve_v4(host: &str) -> Result<Ipv4Addr, String> {
    if host.is_empty() {
        return Err("No target set".into());
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => Ok(v4),
            IpAddr::V6(_) => Err("IPv6 targets are not supported; use an IPv4 address or hostname".into()),
        };
    }
    let addrs = (host, 0u16).to_socket_addrs().map_err(|e| format!("Could not resolve \"{host}\": {e}"))?;
    for a in addrs {
        if let IpAddr::V4(v4) = a.ip() {
            return Ok(v4);
        }
    }
    Err(format!("\"{host}\" has no IPv4 address"))
}

pub(crate) struct IcmpHandle(HANDLE);

impl IcmpHandle {
    /// A new ICMP handle (IcmpCreateFile), shared by the latency monitor and
    /// the connection check.
    pub(crate) fn open() -> Result<IcmpHandle, String> {
        let raw = unsafe { IcmpCreateFile() };
        if raw == INVALID_HANDLE_VALUE || raw.is_null() {
            Err("Could not open ICMP handle (IcmpCreateFile failed)".into())
        } else {
            Ok(IcmpHandle(raw))
        }
    }

    /// A reply buffer big enough for one echo reply.
    pub(crate) fn reply_buffer() -> Vec<u8> {
        // 8 extra bytes for an ICMP error header, plus slack.
        vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + PAYLOAD_LEN + 8 + 16]
    }
}

impl Drop for IcmpHandle {
    fn drop(&mut self) {
        unsafe {
            IcmpCloseHandle(self.0);
        }
    }
}

/// One echo request. Returns RTT in ms on success.
pub(crate) fn send_echo(handle: &IcmpHandle, dest: Ipv4Addr, reply: &mut [u8]) -> Option<f64> {
    let payload = [0x61u8; PAYLOAD_LEN]; // 'a' * 32, like Windows ping
                                         // IPAddr is in network byte order: the octets as laid out in memory.
    let addr = u32::from_ne_bytes(dest.octets());
    let t0 = Instant::now();
    let n = unsafe {
        IcmpSendEcho(
            handle.0,
            addr,
            payload.as_ptr() as *const _,
            PAYLOAD_LEN as u16,
            std::ptr::null(),
            reply.as_mut_ptr() as *mut _,
            reply.len() as u32,
            TIMEOUT_MS,
        )
    };
    let elapsed = t0.elapsed().as_secs_f64() * 1000.0;
    if n == 0 || reply.len() < std::mem::size_of::<ICMP_ECHO_REPLY>() {
        return None;
    }
    // The buffer is a byte array; read the header unaligned.
    let hdr: ICMP_ECHO_REPLY = unsafe { std::ptr::read_unaligned(reply.as_ptr() as *const ICMP_ECHO_REPLY) };
    if hdr.Status == 0 {
        Some(elapsed)
    } else {
        None
    }
}

fn worker(inner: &Inner, session: u64, on_sample: impl Fn()) {
    let alive = |inner: &Inner| inner.running.load(Ordering::SeqCst) && inner.session.load(Ordering::SeqCst) == session;

    let raw = unsafe { IcmpCreateFile() };
    if raw == INVALID_HANDLE_VALUE || raw.is_null() {
        inner.lock().error = Some("Could not open ICMP handle (IcmpCreateFile failed)".into());
        if inner.session.load(Ordering::SeqCst) == session {
            inner.running.store(false, Ordering::SeqCst);
        }
        on_sample();
        return;
    }
    let handle = IcmpHandle(raw);

    // 8 extra bytes for an ICMP error header, plus slack.
    let mut reply = vec![0u8; std::mem::size_of::<ICMP_ECHO_REPLY>() + PAYLOAD_LEN + 8 + 16];
    let mut gen = u64::MAX;
    let mut dest: Option<Ipv4Addr> = None;
    let mut last_resolve = Instant::now();

    // Hear Windows' own Wi-Fi scans while the run lasts (read-only; Warden
    // never asks for a scan). Dropped, and so unregistered, when the worker ends.
    let run_start = Instant::now();
    let watch = match ScanWatch::start() {
        WatchStart::Watching(w) => Some(w),
        WatchStart::NotWifi | WatchStart::Unavailable => None,
    };
    {
        let mut st = inner.lock();
        if alive(inner) {
            st.scan_watching = watch.is_some();
        }
    }

    while alive(inner) {
        let cycle_start = Instant::now();
        let g = inner.generation.load(Ordering::SeqCst);
        let need_resolve = g != gen || (dest.is_none() && last_resolve.elapsed() >= RESOLVE_RETRY);
        if need_resolve {
            gen = g;
            last_resolve = Instant::now();
            let target = inner.lock().target.clone();
            let res = resolve_v4(&target);
            if inner.generation.load(Ordering::SeqCst) != gen {
                continue; // target changed while resolving
            }
            match res {
                Ok(ip) => {
                    dest = Some(ip);
                    inner.lock().error = None;
                }
                Err(e) => {
                    dest = None;
                    inner.lock().error = Some(e);
                }
            }
            on_sample();
        }

        if let Some(ip) = dest {
            let rtt = send_echo(&handle, ip, &mut reply);
            {
                // Checked under the lock that start/stop bump the session under,
                // so a stopped (or restarted) run never receives this sample.
                let mut st = inner.lock();
                if !alive(inner) {
                    break;
                }
                if inner.generation.load(Ordering::SeqCst) == gen {
                    if st.samples.len() >= MAX_SAMPLES {
                        st.samples.pop_front();
                    }
                    st.samples.push_back(rtt);
                    if let Some(w) = &watch {
                        for t in w.drain() {
                            st.spikes.add_scan(t.saturating_duration_since(run_start));
                        }
                        st.spikes.add_sample(cycle_start.saturating_duration_since(run_start), rtt);
                    }
                }
            }
            on_sample();
        }

        // Sleep out the rest of the interval in small steps so stop()/set_target() react fast.
        let deadline = cycle_start + Duration::from_millis(INTERVAL_MS);
        while alive(inner) && inner.generation.load(Ordering::SeqCst) == gen {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(SLEEP_STEP_MS)));
        }
    }
    drop(watch); // unregister the scan reports
    drop(handle); // IcmpCloseHandle
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_math() {
        let s = compute_stats([Some(10.0), None, Some(20.0), Some(15.0)].into_iter());
        assert_eq!(s.count, 4);
        assert_eq!(s.last, Some(15.0));
        assert!((s.avg - 15.0).abs() < 1e-9);
        assert_eq!(s.min, 10.0);
        assert_eq!(s.max, 20.0);
        assert!((s.jitter - 7.5).abs() < 1e-9);
        assert!((s.loss_pct - 25.0).abs() < 1e-9);
    }

    /// Polls `cond` every 5 ms until it holds or `timeout` passes.
    fn wait_until(timeout: Duration, cond: impl Fn() -> bool) -> bool {
        let end = Instant::now() + timeout;
        while Instant::now() < end {
            if cond() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        cond()
    }

    /// A monitor that never sends traffic: an empty target fails to resolve
    /// locally ("No target set"), so the worker only sleeps in its stepped loop.
    fn offline_monitor() -> PingMonitor {
        let m = PingMonitor::new();
        m.set_target("");
        m
    }

    #[test]
    fn lifecycle_decision_table() {
        use PingAction::*;
        // Runs only on a ping page, visible, not stopped by the user.
        assert!(should_run(true, true, false));
        for (page, vis, stopped) in [
            (false, true, false),
            (true, false, false),
            (true, true, true),
            (false, false, false),
            (false, false, true),
            (false, true, true),
            (true, false, true),
        ] {
            assert!(!should_run(page, vis, stopped), "{page} {vis} {stopped}");
        }
        assert_eq!(decide(true, true, false, false), Start);
        assert_eq!(decide(true, true, false, true), Nothing);
        // Leaving the pages, minimising or hiding stops a running monitor.
        assert_eq!(decide(false, true, false, true), Stop);
        assert_eq!(decide(true, false, false, true), Stop);
        // A user Stop is never overridden by an automatic resume.
        assert_eq!(decide(true, true, true, false), Nothing);
        assert_eq!(decide(false, false, false, false), Nothing);
    }

    #[test]
    fn start_stop_start_does_not_leak_workers() {
        let m = offline_monitor();
        assert_eq!(m.live_workers(), 0);
        for _ in 0..5 {
            m.start(|| {});
            m.stop();
        }
        m.start(|| {});
        assert!(m.running());
        // Stale workers from the quick restarts exit; exactly the current one remains.
        assert!(wait_until(Duration::from_secs(2), || m.live_workers() == 1), "workers: {}", m.live_workers());
        // On a busy PC the worker may not have got this far yet.
        assert!(wait_until(Duration::from_secs(2), || m.error().is_some()));
        m.stop();
        assert!(!m.running(), "stop must take effect immediately for the UI");
        // The worker exits within a sleep step or two (25 ms each), not after a full interval.
        let t0 = Instant::now();
        assert!(wait_until(Duration::from_secs(2), || m.live_workers() == 0), "workers: {}", m.live_workers());
        assert!(t0.elapsed() < Duration::from_millis(400), "stop took {:?}", t0.elapsed());
        assert_eq!(m.error().as_deref(), Some("No target set"));
    }

    #[test]
    fn lifecycle_pauses_resumes_and_respects_user_stop() {
        let m = offline_monitor();
        // Not on a ping page: nothing starts.
        assert_eq!(m.sync_lifecycle(false, || {}), PingAction::Nothing);
        assert!(!m.running());
        // Entering Overview/Network starts it.
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Start);
        assert!(m.running());
        // Minimised / hidden to tray: paused, not a user stop.
        m.set_window_visible(false);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Stop);
        assert!(!m.running() && !m.user_stopped());
        assert!(wait_until(Duration::from_secs(2), || m.live_workers() == 0));
        // Visible again on a ping page: resumed.
        m.set_window_visible(true);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Start);
        assert!(m.running());
        // Leaving the pages: stopped.
        assert_eq!(m.sync_lifecycle(false, || {}), PingAction::Stop);
        assert!(!m.running());
        // User Stop holds across navigation and minimise/restore.
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Start);
        m.stop();
        assert!(m.user_stopped());
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Nothing);
        m.set_window_visible(false);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Nothing);
        m.set_window_visible(true);
        assert_eq!(m.sync_lifecycle(false, || {}), PingAction::Nothing);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Nothing);
        assert!(!m.running());
        assert!(m.live_stats().is_none());
        // Only an explicit user start clears it.
        m.start(|| {});
        assert!(m.running() && !m.user_stopped());
        assert!(m.live_stats().is_some());
        m.stop();
        assert!(wait_until(Duration::from_secs(2), || m.live_workers() == 0), "workers: {}", m.live_workers());
    }

    #[test]
    fn opt_in_ping_never_starts_on_its_own() {
        let m = offline_monitor();
        // App start with the saved choice "off": Overview opens, nothing is sent.
        m.set_user_stopped(true);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Nothing);
        m.set_window_visible(false);
        m.set_window_visible(true);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Nothing);
        assert!(!m.running() && m.live_workers() == 0);
        // Saved choice "on": the lifecycle starts it on a ping page as before.
        m.set_user_stopped(false);
        assert_eq!(m.sync_lifecycle(true, || {}), PingAction::Start);
        m.stop();
        assert!(wait_until(Duration::from_secs(2), || m.live_workers() == 0));
    }

    /// Harmless live test: a few ICMP echoes to a public resolver. Run with
    /// `cargo test live_ping -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_ping() {
        let m = PingMonitor::new();
        m.set_target("1.1.1.1");
        m.start(|| {});
        std::thread::sleep(Duration::from_millis(2600));
        m.stop();
        println!("samples={:?} stats={:?} err={:?}", m.samples(), m.stats(), m.error());
        assert!(m.error().is_none());
        assert!(!m.samples().is_empty());
    }
}
