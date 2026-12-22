//! System-wide resource monitor (no per-process inspection).
//!
//! Sources (all documented, read-only, system-wide): GetSystemTimes (CPU),
//! GlobalMemoryStatusEx (RAM), PDH PhysicalDisk counters (disk),
//! GetIfTable2 (network). One background thread, 1 sample per second.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::FILETIME;
use windows_sys::Win32::NetworkManagement::IpHelper::{
    FreeMibTable, GetIfTable2, IF_TYPE_SOFTWARE_LOOPBACK, IF_TYPE_TUNNEL, MIB_IF_ROW2, MIB_IF_TABLE2,
};
use windows_sys::Win32::System::Performance::{
    PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue, PdhOpenQueryW,
    PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE,
};
use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows_sys::Win32::System::Threading::GetSystemTimes;

const MAX_SAMPLES: usize = 120;
const INTERVAL_MS: u64 = 1000;
const SLEEP_STEP_MS: u64 = 25;

/// One sample. `None` = metric unavailable (distinct from 0%).
#[derive(Clone, Copy, Debug, Default)]
pub struct ResourceSample {
    pub cpu_pct: Option<f32>,
    pub ram_total_bytes: u64,
    pub ram_avail_bytes: u64,
    pub ram_pct: f32,
    /// Active time (0–100) of the busiest physical drive.
    pub disk_active_pct: Option<f32>,
    pub disk_read_bps: Option<f64>,
    pub disk_write_bps: Option<f64>,
    pub net_rx_bps: Option<f64>,
    pub net_tx_bps: Option<f64>,
}

struct State {
    samples: VecDeque<ResourceSample>,
}

struct Inner {
    state: Mutex<State>,
    running: AtomicBool,
    /// Bumped on every start/stop so a stale worker exits even after a quick restart.
    session: AtomicU64,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// Background sampler, 1 sample per second, keeps the last 120. Cheap to clone.
#[derive(Clone)]
pub struct ResourceMonitor {
    inner: Arc<Inner>,
}

impl Default for ResourceMonitor {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourceMonitor {
    pub fn new() -> Self {
        ResourceMonitor {
            inner: Arc::new(Inner {
                state: Mutex::new(State { samples: VecDeque::with_capacity(MAX_SAMPLES) }),
                running: AtomicBool::new(false),
                session: AtomicU64::new(0),
            }),
        }
    }

    /// Start (or resume) sampling. `on_sample` requests a UI repaint.
    pub fn start(&self, on_sample: impl Fn() + Send + Sync + 'static) {
        if self.inner.running.swap(true, Ordering::SeqCst) {
            return; // already running
        }
        let session = self.inner.session.fetch_add(1, Ordering::SeqCst) + 1;
        let inner = Arc::clone(&self.inner);
        let spawned = std::thread::Builder::new().name("warden-monitor".into()).spawn(move || {
            let flag = Arc::clone(&inner);
            let ok =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| worker(inner, session, on_sample))).is_ok();
            // A panic leaves the run stopped, so Start works again (audit I2).
            if !ok && flag.session.load(Ordering::SeqCst) == session {
                flag.running.store(false, Ordering::SeqCst);
            }
        });
        if spawned.is_err() {
            self.inner.running.store(false, Ordering::SeqCst);
        }
    }

    /// Pause sampling (thread exits; history kept).
    pub fn stop(&self) {
        self.inner.running.store(false, Ordering::SeqCst);
        self.inner.session.fetch_add(1, Ordering::SeqCst);
    }

    pub fn running(&self) -> bool {
        self.inner.running.load(Ordering::SeqCst)
    }

    /// Oldest first, up to 120.
    pub fn history(&self) -> Vec<ResourceSample> {
        self.inner.lock().samples.iter().copied().collect()
    }

