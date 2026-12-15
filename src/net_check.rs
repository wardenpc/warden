//! Connection check (0.8): the router (default gateway) and a public endpoint
//! pinged together for a fixed time, and what the two tell apart.
//!
//! Why two targets: a ping to a public endpoint covers the whole path, from
//! Wi-Fi or the cable to the far end. The router is the first hop, so its
//! replies cover only the home network. Trouble at the router points to the
//! home network (Wi-Fi, cable, adapter); trouble only beyond it points to the
//! ISP, its routing or congestion. Neither says anything about a game server
//! (not measured, by design), about bufferbloat (only visible while the line
//! is busy: the bufferbloat test), or about the PC itself (microseconds,
//! invisible to ping).
//!
//! Method: user-started ICMP echo only (IcmpSendEcho, 32-byte payload, 1 s
//! timeout, one echo per target every 500 ms, both on the same schedule), the
//! same as the latency monitor. Nothing is changed and no game is touched.
//! The judgement is pure and tested; its thresholds are Warden's heuristics
//! and the wording says so.
//!
//! Research: Warden 0.8 network research, section 4 (explanatory model) and
//! section 5 (before/after procedure). Summary: docs/design/v0.8-diagnostics.md.

use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::net_ping::{resolve_v4, send_echo, IcmpHandle};

/// One echo per target every this many milliseconds (as the latency monitor).
pub const INTERVAL_MS: u64 = 500;
/// Lengths offered (s). Five minutes is the research procedure's idle run.
pub const DURATIONS: [u32; 3] = [30, 60, 300];
pub const DEFAULT_SECS: u32 = 60;
pub const DEFAULT_PUBLIC: &str = "1.1.1.1";

/// Fewest echoes per target before anything is judged (30 s).
pub const MIN_JUDGE: usize = 60;
/// A reply counts as a spike above 2 x the median plus this (ms).
pub const SPIKE_ADD_MS: f64 = 20.0;
/// Spikes per target that make it unsteady.
pub const UNSTEADY_SPIKES: usize = 2;
/// Jitter (mean change between consecutive replies) that makes a target
/// unsteady: tighter for the router, which should answer in a few ms.
pub const ROUTER_JITTER_MS: f64 = 3.0;
pub const PUBLIC_JITTER_MS: f64 = 5.0;
/// Loss counts when even the low end of its 95% interval is above this (%).
pub const LOSS_FLOOR_PCT: f64 = 1.0;

// ---------------------------------------------------------------------------
// Statistics (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TargetStats {
    pub sent: usize,
    pub replies: usize,
    pub loss_pct: f64,
    /// 95% interval of the loss rate (%): rule of three with no loss, Wilson otherwise.
    pub loss_ci: (f64, f64),
    pub median_ms: Option<f64>,
    pub p95_ms: Option<f64>,
    pub min_ms: Option<f64>,
    /// Mean absolute change between consecutive replies.
    pub jitter_ms: Option<f64>,
    /// Replies above 2 x median + SPIKE_ADD_MS.
    pub spikes: usize,
}

/// Nearest-rank percentile of ascending values.
fn pct(sorted: &[f64], p: f64) -> f64 {
    let r = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[r.clamp(1, sorted.len()) - 1]
}

/// 95% interval of a loss rate in percent: "under 3/n" with no loss (rule of
/// three), the Wilson score interval otherwise.
pub fn loss_interval(lost: usize, sent: usize) -> (f64, f64) {
    if sent == 0 {
        return (0.0, 100.0);
    }
    let n = sent as f64;
    if lost == 0 {
        return (0.0, (300.0 / n).min(100.0));
    }
    let z = 1.96f64;
    let p = lost as f64 / n;
    let den = 1.0 + z * z / n;
    let centre = (p + z * z / (2.0 * n)) / den;
    let half = z * ((p * (1.0 - p) / n) + z * z / (4.0 * n * n)).sqrt() / den;
    (((centre - half) * 100.0).max(0.0), ((centre + half) * 100.0).min(100.0))
}

