//! "Connection busy" pre-check (0.9): is this PC downloading or uploading
//! right now, and what is the likely source?
//!
//! Why: a ping test run while Windows Update or a game launcher downloads
//! measures the download, not the connection (the download fills the
//! router's queue, so every ping waits). Warden says so before a network
//! test starts, and the user can continue anyway.
//!
//! Method, all read-only and without administrator rights:
//! - Throughput: the byte counters of the physical adapters that are up
//!   (GetIfTable2, the same reading as the resource monitor), sampled over a
//!   few seconds. This is the whole PC, not one program: Windows only counts
//!   per program with administrator rights (TCP extended statistics or an
//!   event trace), which this check doesn't use.
//! - Likely sources: whether the Windows Update, Delivery Optimization, BITS
//!   and Microsoft Store install services are running (service status query
//!   only), and Steam's own "updating" flag in the user's registry. Running
//!   programs are not listed: Warden never enumerates or opens other
//!   processes (anti-cheat safety boundary), so other launchers are named as
//!   things to check, not as detected.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::monitor::{read_net_totals, NetTotals};
use crate::util::lock;

/// Length of the pre-check (s).
pub const PRECHECK_SECS: u64 = 3;
/// Download rate that counts as busy (Mb/s). A game uses well under 1 Mb/s;
/// a video stream or a launcher download several or many.
pub const BUSY_DOWN_MBPS: f64 = 2.0;
/// Upload rate that counts as busy (Mb/s). Uploads hurt latency more, because
/// upload links are usually much slower.
pub const BUSY_UP_MBPS: f64 = 1.0;
/// During a connection check: the share of seconds above the limits that
/// makes the whole check count as busy.
pub const BUSY_SHARE: f64 = 0.25;
/// Fewest one-second readings before a check's traffic is judged.
pub const MIN_TRAFFIC_SECS: usize = 10;

/// Things the pre-check can't see, always listed with a busy warning.
pub const ALSO_CHECK: &str = "Warden can't see which program is using the connection. Also check game launchers \
     (Steam, Epic Games, Battle.net, EA app, Ubisoft Connect), cloud sync (OneDrive, Google Drive, Dropbox), video \
     streams, and other devices on your network.";

// ---------------------------------------------------------------------------
// Rates (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rate {
    pub down_mbps: f64,
    pub up_mbps: f64,
}

impl Rate {
    pub fn busy(&self) -> bool {
        self.down_mbps >= BUSY_DOWN_MBPS || self.up_mbps >= BUSY_UP_MBPS
    }
}

/// Rate between two counter readings `secs` apart. None when the set of
/// adapters changed in between (the totals are not comparable) or no time passed.
pub fn rate(a: &NetTotals, b: &NetTotals, secs: f64) -> Option<Rate> {
    if a.count != b.count || a.sig != b.sig || secs <= 0.0 || a.count == 0 {
        return None;
    }
    let mbps = |bytes: u64| bytes as f64 * 8.0 / 1_000_000.0 / secs;
    Some(Rate { down_mbps: mbps(b.rx.wrapping_sub(a.rx)), up_mbps: mbps(b.tx.wrapping_sub(a.tx)) })
}

/// "3.2 Mb/s" / "0.4 Mb/s" / "120 Mb/s".
pub fn fmt_mbps(v: f64) -> String {
    if v < 10.0 {
        format!("{v:.1} Mb/s")
    } else {
        format!("{v:.0} Mb/s")
    }
}

/// Traffic during a connection check (one reading per second).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrafficSummary {
    pub secs: usize,
    pub busy_secs: usize,
    pub avg: Rate,
    pub peak_down_mbps: f64,
}

impl TrafficSummary {
    /// Busy for at least BUSY_SHARE of a long enough check.
    pub fn busy(&self) -> bool {
        self.secs >= MIN_TRAFFIC_SECS && self.busy_secs as f64 >= BUSY_SHARE * self.secs as f64
    }