    /// One-shot RAM reading without starting the sampler: (total, available) bytes.
    pub fn memory_now() -> Option<(u64, u64)> {
        let mut ms: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        ms.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if unsafe { GlobalMemoryStatusEx(&mut ms) } == 0 || ms.ullTotalPhys == 0 {
            return None;
        }
        Some((ms.ullTotalPhys, ms.ullAvailPhys))
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn ft_u64(ft: &FILETIME) -> u64 {
    (ft.dwHighDateTime as u64) << 32 | ft.dwLowDateTime as u64
}

/// CPU busy % from GetSystemTimes deltas. Kernel time includes idle time.
fn cpu_busy_pct(idle_delta: u64, kernel_delta: u64, user_delta: u64) -> Option<f32> {
    let total = kernel_delta.checked_add(user_delta)?;
    if total == 0 {
        return None;
    }
    let busy = total.saturating_sub(idle_delta);
    Some(((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32)
}

fn ram_pct(total: u64, avail: u64) -> f32 {
    if total == 0 {
        return 0.0;
    }
    ((total.saturating_sub(avail) as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Bytes/s from two cumulative counters; None if the counter went backwards
/// (interface reset / set changed) or no time elapsed.
fn rate(prev: u64, now: u64, secs: f64) -> Option<f64> {
    if now < prev || secs <= 0.0 {
        return None;
    }
    Some((now - prev) as f64 / secs)
}

/// Active time of the busiest drive from every drive's idle time. `_Total` is
/// the average over the drives: it hides one busy drive among idle ones.
fn busiest_drive(idle: &[(String, f32)]) -> Option<f32> {
    idle.iter().filter(|(name, _)| name != "_Total").map(|(_, idle)| (100.0 - idle).clamp(0.0, 100.0)).reduce(f32::max)
}

// ---------------------------------------------------------------------------
// System readers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct CpuTimes {
    idle: u64,
    kernel: u64,
    user: u64,
}

fn read_cpu_times() -> Option<CpuTimes> {
    let mut idle: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemTimes(&mut idle, &mut kernel, &mut user) } == 0 {
        return None;
    }
    Some(CpuTimes { idle: ft_u64(&idle), kernel: ft_u64(&kernel), user: ft_u64(&user) })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct NetTotals {
    pub(crate) rx: u64,
    pub(crate) tx: u64,
    /// Count + XOR of LUIDs of the interfaces summed; a change means the totals
    /// are not comparable with the previous tick.
    pub(crate) count: u32,
    pub(crate) sig: u64,
}

/// HardwareInterface is bit 0 and FilterInterface bit 1 of
/// `InterfaceAndOperStatusFlags` (exposed as a u8 `_bitfield` in windows-sys 0.59).
const FLAG_HARDWARE_INTERFACE: u8 = 0x01;
const FLAG_FILTER_INTERFACE: u8 = 0x02;
const IF_OPER_STATUS_UP: i32 = 1;

fn counts_for_net(row: &MIB_IF_ROW2) -> bool {
    let flags = row.InterfaceAndOperStatusFlags._bitfield;
    flags & FLAG_HARDWARE_INTERFACE != 0
        && flags & FLAG_FILTER_INTERFACE == 0
        && row.OperStatus == IF_OPER_STATUS_UP
        && row.Type != IF_TYPE_SOFTWARE_LOOPBACK
        && row.Type != IF_TYPE_TUNNEL
}

/// Bytes received and sent so far on the physical adapters that are up
/// (also read by the busy pre-check and the connection check, `net_busy`).
pub(crate) fn read_net_totals() -> Option<NetTotals> {
    let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
    if unsafe { GetIfTable2(&mut table) } != 0 || table.is_null() {
        return None;
    }
    let mut t = NetTotals { rx: 0, tx: 0, count: 0, sig: 0 };
    unsafe {
        let n = (*table).NumEntries as usize;
        let rows = std::ptr::addr_of!((*table).Table) as *const MIB_IF_ROW2;
        for i in 0..n {
            let row = &*rows.add(i);
            if counts_for_net(row) {
                t.rx = t.rx.wrapping_add(row.InOctets);
                t.tx = t.tx.wrapping_add(row.OutOctets);
                t.count += 1;
                t.sig ^= row.InterfaceLuid.Value;
            }
        }
        FreeMibTable(table as *const _);
    }
    Some(t)
}

/// PDH query over the physical drives. English counter names (locale-independent).
struct DiskQuery {
    query: isize,
    /// One value per drive; PDH lists the drives again at every collection.
    idle: isize,
    read: isize,
    write: isize,
}

impl DiskQuery {
    fn open() -> Option<Self> {
        let mut query: isize = 0;
        if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 {
            return None;
        }
        let add = |path: &str| -> isize {
            let w = crate::util::wide(path);
            let mut c: isize = 0;
            if unsafe { PdhAddEnglishCounterW(query, w.as_ptr(), 0, &mut c) } == 0 {
                c
            } else {
                0
            }
        };
        let q = DiskQuery {
            query,
            idle: add(r"\PhysicalDisk(*)\% Idle Time"),
            read: add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"),
            write: add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"),
        };
        if q.idle == 0 && q.read == 0 && q.write == 0 {
            return None; // Drop closes the query
        }
        unsafe { PdhCollectQueryData(q.query) }; // prime: rate counters need two collections
        Some(q)
    }

    fn value(counter: isize) -> Option<f64> {
        if counter == 0 {
            return None;
        }
        let mut v: PDH_FMT_COUNTERVALUE = unsafe { std::mem::zeroed() };
        let st = unsafe { PdhGetFormattedCounterValue(counter, PDH_FMT_DOUBLE, std::ptr::null_mut(), &mut v) };
        // CStatus: 0 = PDH_CSTATUS_VALID_DATA, 1 = PDH_CSTATUS_NEW_DATA
        if st != 0 || v.CStatus > 1 {
            return None;
        }
        let d = unsafe { v.Anonymous.doubleValue };
        d.is_finite().then_some(d)
    }

    /// (active %, read B/s, write B/s); each None when unavailable.
    fn sample(&self) -> (Option<f32>, Option<f64>, Option<f64>) {
        if unsafe { PdhCollectQueryData(self.query) } != 0 {
            return (None, None, None);
        }
        (
            (self.idle != 0).then(|| crate::investigate::pdh_array(self.idle)).and_then(|v| busiest_drive(&v)),
            Self::value(self.read).map(|v| v.max(0.0)),
            Self::value(self.write).map(|v| v.max(0.0)),
        )
    }
}

impl Drop for DiskQuery {
    fn drop(&mut self) {
        unsafe { PdhCloseQuery(self.query) };
    }
}

// ---------------------------------------------------------------------------
// Worker
// ---------------------------------------------------------------------------

fn worker(inner: Arc<Inner>, session: u64, on_sample: impl Fn()) {
    let alive = |inner: &Inner| inner.running.load(Ordering::SeqCst) && inner.session.load(Ordering::SeqCst) == session;

    let disk = DiskQuery::open();
    let mut prev_cpu = read_cpu_times();
    let mut prev_net = read_net_totals().map(|n| (n, Instant::now()));
    let mut first = true;

    while alive(&inner) {
        let cycle_start = Instant::now();
        let mut s = ResourceSample::default();

        // CPU (first sample of a session has no delta).
        let cpu = read_cpu_times();
        if !first {
            if let (Some(p), Some(c)) = (prev_cpu, cpu) {
                s.cpu_pct = cpu_busy_pct(
                    c.idle.wrapping_sub(p.idle),
                    c.kernel.wrapping_sub(p.kernel),
                    c.user.wrapping_sub(p.user),
                );
            }
        }
        prev_cpu = cpu;

        // RAM
        if let Some((total, avail)) = ResourceMonitor::memory_now() {
            s.ram_total_bytes = total;
            s.ram_avail_bytes = avail;
            s.ram_pct = ram_pct(total, avail);
        }

        // Disk
        if let Some(d) = &disk {
            let (a, r, w) = d.sample();
            if !first {
                s.disk_active_pct = a;
                s.disk_read_bps = r;
                s.disk_write_bps = w;
            }
        }

        // Network
        let now = Instant::now();
        let net = read_net_totals();
        if !first {
            if let (Some((p, pt)), Some(n)) = (prev_net, net) {
                if p.count == n.count && p.sig == n.sig {
                    let secs = now.duration_since(pt).as_secs_f64();
                    s.net_rx_bps = rate(p.rx, n.rx, secs);
                    s.net_tx_bps = rate(p.tx, n.tx, secs);
                }
            }
        }
        prev_net = net.map(|n| (n, now));
        first = false;

        if !alive(&inner) {
            break;
        }
        {
            let mut st = inner.lock();
            if st.samples.len() >= MAX_SAMPLES {
                st.samples.pop_front();
            }
            st.samples.push_back(s);
        }
        on_sample();

        // Sleep out the rest of the interval in small steps so stop() reacts fast.
        let deadline = cycle_start + Duration::from_millis(INTERVAL_MS);
        while alive(&inner) {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            std::thread::sleep((deadline - now).min(Duration::from_millis(SLEEP_STEP_MS)));
        }
    }
    drop(disk); // PdhCloseQuery
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_busy_from_filetime_deltas() {
        // kernel includes idle: kernel 600 (of which idle 500), user 400 -> busy 500/1000
        assert_eq!(cpu_busy_pct(500, 600, 400), Some(50.0));
        assert_eq!(cpu_busy_pct(1000, 1000, 0), Some(0.0));
        assert_eq!(cpu_busy_pct(0, 300, 700), Some(100.0));
        assert_eq!(cpu_busy_pct(0, 0, 0), None);
        // idle > total (counter skew) clamps to 0 instead of underflowing
        assert_eq!(cpu_busy_pct(2000, 1000, 0), Some(0.0));
    }

    #[test]
    fn filetime_combines_halves() {
        let ft = FILETIME { dwLowDateTime: 0x8000_0000, dwHighDateTime: 2 };
        assert_eq!(ft_u64(&ft), 0x2_8000_0000);
    }

    #[test]
    fn ram_and_rates() {
        assert!((ram_pct(1000, 250) - 75.0).abs() < 1e-4);
        assert_eq!(ram_pct(0, 0), 0.0);
        assert_eq!(rate(100, 1100, 2.0), Some(500.0));
        assert_eq!(rate(1100, 100, 1.0), None);
        assert_eq!(rate(0, 10, 0.0), None);
        let drives = |v: &[(&str, f32)]| busiest_drive(&v.iter().map(|(n, i)| (n.to_string(), *i)).collect::<Vec<_>>());
        // Measured with load on C: only. The average would read 35%.
        assert_eq!(drives(&[("0 C:", 30.0), ("1 D:", 100.0), ("_Total", 65.0)]), Some(70.0));
        assert_eq!(drives(&[("0 C:", 104.0)]), Some(0.0));
        assert_eq!(drives(&[("0 C:", -3.0)]), Some(100.0));
        assert_eq!(drives(&[("_Total", 65.0)]), None, "no drive listed: no reading");
    }

    #[test]
    fn history_is_capped_and_stop_is_prompt() {
        let m = ResourceMonitor::new();
        {
            let mut st = m.inner.lock();
            for _ in 0..(MAX_SAMPLES + 5) {
                if st.samples.len() >= MAX_SAMPLES {
                    st.samples.pop_front();
                }
                st.samples.push_back(ResourceSample::default());
            }
        }
        assert_eq!(m.history().len(), MAX_SAMPLES);
        assert!(!m.running());
        m.start(|| {});
        assert!(m.running());
        m.stop();
        assert!(!m.running());
    }

    #[test]
    fn memory_now_reads() {
        let (total, avail) = ResourceMonitor::memory_now().expect("GlobalMemoryStatusEx");
        assert!(total > 0 && avail <= total);
    }

    /// `cargo test -- --ignored --nocapture live_monitor`
    #[test]
    #[ignore]
    fn live_monitor() {
        let m = ResourceMonitor::new();
        m.start(|| {});
        while m.history().len() < 3 {
            std::thread::sleep(Duration::from_millis(50));
        }
        let t = Instant::now();
        m.stop();
        std::thread::sleep(Duration::from_millis(60));
        for (i, s) in m.history().iter().enumerate() {
            println!("sample {i}: {s:?}");
        }
        println!("net interfaces counted: {:?}", read_net_totals().map(|n| n.count));
        println!("stop() -> running={} after {} ms", m.running(), t.elapsed().as_millis());
        let last = *m.history().last().unwrap();
        assert!(last.cpu_pct.is_some());
    }
}