pub fn stats(samples: &[Option<f64>]) -> TargetStats {
    let sent = samples.len();
    let ok: Vec<f64> = samples.iter().flatten().copied().collect();
    let replies = ok.len();
    let lost = sent - replies;
    let mut s = TargetStats {
        sent,
        replies,
        loss_pct: if sent > 0 { lost as f64 * 100.0 / sent as f64 } else { 0.0 },
        loss_ci: loss_interval(lost, sent),
        ..Default::default()
    };
    if ok.is_empty() {
        return s;
    }
    let mut sorted = ok.clone();
    sorted.sort_by(f64::total_cmp);
    let median = pct(&sorted, 50.0);
    s.median_ms = Some(median);
    s.p95_ms = Some(pct(&sorted, 95.0));
    s.min_ms = sorted.first().copied();
    if ok.len() >= 2 {
        s.jitter_ms = Some(ok.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (ok.len() - 1) as f64);
    }
    s.spikes = ok.iter().filter(|v| **v > 2.0 * median + SPIKE_ADD_MS).count();
    s
}

// ---------------------------------------------------------------------------
// Interpretation (pure)
// ---------------------------------------------------------------------------

/// Where the check points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pointer {
    /// Too few echoes to judge.
    TooShort,
    /// No public replies and no router replies: offline, or ICMP blocked.
    NoReplies,
    /// The router didn't answer (some don't), so the home network can't be separated.
    RouterSilent,
    /// Unsteady at the router: the home network (Wi-Fi, cable, adapter).
    HomeNetwork,
    /// Steady at the router, unsteady beyond it: ISP, routing or congestion.
    BeyondRouter,
    /// Unsteady, but the first hop isn't confirmed as the home router (VPN, unknown adapter).
    Unclassified,
    /// Nothing unsteady during the check.
    Steady,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub pointer: Pointer,
    pub headline: String,
    /// Supporting observations, in order.
    pub points: Vec<String>,
    /// What to try next.
    pub next: Vec<String>,
}

/// Why a target is unsteady (empty: steady). None of these is judged with
/// fewer than MIN_JUDGE echoes.
pub fn unsteady(s: &TargetStats, jitter_limit: f64) -> Vec<String> {
    let mut why = Vec::new();
    if s.jitter_ms.is_some_and(|j| j > jitter_limit) {
        why.push(format!("jitter {:.1} ms (above {jitter_limit:.0} ms)", s.jitter_ms.unwrap_or(0.0)));
    }
    if s.spikes >= UNSTEADY_SPIKES {
        why.push(format!("{} spikes (replies above twice the median plus {SPIKE_ADD_MS:.0} ms)", s.spikes));
    }
    if s.loss_ci.0 > LOSS_FLOOR_PCT {
        why.push(format!(
            "{:.1}% without a reply (95% interval {:.1} to {:.1}%)",
            s.loss_pct, s.loss_ci.0, s.loss_ci.1
        ));
    }
    why
}

fn fmt_ms(v: f64) -> String {
    if v < 10.0 {
        format!("{v:.1} ms")
    } else {
        format!("{v:.0} ms")
    }
}

/// Loss in words, with its interval ("none (under 0.5%)", "2.0% (0.9 to 4.3%)").
pub fn loss_text(s: &TargetStats) -> String {
    if s.replies == s.sent {
        format!("none of {} (95% interval: under {:.1}%)", s.sent, s.loss_ci.1)
    } else {
        format!("{:.1}% of {} (95% interval {:.1} to {:.1}%)", s.loss_pct, s.sent, s.loss_ci.0, s.loss_ci.1)
    }
}