    /// "busy during 40 of 60 s (average 12 Mb/s down, 0.3 Mb/s up)".
    pub fn text(&self) -> String {
        format!(
            "{} of {} s above {} down or {} up (average {} down, {} up; peak {} down)",
            self.busy_secs,
            self.secs,
            fmt_mbps(BUSY_DOWN_MBPS),
            fmt_mbps(BUSY_UP_MBPS),
            fmt_mbps(self.avg.down_mbps),
            fmt_mbps(self.avg.up_mbps),
            fmt_mbps(self.peak_down_mbps)
        )
    }
}

/// None with no readings.
pub fn summarize(samples: &[Rate]) -> Option<TrafficSummary> {
    if samples.is_empty() {
        return None;
    }
    let n = samples.len() as f64;
    Some(TrafficSummary {
        secs: samples.len(),
        busy_secs: samples.iter().filter(|r| r.busy()).count(),
        avg: Rate {
            down_mbps: samples.iter().map(|r| r.down_mbps).sum::<f64>() / n,
            up_mbps: samples.iter().map(|r| r.up_mbps).sum::<f64>() / n,
        },
        peak_down_mbps: samples.iter().map(|r| r.down_mbps).fold(0.0, f64::max),
    })
}

/// Reads the adapter counters and returns the rate since the previous call.
#[derive(Default)]
pub struct Sampler {
    last: Option<(NetTotals, Instant)>,
}

impl Sampler {
    /// Rate since the last call (None on the first call, or when the
    /// counters can't be read or aren't comparable).
    pub fn tick(&mut self) -> Option<Rate> {
        let now = read_net_totals().map(|t| (t, Instant::now()));
        let prev = std::mem::replace(&mut self.last, now);
        let ((a, ta), (b, tb)) = (prev?, now?);
        rate(&a, &b, tb.duration_since(ta).as_secs_f64())
    }
}

// ---------------------------------------------------------------------------
// Likely sources
// ---------------------------------------------------------------------------

/// A likely source of traffic, from what Windows and Steam report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Hint {
    WindowsUpdate,
    DeliveryOptimization,
    Bits,
    StoreInstall,
    /// Steam reports these games as updating (names from Steam).
    SteamUpdating(Vec<String>),
}

impl Hint {
    pub fn text(&self) -> String {
        match self {
            Hint::WindowsUpdate => "Windows Update is active and may be downloading updates.".into(),
            Hint::DeliveryOptimization => "Delivery Optimization is running: it downloads Windows and Microsoft \
                                           Store updates and can upload them to other PCs."
                .into(),
            Hint::Bits => "The Background Intelligent Transfer Service (BITS) is running: Windows and some apps can \
                           use it for background downloads."
                .into(),
            Hint::StoreInstall => "The Microsoft Store install service is running: the Store may be installing or \
                                   updating apps."
                .into(),
            Hint::SteamUpdating(names) => {
                if names.is_empty() {
                    "Steam reports a game update in progress.".into()
                } else {
                    format!("Steam reports an update in progress: {}.", names.join(", "))
                }
            }
        }
    }
}

/// Services whose running state is a hint, in the order they're reported.
pub const SERVICES: [(&str, Hint); 4] = [
    ("wuauserv", Hint::WindowsUpdate),
    ("DoSvc", Hint::DeliveryOptimization),
    ("BITS", Hint::Bits),
    ("InstallService", Hint::StoreInstall),
];

/// Pure: hints from the services found running and Steam's updating games.
pub fn hints_from(running: &[&str], steam_updating: &[String]) -> Vec<Hint> {
    let mut out: Vec<Hint> = SERVICES
        .iter()
        .filter(|(name, _)| running.iter().any(|r| r.eq_ignore_ascii_case(name)))
        .map(|(_, h)| h.clone())
        .collect();
    if !steam_updating.is_empty() {
        out.insert(0, Hint::SteamUpdating(steam_updating.to_vec()));
    }
    out
}