/// Pure: what the two targets together point to. `wifi`: the connection
/// to the router is Wi-Fi (None: unknown). `home`: the first hop is
/// confirmed as the home router (a private address on a physical Ethernet
/// or Wi-Fi adapter); with a VPN or an unknown adapter it is not, and
/// nothing is put down to the home network.
pub fn interpret(router: Option<&TargetStats>, public: &TargetStats, wifi: Option<bool>, home: bool) -> Reading {
    let hop = if home { "your router" } else { "the first hop" };
    let mut r = Reading { pointer: Pointer::Steady, headline: String::new(), points: Vec::new(), next: Vec::new() };
    let short = public.sent < MIN_JUDGE || router.is_some_and(|g| g.sent < MIN_JUDGE);
    if short {
        r.pointer = Pointer::TooShort;
        r.headline = format!(
            "Too short to judge: at least {MIN_JUDGE} echoes per target ({} s) are needed.",
            MIN_JUDGE as u64 * INTERVAL_MS / 1000
        );
        return r;
    }
    let router_ok = router.filter(|g| g.replies > 0);
    if public.replies == 0 && router_ok.is_none() {
        r.pointer = Pointer::NoReplies;
        r.headline = "Neither the router nor the public endpoint answered.".into();
        r.next.push(
            "Check that the PC is online. Some networks block ping (ICMP); then this check can't measure anything."
                .into(),
        );
        return r;
    }
    // The part of the base latency each side adds.
    if let (Some(g), Some(pm)) = (router_ok.and_then(|g| g.median_ms), public.median_ms) {
        r.points.push(format!(
            "Typical round trip: {} to {hop}, {} to the public endpoint, so about {} of it is beyond {hop} \
             (distance and the networks after it, which no PC setting changes).",
            fmt_ms(g),
            fmt_ms(pm),
            fmt_ms((pm - g).max(0.0))
        ));
    }
    let public_why = unsteady(public, PUBLIC_JITTER_MS);
    let Some(g) = router_ok else {
        r.pointer = Pointer::RouterSilent;
        let who = if home { "Your router" } else { "The first hop" };
        r.headline = format!("{who} didn't answer ping, so the home network can't be told apart from the rest.");
        r.points.push(
            "Some routers don't reply to ping. That is normal and not a fault. Without the router's replies, Warden \
             can only judge the whole path."
                .into(),
        );
        if !public_why.is_empty() {
            r.points.push(format!("The public endpoint was unsteady: {}.", public_why.join("; ")));
        }
        return r;
    };
    let router_why = unsteady(g, ROUTER_JITTER_MS);
    if !home && !(router_why.is_empty() && public_why.is_empty()) {
        r.pointer = Pointer::Unclassified;
        r.headline = "Unsteady during the check, but Warden can't tell where.".into();
        if !router_why.is_empty() {
            r.points.push(format!("First hop: {}.", router_why.join("; ")));
        }
        if !public_why.is_empty() {
            r.points.push(format!("Public endpoint: {}.", public_why.join("; ")));
        }
        r.points.push(
            "The first hop could not be confirmed as your home router (a VPN or a second router can come first), so \
             the home network can't be told apart from the rest."
                .into(),
        );
        r.next.push("If you use a VPN, turn it off and run the check again to test your own connection.".into());
        return r;
    }
    if !router_why.is_empty() {
        r.pointer = Pointer::HomeNetwork;
        r.headline = "Unsteady at your router: this points to your home network.".into();
        r.points.push(format!("Router: {}.", router_why.join("; ")));
        r.points.push("Trouble at the first hop carries through to everything after it, so start here.".into());
        match wifi {
            Some(true) => r.next.push(
                "You're on Wi-Fi: try Ethernet, or move closer to the router and use the 5 or 6 GHz band, then run \
                 the check again. Other devices streaming or downloading on the same Wi-Fi also cause this."
                    .into(),
            ),
            Some(false) => r.next.push(
                "You're wired: try another cable and router port, and check the adapter's link speed (Network > \
                 Adapters). Powerline adapters and switches in between can also cause this."
                    .into(),
            ),
            None => r.next.push(
                "On Wi-Fi, try Ethernet or the 5 or 6 GHz band; wired, try another cable and router port. Then run \
                 the check again."
                    .into(),
            ),
        }
        return r;
    }
    if !public_why.is_empty() {
        r.pointer = Pointer::BeyondRouter;
        r.headline = "Steady to your router, unsteady beyond it: this points to your ISP or the route.".into();
        r.points.push(format!("Public endpoint: {}.", public_why.join("; ")));
        r.points.push(
            "Your home network looked fine during the check. Public endpoints can also deprioritise ping, so try \
             another endpoint before concluding."
                .into(),
        );
        r.next.push(
            "Run the check again at another time of day and keep each report (Generate report, then Keep in \
             history). If it persists, the saved reports are evidence for your ISP."
                .into(),
        );
        return r;
    }
    r.pointer = Pointer::Steady;
    r.headline = format!("Steady to {hop} and beyond it during the check.");
    r.next.push(
        "If games still lag, check the connection under load with the bufferbloat test, and compare with the game's \
         own network graph: game servers are not measured by Warden."
            .into(),
    );
    r
}