/// Is the service running? None when it can't be queried (missing, or no rights).
fn service_running(name: &str) -> Option<bool> {
    use windows_sys::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus, SC_MANAGER_CONNECT, SERVICE_QUERY_STATUS,
        SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS,
    };
    // SAFETY: handles are checked and closed; QueryServiceStatus writes only `st`.
    unsafe {
        let scm = OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT);
        if scm.is_null() {
            return None;
        }
        let w = crate::util::wide(name);
        let svc = OpenServiceW(scm, w.as_ptr(), SERVICE_QUERY_STATUS);
        let out = if svc.is_null() {
            None
        } else {
            let mut st: SERVICE_STATUS = std::mem::zeroed();
            let ok = QueryServiceStatus(svc, &mut st) != 0;
            CloseServiceHandle(svc);
            ok.then_some(st.dwCurrentState == SERVICE_RUNNING || st.dwCurrentState == SERVICE_START_PENDING)
        };
        CloseServiceHandle(scm);
        out
    }
}

/// Games Steam itself marks as updating (HKCU\Software\Valve\Steam\Apps\<id>\Updating = 1).
fn steam_updating() -> Vec<String> {
    use winreg::enums::HKEY_CURRENT_USER;
    let Ok(apps) = winreg::RegKey::predef(HKEY_CURRENT_USER).open_subkey("Software\\Valve\\Steam\\Apps") else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for id in apps.enum_keys().flatten().take(5000) {
        let Ok(k) = apps.open_subkey(&id) else { continue };
        if k.get_value::<u32, _>("Updating").unwrap_or(0) == 1 {
            let name: String = k.get_value("Name").unwrap_or_default();
            names.push(if name.trim().is_empty() { format!("app {id}") } else { name.trim().to_string() });
        }
    }
    names.truncate(5);
    names
}

/// Likely sources right now (about a few milliseconds).
pub fn hints() -> Vec<Hint> {
    let running: Vec<&str> = SERVICES.iter().map(|(n, _)| *n).filter(|n| service_running(n) == Some(true)).collect();
    hints_from(&running, &steam_updating())
}

// ---------------------------------------------------------------------------
// The pre-check
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct PreCheck {
    pub running: bool,
    pub finished: bool,
    pub cancelled: bool,
    /// Seconds sampled so far.
    pub elapsed_s: f64,
    /// Average over the pre-check; None when the counters couldn't be read.
    pub rate: Option<Rate>,
    pub hints: Vec<Hint>,
    pub finished_at: Option<Instant>,
}

/// A quiet result is acted on in the next frame; one older than this waited
/// while Warden's window was hidden.
const STALE_AFTER: Duration = Duration::from_secs(10);

impl PreCheck {
    /// Quiet, but too long ago to say anything about now.
    pub fn stale(&self) -> bool {
        !self.busy() && self.finished_at.is_some_and(|t| t.elapsed() > STALE_AFTER)
    }

    pub fn busy(&self) -> bool {
        self.rate.is_some_and(|r| r.busy())
    }
}

/// Sample the adapters for PRECHECK_SECS on a background thread; when busy,
/// also look for likely sources. Stops early when `cancel` is set.
pub fn start_precheck(slot: Arc<Mutex<PreCheck>>, cancel: Arc<AtomicBool>, repaint: impl Fn() + Send + 'static) {
    *lock(&slot) = PreCheck { running: true, ..Default::default() };
    let s = Arc::clone(&slot);
    let spawned = std::thread::Builder::new().name("warden-busycheck".into()).spawn(move || {
        let t0 = Instant::now();
        let first = read_net_totals();
        let mut last = first;
        while t0.elapsed() < Duration::from_secs(PRECHECK_SECS) && !cancel.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(100));
            lock(&s).elapsed_s = t0.elapsed().as_secs_f64().min(PRECHECK_SECS as f64);
            repaint();
        }
        if !cancel.load(Ordering::SeqCst) {
            last = read_net_totals();
        }
        let r = match (first, last) {
            (Some(a), Some(b)) if !cancel.load(Ordering::SeqCst) => rate(&a, &b, t0.elapsed().as_secs_f64()),
            _ => None,
        };
        let hints = if r.is_some_and(|r| r.busy()) { hints() } else { Vec::new() };
        let mut p = lock(&s);
        p.rate = r;
        p.hints = hints;
        p.running = false;
        p.finished = true;
        p.finished_at = Some(Instant::now());
        p.cancelled = cancel.load(Ordering::SeqCst);
        drop(p);
        repaint();
    });
    if spawned.is_err() {
        let mut p = lock(&slot);
        p.running = false;
        p.finished = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn totals(rx: u64, tx: u64) -> NetTotals {
        NetTotals { rx, tx, count: 1, sig: 7 }
    }

    #[test]
    fn rate_from_counters() {
        // 3 MB down and 0.25 MB up in 3 s: 8 Mb/s and 0.67 Mb/s.
        let r = rate(&totals(1_000, 500), &totals(3_001_000, 250_500), 3.0).unwrap();
        assert!((r.down_mbps - 8.0).abs() < 1e-9 && (r.up_mbps - 0.6667).abs() < 1e-3, "{r:?}");
        assert!(r.busy());
        // Adapter set changed, or no time: not comparable.
        assert_eq!(rate(&totals(0, 0), &NetTotals { count: 2, ..totals(10, 10) }, 3.0), None);
        assert_eq!(rate(&totals(0, 0), &NetTotals { sig: 9, ..totals(10, 10) }, 3.0), None);
        assert_eq!(rate(&totals(0, 0), &totals(10, 10), 0.0), None);
        // Counter wrap is a small delta, not a huge one.
        let w = rate(&totals(u64::MAX - 99, 0), &totals(900, 0), 1.0).unwrap();
        assert!((w.down_mbps - 0.008).abs() < 1e-9);
    }

    #[test]
    fn busy_limits() {
        assert!(!Rate { down_mbps: 1.9, up_mbps: 0.9 }.busy());
        assert!(Rate { down_mbps: 2.0, up_mbps: 0.0 }.busy());
        assert!(Rate { down_mbps: 0.0, up_mbps: 1.0 }.busy());
    }

    #[test]
    fn traffic_summary() {
        let quiet = Rate { down_mbps: 0.2, up_mbps: 0.05 };
        let dl = Rate { down_mbps: 40.0, up_mbps: 0.8 };
        let mut s: Vec<Rate> = vec![quiet; 45];
        s.extend(vec![dl; 15]);
        let t = summarize(&s).unwrap();
        assert_eq!((t.secs, t.busy_secs), (60, 15));
        assert!(t.busy(), "a quarter of the check is busy");
        assert!((t.peak_down_mbps - 40.0).abs() < 1e-9);
        assert!(t.text().contains("15 of 60 s"));
        let mut s2: Vec<Rate> = vec![quiet; 50];
        s2.extend(vec![dl; 10]);
        assert!(!summarize(&s2).unwrap().busy(), "a short burst isn't a busy check");
        assert!(!summarize(&[dl; 5]).unwrap().busy(), "too few readings");
        assert_eq!(summarize(&[]), None);
    }

    #[test]
    fn hints_in_order() {
        assert!(hints_from(&[], &[]).is_empty());
        let h = hints_from(&["BITS", "wuauserv", "unknown"], &["Destiny 2".into()]);
        assert_eq!(h, vec![Hint::SteamUpdating(vec!["Destiny 2".into()]), Hint::WindowsUpdate, Hint::Bits]);
        assert!(h[0].text().contains("Destiny 2"));
        assert_eq!(hints_from(&["dosvc", "installservice"], &[]), vec![Hint::DeliveryOptimization, Hint::StoreInstall]);
        // Calm wording: possibilities, never certainties.
        for h in [Hint::WindowsUpdate, Hint::DeliveryOptimization, Hint::Bits, Hint::StoreInstall] {
            assert!(h.text().contains("may") || h.text().contains("can"), "{}", h.text());
        }
    }

    #[test]
    fn mbps_format() {
        assert_eq!(fmt_mbps(0.44), "0.4 Mb/s");
        assert_eq!(fmt_mbps(123.4), "123 Mb/s");
    }

    /// Live: what this PC reports right now (read-only).
    #[test]
    #[ignore = "reads this PC: run with --ignored"]
    fn live_precheck() {
        let slot = Arc::new(Mutex::new(PreCheck::default()));
        start_precheck(Arc::clone(&slot), Arc::new(AtomicBool::new(false)), || {});
        while !lock(&slot).finished {
            std::thread::sleep(Duration::from_millis(100));
        }
        println!("{:?}", lock(&slot));
        println!("hints now: {:?}", hints());
    }
}