/// How to test whether a change helped the connection (research section 5),
/// with the comparison Warden's saved reports already make.
pub const PROCEDURE: [&str; 6] = [
    "Close downloads, streams and cloud sync on every device, and use the same connection (same Wi-Fi band or cable) \
     for every run.",
    "Before the change: run the 5-minute check, generate the report and keep it in history.",
    "Make one change only, then run the 5-minute check again at about the same time of day and keep that report.",
    "If you can, undo the change and run once more. A difference that disappears when you undo it is the change; \
     one that stays is the time of day.",
    "Compare the reports in History. Warden calls a difference real only above its noise limits (typical latency: \
     2 ms and 15%; jitter: 3 ms and 30%) and when both runs have enough echoes.",
    "For bufferbloat, run the bufferbloat test three times before and after: one run varies too much to judge.",
];

/// Where latency comes from: what each part is, whether a PC setting can
/// change it, and which test in Warden shows it.
pub const LAYERS: [(&str, &str, &str); 7] = [
    (
        "Distance",
        "Signals need about 1 ms per 100 km of cable for the round trip, so a far server is never fast. Only a \
         closer server helps.",
        "Shown as the typical round trip to the public endpoint.",
    ),
    (
        "Your ISP's network and routing",
        "Your line type and the path your ISP picks. A PC setting can't change it; your ISP can.",
        "Connection check (beyond your router) and traceroute.",
    ),
    (
        "Congestion at busy times",
        "Other people's traffic on shared links, usually in the evening. No PC setting changes it.",
        "Repeat the connection check at different times and compare saved reports.",
    ),
    (
        "Bufferbloat",
        "Your own downloads and uploads filling the router's queue, so every game packet waits. Fixed on the router \
         (SQM), not in Windows.",
        "Bufferbloat test (only visible while the line is busy).",
    ),
    (
        "Your home network",
        "Wi-Fi interference and distance, power saving, a bad cable or port. Partly fixable: Ethernet, a better \
         band, another cable.",
        "Connection check (at your router) and the adapter details.",
    ),
    (
        "The PC itself",
        "Drivers and interrupts work in microseconds, far below what ping can show.",
        "Not visible to ping.",
    ),
    (
        "The game server",
        "Its tick rate, load and relays. In-game ping is measured differently from Warden's ping.",
        "Not measured by Warden, by design.",
    ),
];

// ---------------------------------------------------------------------------
// Running the check
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct CheckProgress {
    pub running: bool,
    pub finished: bool,
    pub cancelled: bool,
    pub error: Option<String>,
    /// Planned length (s).
    pub secs: u32,
    /// The router's IPv4 address (next hop toward the public endpoint); None when there is none.
    pub router: Option<String>,
    pub public: String,
    pub public_ip: Option<String>,
    /// The adapter carrying the route is Wi-Fi (None until known or when unknown).
    pub wifi: Option<bool>,
    pub adapter: Option<String>,
    /// The first hop is a private address on a physical Ethernet or Wi-Fi
    /// adapter (Some(false): a VPN or other virtual adapter, or a public hop;
    /// None: not known).
    pub home_router: Option<bool>,
    pub router_samples: Vec<Option<f64>>,
    pub public_samples: Vec<Option<f64>>,
}

impl CheckProgress {
    pub fn router_stats(&self) -> Option<TargetStats> {
        self.router.as_ref().map(|_| stats(&self.router_samples))
    }

    pub fn public_stats(&self) -> TargetStats {
        stats(&self.public_samples)
    }

    pub fn reading(&self) -> Reading {
        interpret(self.router_stats().as_ref(), &self.public_stats(), self.wifi, self.home_router == Some(true))
    }

    /// Seconds measured so far (the longer of the two series).
    pub fn elapsed_s(&self) -> f64 {
        self.router_samples.len().max(self.public_samples.len()) as f64 * INTERVAL_MS as f64 / 1000.0
    }
}

pub struct CheckHandle {
    cancel: Arc<AtomicBool>,
}

impl CheckHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

fn lock(m: &Mutex<CheckProgress>) -> MutexGuard<'_, CheckProgress> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The next hop Windows would use toward `dest` (the router), if any.
fn router_for(dest: Ipv4Addr) -> Option<Ipv4Addr> {
    use windows_sys::Win32::NetworkManagement::IpHelper::{GetBestRoute, MIB_IPFORWARDROW};
    // SAFETY: GetBestRoute only writes the row we pass.
    let mut row: MIB_IPFORWARDROW = unsafe { std::mem::zeroed() };
    let addr = u32::from_ne_bytes(dest.octets());
    let r = unsafe { GetBestRoute(addr, 0, &mut row) };
    if r != 0 {
        return None;
    }
    let hop = Ipv4Addr::from(row.dwForwardNextHop.to_ne_bytes());
    // 0.0.0.0 or the destination itself: on-link, no router in between.
    (!hop.is_unspecified() && hop != dest).then_some(hop)
}

/// Is the adapter whose gateways include `router` Wi-Fi? From the adapter
/// list (about a second); None when it can't be told.
fn adapter_for(router: Ipv4Addr) -> (Option<bool>, Option<String>, Option<bool>) {
    let Ok(list) = crate::net_adapters::list() else { return (None, None, None) };
    let ip = router.to_string();
    let Some(a) = list.iter().find(|a| a.gateways.contains(&ip)) else { return (None, None, None) };
    let (wifi, physical) = classify(a.media.as_deref(), &a.name, &a.description);
    let home = router.is_private() && physical;
    (physical.then_some(wifi), Some(a.description.clone()), Some(home))
}

/// (Wi-Fi, physical Ethernet or Wi-Fi) from the adapter's media type and
/// names. VPN and tunnel adapters are not physical.
fn classify(media: Option<&str>, name: &str, description: &str) -> (bool, bool) {
    let media = media.unwrap_or("").to_ascii_lowercase();
    let names = format!("{name} {description}").to_ascii_lowercase();
    let virt = [
        "vpn",
        "tap-",
        "tap ",
        "tun",
        "wireguard",
        "virtual",
        "tunnel",
        "hyper-v",
        "vethernet",
        "zerotier",
        "tailscale",
    ]
    .iter()
    .any(|k| names.contains(k));
    // net_adapters reports "Ethernet" and "Wi-Fi"; raw media types are accepted too.
    let wifi = media == "wi-fi" || media.contains("802.11") || media.contains("wireless");
    let wired = media == "ethernet" || media.contains("802.3");
    (wifi, (wifi || wired) && !virt)
}

/// Start a check on background threads. Progress goes to `slot`.
pub fn start(
    secs: u32,
    public: &str,
    slot: Arc<Mutex<CheckProgress>>,
    repaint: impl Fn() + Send + Sync + 'static,
) -> CheckHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let planned = (secs as u64 * 1000 / INTERVAL_MS) as usize;
    *lock(&slot) = CheckProgress { running: true, secs, public: public.trim().to_string(), ..Default::default() };
    let repaint: Arc<dyn Fn() + Send + Sync> = Arc::new(repaint);
    let public = public.trim().to_string();
    let c = Arc::clone(&cancel);
    let worker_slot = Arc::clone(&slot);
    let spawned = std::thread::Builder::new().name("warden-conncheck".into()).spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            run(&public, planned, &worker_slot, &c, &repaint)
        }));
        let mut p = lock(&worker_slot);
        if r.is_err() {
            p.error = Some("The connection check failed unexpectedly".into());
        }
        p.running = false;
        p.finished = true;
        p.cancelled = c.load(Ordering::SeqCst);
        drop(p);
        repaint();
    });
    if let Err(e) = spawned {
        let mut p = lock(&slot);
        p.running = false;
        p.finished = true;
        p.error = Some(format!("Could not start the connection check: {e}"));
    }
    CheckHandle { cancel }
}

fn run(
    public: &str,
    planned: usize,
    slot: &Arc<Mutex<CheckProgress>>,
    cancel: &Arc<AtomicBool>,
    repaint: &Arc<dyn Fn() + Send + Sync>,
) {
    let dest = match resolve_v4(public) {
        Ok(ip) => ip,
        Err(e) => {
            lock(slot).error = Some(e);
            return;
        }
    };
    let router = router_for(dest);
    {
        let mut p = lock(slot);
        p.public_ip = Some(dest.to_string());
        p.router = router.map(|r| r.to_string());
    }
    repaint();
    if let Some(r) = router {
        let (s, rp) = (Arc::clone(slot), Arc::clone(repaint));
        let _ = std::thread::Builder::new().name("warden-conncheck-adapter".into()).spawn(move || {
            let (wifi, adapter, home) = adapter_for(r);
            let mut p = lock(&s);
            p.wifi = wifi;
            p.adapter = adapter;
            p.home_router = home;
            drop(p);
            rp();
        });
    }
    let t0 = Instant::now();
    let mut workers = Vec::new();
    for (ip, is_router) in [(router, true), (Some(dest), false)] {
        let Some(ip) = ip else { continue };
        let (s, c, rp) = (Arc::clone(slot), Arc::clone(cancel), Arc::clone(repaint));
        workers.push(std::thread::spawn(move || {
            let handle = match IcmpHandle::open() {
                Ok(h) => h,
                Err(e) => {
                    lock(&s).error = Some(e);
                    return;
                }
            };
            let mut reply = IcmpHandle::reply_buffer();
            for k in 0..planned {
                // Both targets on the same schedule; never more than one echo in flight per target.
                let due = t0 + Duration::from_millis(k as u64 * INTERVAL_MS);
                while Instant::now() < due {
                    if c.load(Ordering::SeqCst) {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(20).min(due - Instant::now()));
                }
                if c.load(Ordering::SeqCst) {
                    return;
                }
                let rtt = send_echo(&handle, ip, &mut reply);
                {
                    let mut p = lock(&s);
                    if is_router {
                        p.router_samples.push(rtt);
                    } else {
                        p.public_samples.push(rtt);
                    }
                }
                rp();
            }
        }));
    }
    for w in workers {
        let _ = w.join();
    }
}

/// A finished check for tests elsewhere: `n` echoes per target, the router
/// at `router_ms` (None: no router), the public endpoint at `public_ms` with
/// `lost` echoes unanswered.
#[cfg(test)]
pub fn fixture(n: usize, router_ms: Option<f64>, public_ms: f64, lost: usize) -> CheckProgress {
    let wobble = |i: usize| (i % 3) as f64 * 0.1;
    CheckProgress {
        finished: true,
        secs: (n as u64 * INTERVAL_MS / 1000) as u32,
        router: router_ms.map(|_| "192.168.1.1".into()),
        public: "1.1.1.1".into(),
        public_ip: Some("1.1.1.1".into()),
        wifi: Some(false),
        home_router: Some(true),
        adapter: Some("Ethernet".into()),
        router_samples: router_ms.map(|ms| (0..n).map(|i| Some(ms + wobble(i))).collect()).unwrap_or_default(),
        public_samples: (0..n).map(|i| if i < lost { None } else { Some(public_ms + wobble(i)) }).collect(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` replies of `ms`, with `lost` timeouts spread through them and
    /// `spikes` replies of `spike_ms`.
    fn series(n: usize, ms: f64, lost: usize, spikes: usize, spike_ms: f64) -> Vec<Option<f64>> {
        (0..n)
            .map(|i| {
                if lost > 0 && i % (n / lost).max(1) == 0 && i / (n / lost).max(1) < lost {
                    None
                } else if spikes > 0 && i % (n / spikes).max(1) == 1 && i / (n / spikes).max(1) < spikes {
                    Some(spike_ms)
                } else {
                    Some(ms + (i % 3) as f64 * 0.1)
                }
            })
            .collect()
    }

    #[test]
    fn stats_and_loss_intervals() {
        let s = stats(&series(120, 12.0, 0, 0, 0.0));
        assert_eq!((s.sent, s.replies, s.spikes), (120, 120, 0));
        assert!((s.median_ms.unwrap() - 12.1).abs() < 0.11);
        assert_eq!(s.loss_ci, (0.0, 2.5), "rule of three: 3/120");
        let (lo, hi) = loss_interval(10, 600);
        assert!(lo > 0.8 && lo < 1.0 && hi > 2.9 && hi < 3.1, "{lo} {hi}");
        assert_eq!(loss_interval(0, 0), (0.0, 100.0));
        let sp = stats(&series(120, 12.0, 0, 3, 90.0));
        assert_eq!(sp.spikes, 3);
        assert!(loss_text(&s).contains("under 2.5%"));
        let empty = stats(&[None, None]);
        assert_eq!((empty.median_ms, empty.loss_pct), (None, 100.0));
    }

    #[test]
    fn too_short_and_no_replies() {
        let r = interpret(Some(&stats(&series(30, 1.0, 0, 0, 0.0))), &stats(&series(120, 12.0, 0, 0, 0.0)), None, true);
        assert_eq!(r.pointer, Pointer::TooShort);
        let none = stats(&vec![None; 120]);
        assert_eq!(interpret(Some(&none), &none, None, true).pointer, Pointer::NoReplies);
        assert_eq!(interpret(None, &none, None, true).pointer, Pointer::NoReplies);
    }

    #[test]
    fn unsteady_router_points_home() {
        let g = stats(&series(120, 2.0, 0, 4, 80.0));
        let p = stats(&series(120, 14.0, 0, 4, 120.0));
        let r = interpret(Some(&g), &p, Some(true), true);
        assert_eq!(r.pointer, Pointer::HomeNetwork);
        assert!(r.next[0].contains("Wi-Fi"));
        assert!(interpret(Some(&g), &p, Some(false), true).next[0].contains("wired"));
        assert!(r.points.iter().any(|x| x.contains("beyond your router")));
    }

    #[test]
    fn steady_router_unsteady_public_points_beyond() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let p = stats(&series(600, 14.0, 12, 0, 0.0));
        let r = interpret(Some(&g), &p, Some(false), true);
        assert_eq!(r.pointer, Pointer::BeyondRouter, "{r:?}");
        assert!(r.points[1].contains("without a reply"), "{:?}", r.points);
        // A little loss on few echoes isn't enough evidence.
        let p2 = stats(&series(120, 14.0, 1, 0, 0.0));
        assert_eq!(interpret(Some(&g), &p2, None, true).pointer, Pointer::Steady);
    }

    #[test]
    fn silent_router_and_steady() {
        let p = stats(&series(120, 14.0, 0, 0, 0.0));
        let silent = stats(&vec![None; 120]);
        assert_eq!(interpret(Some(&silent), &p, None, true).pointer, Pointer::RouterSilent);
        assert_eq!(interpret(None, &p, None, true).pointer, Pointer::RouterSilent);
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let r = interpret(Some(&g), &p, None, true);
        assert_eq!(r.pointer, Pointer::Steady);
        assert!(r.next[0].contains("bufferbloat") && r.next[0].contains("game servers are not measured"));
    }

    #[test]
    fn jitter_limits_differ_by_target() {
        let jittery = |base: f64, swing: f64| -> TargetStats {
            stats(&(0..120).map(|i| Some(base + if i % 2 == 0 { 0.0 } else { swing })).collect::<Vec<_>>())
        };
        assert!(!unsteady(&jittery(1.0, 4.0), ROUTER_JITTER_MS).is_empty());
        assert!(unsteady(&jittery(14.0, 4.0), PUBLIC_JITTER_MS).is_empty());
    }

    /// A VPN (or any first hop not confirmed as the home router) is never
    /// put down to the home network.
    #[test]
    fn unconfirmed_first_hop_is_not_called_home_network() {
        let g = stats(&series(120, 20.0, 0, 4, 120.0));
        let p = stats(&series(120, 40.0, 0, 4, 200.0));
        let r = interpret(Some(&g), &p, None, false);
        assert_eq!(r.pointer, Pointer::Unclassified);
        assert!(r.points.iter().any(|x| x.contains("could not be confirmed as your home router")));
        assert!(r.next[0].contains("VPN"));
        assert!(!r.next.iter().chain(&r.points).any(|x| x.contains("cable") || x.contains("Wi-Fi")));
        let steady =
            interpret(Some(&stats(&series(120, 20.0, 0, 0, 0.0))), &stats(&series(120, 40.0, 0, 0, 0.0)), None, false);
        assert_eq!(steady.pointer, Pointer::Steady);
        assert!(steady.headline.contains("the first hop") && steady.points[0].contains("to the first hop"));
        let mut prog = fixture(120, Some(20.0), 40.0, 0);
        prog.router_samples = series(120, 20.0, 0, 4, 120.0);
        prog.home_router = None;
        assert_eq!(prog.reading().pointer, Pointer::Unclassified, "unknown adapter: not confirmed");
        prog.home_router = Some(true);
        assert_eq!(prog.reading().pointer, Pointer::HomeNetwork);
    }

    #[test]
    fn adapter_classification() {
        assert_eq!(classify(Some("Ethernet"), "Ethernet", "Realtek Gaming 2.5GbE Family Controller"), (false, true));
        assert_eq!(classify(Some("Wi-Fi"), "Wi-Fi", "Intel(R) Wi-Fi 6 AX201"), (true, true));
        assert_eq!(classify(Some("802.3"), "Ethernet 2", "TAP-Windows Adapter V9"), (false, false));
        assert_eq!(classify(Some("802.3"), "NordLynx", "WireGuard Tunnel"), (false, false));
        assert_eq!(classify(None, "Mullvad", "Mullvad VPN"), (false, false));
        assert_eq!(classify(Some("Unspecified"), "x", "y"), (false, false));
        assert_eq!(classify(Some("Native 802.11"), "WLAN", "x"), (true, true));
        assert_eq!(classify(Some("Ethernet"), "Ethernet 3", "VirtualBox Host-Only Ethernet Adapter"), (false, false));
        assert_eq!(classify(Some("Bluetooth"), "Bluetooth Network Connection", "Bluetooth Device"), (false, false));
    }
    #[test]
    fn layers_name_their_test() {
        for (name, what, test) in LAYERS {
            assert!(!name.is_empty() && !what.is_empty() && !test.is_empty());
        }
        assert!(LAYERS[6].2.contains("Not measured"));
    }

    /// Live: 30 s against this PC's router and 1.1.1.1 (ordinary ICMP).
    #[test]
    #[ignore = "network: run with --ignored"]
    fn live_check() {
        let slot = Arc::new(Mutex::new(CheckProgress::default()));
        let _h = start(30, DEFAULT_PUBLIC, Arc::clone(&slot), || {});
        while !lock(&slot).finished {
            std::thread::sleep(Duration::from_millis(200));
        }
        let p = lock(&slot).clone();
        println!("router {:?} wifi {:?} adapter {:?}", p.router, p.wifi, p.adapter);
        println!("router {:?}", p.router_stats());
        println!("public {:?}", p.public_stats());
        println!("{:#?}", p.reading());
        assert!(p.error.is_none(), "{:?}", p.error);
    }
}
