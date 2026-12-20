//! DNS resolver benchmark (raw DNS over UDP) and safe, reversible DNS switching.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::util;

#[derive(Clone, Debug)]
pub struct Resolver {
    pub name: &'static str,
    pub v4: [&'static str; 2],
    pub v6: [&'static str; 2],
    /// Short description (e.g. "malware blocking"); catalogue data, not shown yet.
    #[allow(dead_code)]
    pub note: &'static str,
}

#[derive(Clone, Debug)]
pub struct DnsResult {
    pub name: String,
    /// Primary IPv4 address tested.
    pub primary: String,
    pub v4: Vec<String>,
    pub v6: Vec<String>,
    /// Median latency for repeated popular-domain lookups (resolver cache hit).
    pub cached_ms: Option<f64>,
    /// Median latency for random-subdomain lookups (forces recursive resolution).
    pub uncached_ms: Option<f64>,
    pub jitter_ms: f64,
    pub loss_pct: f64,
    /// Lower is better; f64::INFINITY when unreachable.
    pub score: f64,
    /// True for the system's current DNS server entry.
    pub is_current: bool,
}

#[derive(Default, Debug)]
pub struct BenchProgress {
    pub done: usize,
    /// 0 until the resolvers to test are known (see `phase`).
    pub total: usize,
    /// Sorted best-first once `finished`.
    pub results: Vec<DnsResult>,
    pub running: bool,
    pub finished: bool,
    pub error: Option<String>,
    /// What the run is doing; the page shows this rather than "0/0".
    pub phase: BenchPhase,
    /// Set by `cancel_benchmark`; the run then ends as `cancelled`.
    pub cancel_requested: bool,
    pub cancelled: bool,
    /// Non-fatal remark (e.g. the current DNS servers couldn't be read).
    pub note: Option<String>,
    /// Identifies the run that owns this progress (see `start_with`).
    pub run_id: u64,
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchPhase {
    #[default]
    Idle,
    ReadingCurrent,
    Testing,
    Done,
}

pub fn resolvers() -> Vec<Resolver> {
    vec![
        Resolver {
            name: "Cloudflare",
            v4: ["1.1.1.1", "1.0.0.1"],
            v6: ["2606:4700:4700::1111", "2606:4700:4700::1001"],
            note: "",
        },
        Resolver {
            name: "Google",
            v4: ["8.8.8.8", "8.8.4.4"],
            v6: ["2001:4860:4860::8888", "2001:4860:4860::8844"],
            note: "",
        },
        Resolver {
            name: "Quad9",
            v4: ["9.9.9.9", "149.112.112.112"],
            v6: ["2620:fe::fe", "2620:fe::9"],
            note: "malware blocking",
        },
        Resolver {
            name: "OpenDNS",
            v4: ["208.67.222.222", "208.67.220.220"],
            v6: ["2620:119:35::35", "2620:119:53::53"],
            note: "",
        },
        Resolver {
            name: "AdGuard",
            v4: ["94.140.14.14", "94.140.15.15"],
            v6: ["2a10:50c0::ad1:ff", "2a10:50c0::ad2:ff"],
            note: "blocks ads",
        },
        Resolver { name: "Control D", v4: ["76.76.2.0", "76.76.10.0"], v6: ["2606:1a40::", "2606:1a40:1::"], note: "" },
        Resolver { name: "DNS.SB", v4: ["185.222.222.222", "45.11.45.11"], v6: ["2a09::", "2a11::"], note: "" },
        Resolver {
            name: "CleanBrowsing Security",
            v4: ["185.228.168.9", "185.228.169.9"],
            v6: ["2a0d:2a00:1::2", "2a0d:2a00:2::2"],
            note: "malware blocking",
        },
        Resolver { name: "Comodo Secure", v4: ["8.26.56.26", "8.20.247.20"], v6: ["", ""], note: "malware blocking" },
    ]
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Tiny xorshift64* RNG, seeded from the clock + a global counter (no extra crates).
struct Rng(u64);

impl Rng {
    fn new() -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let t =
            SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(0x1234_5678_9abc_def0);
        let c = COUNTER.fetch_add(1, Ordering::Relaxed);
        // splitmix64 finalizer to spread the seed bits
        let mut z = t ^ c.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ ((std::process::id() as u64) << 32);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        Rng(if z == 0 { 0x2545_F491_4F6C_DD1D } else { z })
    }

    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn label(&mut self, len: usize) -> String {
        (0..len).map(|_| (b'a' + (self.next() % 26) as u8) as char).collect()
    }
}

fn median(v: &[f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    let mut s = v.to_vec();
    s.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = s.len();
    Some(if n % 2 == 1 { s[n / 2] } else { (s[n / 2 - 1] + s[n / 2]) / 2.0 })
}

fn mean_abs_diff(v: &[f64]) -> f64 {
    if v.len() < 2 {
        return 0.0;
    }
    v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1) as f64
}

// ---------------------------------------------------------------------------
// Raw DNS over UDP
// ---------------------------------------------------------------------------

const DNS_TIMEOUT: Duration = Duration::from_millis(1000);
const CACHED_DOMAINS: [&str; 5] = ["google.com", "youtube.com", "cloudflare.com", "microsoft.com", "amazon.com"];
const CACHED_ROUNDS: usize = 2;
const UNCACHED_LOOKUPS: usize = 6;
/// 1 warm-up + cached rounds + uncached lookups.
const QUERIES_PER_RESOLVER: usize = 1 + CACHED_ROUNDS * CACHED_DOMAINS.len() + UNCACHED_LOOKUPS;
/// Latency substituted for a category whose every lookup failed (only when the other worked).
const FAIL_PENALTY_MS: f64 = 1000.0;

/// Build a standard recursive A-record query.
fn build_query(id: u16, name: &str) -> Option<Vec<u8>> {
    let mut p = Vec::with_capacity(32 + name.len());
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&[0x01, 0x00]); // flags: RD
    p.extend_from_slice(&[0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]); // QD=1, AN/NS/AR=0
    for label in name.trim_end_matches('.').split('.') {
        let b = label.as_bytes();
        if b.is_empty() || b.len() > 63 {
            return None;
        }
        p.push(b.len() as u8);
        p.extend_from_slice(b);
    }
    p.push(0);
    p.extend_from_slice(&[0x00, 0x01, 0x00, 0x01]); // QTYPE=A, QCLASS=IN
    Some(p)
}

/// Send one query on a connected socket; returns latency in ms on a valid answer
/// (NOERROR or NXDOMAIN), None on timeout / error / mismatched or failed response.
fn dns_query(sock: &UdpSocket, name: &str, rng: &mut Rng) -> Option<f64> {
    let id = (rng.next() >> 16) as u16;
    let pkt = build_query(id, name)?;
    let start = Instant::now();
    sock.send(&pkt).ok()?;
    let mut buf = [0u8; 1500];
    loop {
        let elapsed = start.elapsed();
        if elapsed >= DNS_TIMEOUT {
            return None;
        }
        sock.set_read_timeout(Some(DNS_TIMEOUT - elapsed)).ok()?;
        let n = match sock.recv(&mut buf) {
            Ok(n) => n,
            Err(_) => return None, // timeout or ICMP unreachable (WSAECONNRESET)
        };
        if n < 12 || u16::from_be_bytes([buf[0], buf[1]]) != id || buf[2] & 0x80 == 0 {
            continue; // stray / late packet from an earlier query
        }
        let rcode = buf[3] & 0x0F;
        return if rcode == 0 || rcode == 3 {
            Some(start.elapsed().as_secs_f64() * 1000.0)
        } else {
            None // SERVFAIL, REFUSED, ...
        };
    }
}

struct Candidate {
    name: String,
    primary: Ipv4Addr,
    v4: Vec<String>,
    v6: Vec<String>,
    is_current: bool,
}

/// One query function per resolver: `(domain, rng) -> latency ms`. The real one
/// owns a connected UDP socket; tests inject fakes.
type QueryFn = Box<dyn FnMut(&str, &mut Rng) -> Option<f64>>;

/// Everything the benchmark lifecycle depends on from the outside world, so it
/// can be tested deterministically (no network, no PowerShell).
struct BenchEnv {
    current_dns: Box<dyn FnOnce() -> Result<Vec<String>, String> + Send>,
    make_query: Arc<dyn Fn(Ipv4Addr) -> QueryFn + Send + Sync>,
    /// Hard limit for the whole run; resolvers still unfinished then are reported.
    deadline: Duration,
}

/// Each resolver needs at most QUERIES_PER_RESOLVER x DNS_TIMEOUT (17 s); a
/// little slack on top, and the run can never exceed this.
const RUN_DEADLINE: Duration = Duration::from_secs(30);

impl BenchEnv {
    fn real() -> Self {
        BenchEnv {
            current_dns: Box::new(read_current_dns),
            make_query: Arc::new(|ip: Ipv4Addr| -> QueryFn {
                let sock = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], 0)))
                    .and_then(|s| s.connect(SocketAddr::from((ip, 53))).map(|_| s))
                    .ok();
                Box::new(move |name: &str, rng: &mut Rng| sock.as_ref().and_then(|s| dns_query(s, name, rng)))
            }),
            deadline: RUN_DEADLINE,
        }
    }
}

/// Shared progress for one benchmark run. `run_id` identifies the run: workers
/// of a cancelled or timed-out run that are still finishing a query can never
/// touch a newer run's counters or results.
fn tick(progress: &Mutex<BenchProgress>, run_id: u64, on_update: &(dyn Fn() + Send + Sync)) -> bool {
    let mut p = lock(progress);
    if p.run_id != run_id || p.cancel_requested {
        return false;
    }
    p.done = (p.done + 1).min(p.total);
    drop(p);
    on_update();
    true
}

/// Benchmark one resolver. Returns None if the run was cancelled (or replaced)
/// part-way, so a partial measurement is never reported as a result.
fn bench_one(
    c: &Candidate,
    mut query: QueryFn,
    progress: &Mutex<BenchProgress>,
    run_id: u64,
    on_update: &(dyn Fn() + Send + Sync),
) -> Option<DnsResult> {
    let mut rng = Rng::new();
    let mut run = |name: &str, rng: &mut Rng| -> Result<Option<f64>, ()> {
        let r = query(name, rng);
        if tick(progress, run_id, on_update) {
            Ok(r)
        } else {
            Err(())
        }
    };

    // Warm-up (also primes the resolver cache for the first domain); not scored.
    run(CACHED_DOMAINS[0], &mut rng).ok()?;

    let mut total = 0usize;
    let mut failed = 0usize;
    let mut cached = Vec::new();
    for _ in 0..CACHED_ROUNDS {
        for d in CACHED_DOMAINS {
            total += 1;
            match run(d, &mut rng).ok()? {
                Some(ms) => cached.push(ms),
                None => failed += 1,
            }
        }
    }
    let mut uncached = Vec::new();
    for _ in 0..UNCACHED_LOOKUPS {
        total += 1;
        let name = format!("{}.com", rng.label(12));
        match run(&name, &mut rng).ok()? {
            Some(ms) => uncached.push(ms),
            None => failed += 1,
        }
    }

    let cached_ms = median(&cached);
    let uncached_ms = median(&uncached);
    // Jitter over the cached series: uncached lookups vary with authoritative-server
    // distance, which would swamp the network jitter we want to show.
    let jitter_ms = mean_abs_diff(&cached);
    let loss_pct = failed as f64 * 100.0 / total as f64;
    let score = if cached_ms.is_none() && uncached_ms.is_none() {
        f64::INFINITY
    } else {
        0.5 * cached_ms.unwrap_or(FAIL_PENALTY_MS)
            + 0.5 * uncached_ms.unwrap_or(FAIL_PENALTY_MS)
            + jitter_ms * 0.5
            + loss_pct * 5.0
    };

    Some(DnsResult {
        name: c.name.clone(),
        primary: c.primary.to_string(),
        v4: c.v4.clone(),
        v6: c.v6.clone(),
        cached_ms,
        uncached_ms,
        jitter_ms,
        loss_pct,
        score,
        is_current: c.is_current,
    })
}

fn build_candidates(current: &[String]) -> Vec<Candidate> {
    let mut cands: Vec<Candidate> = resolvers()
        .into_iter()
        .filter_map(|r| {
            let primary: Ipv4Addr = r.v4[0].parse().ok()?;
            Some(Candidate {
                name: r.name.to_string(),
                primary,
                v4: r.v4.iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect(),
                v6: r.v6.iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect(),
                is_current: false,
            })
        })
        .collect();
    let known = cands.len();

    for ip in current.iter().filter_map(|s| s.parse::<Ipv4Addr>().ok()) {
        let ip_s = ip.to_string();
        let known_idx = cands[..known].iter().position(|c| c.v4.contains(&ip_s));
        if let Some(i) = known_idx {
            cands[i].is_current = true;
        } else if !ip.is_unspecified() && !cands.iter().any(|c| c.primary == ip) {
            cands.push(Candidate {
                name: format!("Current: {ip_s}"),
                primary: ip,
                v4: vec![ip_s],
                v6: Vec::new(),
                is_current: true,
            });
        }
    }
    cands
}

/// Spawn a background benchmark. Updates `progress` as it goes and calls
/// `on_update` (used to request a UI repaint) after every change. Returns false
/// if a run is already in progress (nothing is started then).
///
/// The caller must NOT mark `progress` as running itself: this function owns
/// that transition. (Before v0.5 the UI set `running` first, this function
/// then saw "already running" and returned, and the page sat at
/// "Testing… 0/0" forever.)
pub fn start_benchmark(progress: Arc<Mutex<BenchProgress>>, on_update: impl Fn() + Send + Sync + 'static) -> bool {
    start_with(progress, on_update, BenchEnv::real())
}

/// Ask a running benchmark to stop. Outstanding queries finish (each is capped
/// at one second) but their results are discarded; the run ends as cancelled.
pub fn cancel_benchmark(progress: &Mutex<BenchProgress>) {
    let mut p = lock(progress);
    if p.running {
        p.cancel_requested = true;
    }
}

fn start_with(
    progress: Arc<Mutex<BenchProgress>>,
    on_update: impl Fn() + Send + Sync + 'static,
    env: BenchEnv,
) -> bool {
    static RUN_IDS: AtomicU64 = AtomicU64::new(1);
    let run_id = RUN_IDS.fetch_add(1, Ordering::Relaxed);
    {
        let mut p = lock(&progress);
        if p.running {
            return false;
        }
        *p = BenchProgress { running: true, run_id, phase: BenchPhase::ReadingCurrent, ..Default::default() };
    }
    let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(on_update);
    on_update();

    let prog = Arc::clone(&progress);
    let cb = Arc::clone(&on_update);
    let spawned = std::thread::Builder::new().name("warden-dnsbench".into()).spawn(move || {
        let (p2, cb2) = (Arc::clone(&prog), Arc::clone(&cb));
        let r = crate::crash::guarded(|| {
            run_benchmark(prog, cb, env, run_id);
            Ok(())
        });
        if let Err(e) = r {
            finish(&p2, run_id, Some(e));
            cb2();
        }
    });
    if let Err(e) = spawned {
        finish(&progress, run_id, Some(format!("Could not start the benchmark: {e}")));
        on_update();
    }
    true
}

/// End the run `run_id` (no-op if a newer run replaced it).
fn finish(progress: &Mutex<BenchProgress>, run_id: u64, error: Option<String>) {
    let mut p = lock(progress);
    if p.run_id != run_id {
        return;
    }
    if p.cancel_requested {
        p.cancelled = true;
        p.error = None;
    } else {
        p.error = error;
        p.done = p.total;
    }
    p.results.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal));
    p.phase = BenchPhase::Done;
    p.running = false;
    p.finished = true;
}

fn cancelled(progress: &Mutex<BenchProgress>, run_id: u64) -> bool {
    let p = lock(progress);
    p.run_id != run_id || p.cancel_requested
}

fn run_benchmark(
    progress: Arc<Mutex<BenchProgress>>,
    on_update: Arc<dyn Fn() + Send + Sync>,
    env: BenchEnv,
    run_id: u64,
) {
    let started = Instant::now();
    // A failed read is not fatal: the public resolvers are still tested, the
    // "current" marker is just missing, and the page says why.
    let (current, read_note) = match (env.current_dns)() {
        Ok(v) => (v, None),
        Err(e) => {
            (Vec::new(), Some(format!("Your current DNS servers couldn't be read ({e}), so they aren't marked.")))
        }
    };
    if cancelled(&progress, run_id) {
        finish(&progress, run_id, None);
        on_update();
        return;
    }
    let cands = build_candidates(&current);
    if cands.is_empty() {
        finish(&progress, run_id, Some("There are no DNS servers to test.".into()));
        on_update();
        return;
    }
    {
        let mut p = lock(&progress);
        if p.run_id == run_id {
            p.total = cands.len() * QUERIES_PER_RESOLVER;
            p.phase = BenchPhase::Testing;
            p.note = read_note;
        }
    }
    on_update();

    let n = cands.len();
    let names: Vec<String> = cands.iter().map(|c| c.name.clone()).collect();
    let (tx, rx) = std::sync::mpsc::channel::<(usize, Result<Option<DnsResult>, String>)>();

    for (i, c) in cands.into_iter().enumerate() {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(20));
        }
        let prog = Arc::clone(&progress);
        let cb = Arc::clone(&on_update);
        let mk = Arc::clone(&env.make_query);
        let wtx = tx.clone();
        let h = std::thread::Builder::new().name("warden-dns".into()).spawn(move || {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let q = mk(c.primary);
                bench_one(&c, q, &prog, run_id, &*cb)
            }))
            .map_err(|_| "the test stopped unexpectedly".to_string());
            let _ = wtx.send((i, r));
        });
        if h.is_err() {
            let _ = tx.send((i, Err("couldn't be started".into())));
        }
    }
    drop(tx);

    // Collect until every resolver reported, the run is cancelled, or the
    // deadline passes. Results are published as they arrive.
    let mut reported = vec![false; n];
    let mut problems: Vec<String> = Vec::new();
    let mut remaining = n;
    while remaining > 0 {
        if cancelled(&progress, run_id) {
            break;
        }
        let left = env.deadline.saturating_sub(started.elapsed());
        if left.is_zero() {
            break;
        }
        match rx.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok((i, r)) => {
                if reported[i] {
                    continue;
                }
                reported[i] = true;
                remaining -= 1;
                match r {
                    Ok(Some(res)) => {
                        let mut p = lock(&progress);
                        if p.run_id == run_id && !p.cancel_requested {
                            p.results.push(res);
                        }
                    }
                    Ok(None) => {} // cancelled part-way; nothing to report
                    Err(e) => problems.push(format!("{}: {e}", names[i])),
                }
                on_update();
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }

    let unfinished: Vec<&str> =
        reported.iter().enumerate().filter(|(_, r)| !**r).map(|(i, _)| names[i].as_str()).collect();
    let error = {
        let p = lock(&progress);
        let any_answer = p.results.iter().any(|r| r.score.is_finite());
        let mut parts = Vec::new();
        if !unfinished.is_empty() && !p.cancel_requested {
            parts.push(format!(
                "{} resolver(s) didn't finish within {} s and aren't ranked: {}.",
                unfinished.len(),
                env.deadline.as_secs(),
                unfinished.join(", ")
            ));
        }
        if !problems.is_empty() {
            parts.push(format!("Not tested: {}.", problems.join("; ")));
        }
        if !any_answer && !p.cancel_requested {
            parts.insert(0, "No DNS server responded. Check your internet connection or firewall.".into());
        }
        (!parts.is_empty()).then(|| parts.join(" "))
    };
    finish(&progress, run_id, error);
    on_update();
}

// ---------------------------------------------------------------------------
// Current DNS / apply / restore
// ---------------------------------------------------------------------------

/// Adapters that are up with an IPv4 default gateway. Used only by the Apply and
/// Restore actions ([`active_adapters`]); [`read_current_dns`] applies the same
/// filter in-process, so keep the two in step.
const ACTIVE_FILTER: &str =
    "Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway -and $_.NetAdapter.Status -eq 'Up' }";

/// Pure (tested): the servers in order, each once (the first is the primary).
/// One adapter's DNS servers with IPv4 before IPv6, each family in its own
/// order. Windows may list them mixed; the old PowerShell read (and
/// Overview's DNS tile, which shows the first one) put IPv4 first.
fn ipv4_first(addrs: Vec<IpAddr>) -> Vec<IpAddr> {
    let (mut v4, v6): (Vec<IpAddr>, Vec<IpAddr>) = addrs.into_iter().partition(IpAddr::is_ipv4);
    v4.extend(v6);
    v4
}

fn dedupe_in_order(addrs: impl IntoIterator<Item = IpAddr>) -> Vec<String> {
    let mut seen = HashSet::new();
    addrs.into_iter().map(|ip| ip.to_string()).filter(|s| seen.insert(s.clone())).collect()
}

/// DNS servers currently configured on active adapters (IPv4 + IPv6 strings).
/// Empty when they can't be read.
pub fn current_dns() -> Vec<String> {
    read_current_dns().unwrap_or_default()
}

/// The address in a `SOCKET_ADDRESS`, if it is IPv4 or IPv6.
///
/// # Safety
/// `a.lpSockaddr` must be null or point at `a.iSockaddrLength` readable bytes.
unsafe fn socket_ip(a: &windows_sys::Win32::Networking::WinSock::SOCKET_ADDRESS) -> Option<IpAddr> {
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};
    if a.lpSockaddr.is_null() {
        return None;
    }
    let len = usize::try_from(a.iSockaddrLength).unwrap_or(0);
    match (*a.lpSockaddr).sa_family {
        AF_INET if len >= std::mem::size_of::<SOCKADDR_IN>() => {
            let sin = &*(a.lpSockaddr as *const SOCKADDR_IN);
            Some(IpAddr::V4(Ipv4Addr::from(u32::from_be(sin.sin_addr.S_un.S_addr))))
        }
        AF_INET6 if len >= std::mem::size_of::<SOCKADDR_IN6>() => {
            let sin6 = &*(a.lpSockaddr as *const SOCKADDR_IN6);
            Some(IpAddr::V6(Ipv6Addr::from(sin6.sin6_addr.u.Byte)))
        }
        _ => None,
    }
}

/// The DNS servers of every adapter that is up and has an IPv4 default
/// gateway, in adapter order, each server once. Read in-process with
/// `GetAdaptersAddresses` (no PowerShell; it returns at once, so no timeout is
/// needed). Like Windows' own DNS client list, an IPv6 adapter with no server
/// set may show the `fec0:0:0:ffff::1`-`3` placeholders: kept, as before.
fn read_current_dns() -> Result<Vec<String>, String> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_UNSPEC};

    let flags = GAA_FLAG_INCLUDE_GATEWAYS | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
    // u64 elements keep the buffer aligned for the structs inside it.
    let mut size: u32 = 16 * 1024;
    let mut buf: Vec<u64> = Vec::new();
    let mut rc = ERROR_BUFFER_OVERFLOW;
    // The list can grow between calls: retry a few times with the size asked for.
    for _ in 0..4 {
        buf = vec![0u64; (size as usize).div_ceil(8)];
        // SAFETY: the buffer holds `size` writable bytes; the call writes at most that.
        rc = unsafe {
            GetAdaptersAddresses(
                u32::from(AF_UNSPEC),
                flags,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                &mut size,
            )
        };
        if rc != ERROR_BUFFER_OVERFLOW {
            break;
        }
    }
    if rc == ERROR_NO_DATA {
        return Ok(Vec::new());
    }
    if rc != NO_ERROR {
        return Err(format!("Couldn't read the network adapters (error {rc})."));
    }

    let mut servers = Vec::new();
    // SAFETY: on success the buffer holds a linked list of adapters whose
    // pointers all point inside it; `buf` outlives the walk.
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = &*a;
            let mut has_v4_gateway = false;
            let mut g = ad.FirstGatewayAddress;
            while !g.is_null() {
                let ga = &(*g).Address;
                if !ga.lpSockaddr.is_null() && (*ga.lpSockaddr).sa_family == AF_INET {
                    has_v4_gateway = true;
                    break;
                }
                g = (*g).Next;
            }
            if ad.OperStatus == IfOperStatusUp && has_v4_gateway {
                let mut this = Vec::new();
                let mut d = ad.FirstDnsServerAddress;
                while !d.is_null() {
                    if let Some(ip) = socket_ip(&(*d).Address) {
                        this.push(ip);
                    }
                    d = (*d).Next;
                }
                servers.extend(ipv4_first(this));
            }
            a = ad.Next;
        }
    }
    Ok(dedupe_in_order(servers))
}

#[derive(Serialize, Deserialize, Clone, Debug)]
struct DnsBackupEntry {
    if_index: u32,
    alias: String,
    guid: String,
    v4_static: Vec<String>,
    v6_static: Vec<String>,
    /// The servers Warden set last (IPv4 then IPv6), so Restore can tell a
    /// later change by the user or another program (audit C3). Missing in
    /// older backups: then Restore works as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<Vec<String>>,
    /// Where the record came from (review M2): set on every record this
    /// version makes; older ones are classified when loaded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<crate::backup::Origin>,
}

/// Pure (tested): were the adapter's static servers changed since Warden set
/// `written`? Compared in order (the first server is the primary).
fn changed_since_write(written: &[String], v4: &[String], v6: &[String]) -> bool {
    let canon = |s: &String| s.trim().parse::<IpAddr>().map(|ip| ip.to_string()).unwrap_or_else(|_| s.clone());
    let now: Vec<String> = v4.iter().chain(v6).map(canon).collect();
    let then: Vec<String> = written.iter().map(canon).collect();
    now != then
}

#[derive(Deserialize, Debug)]
struct ActiveAdapter {
    if_index: u32,
    alias: Option<String>,
    guid: Option<String>,
}

/// The DNS backup's name in the protected store (machine-wide: DNS is set per
/// adapter for the whole PC). Warden 0.6 kept it in the per-user folder as
/// `dns_backup.json`; that copy is never used for a restore: the clean
/// migration (`crate::legacy`) handles it with its own checks (security
/// model, A1). DNS changes always need admin rights.
pub(crate) const DNS_FILE: &str = "dns-backup.json";

/// Warden 0.6's location (per-user folder).
pub(crate) fn legacy_backup_path() -> PathBuf {
    util::data_dir().join("dns_backup.json")
}

/// Where the DNS backup comes from right now.
enum DnsSource {
    Protected(Vec<u8>),
    None,
}

/// Only the protected store holds a DNS backup. A per-user `dns_backup.json`
/// is never used: another program could have written it.
fn dns_source() -> Result<DnsSource, String> {
    if !crate::protected::store_state()? {
        return Ok(DnsSource::None);
    }
    match crate::protected::read(DNS_FILE)? {
        Some(b) => Ok(DnsSource::Protected(b)),
        None => Ok(DnsSource::None),
    }
}

pub fn has_dns_backup() -> bool {
    match dns_source() {
        Ok(DnsSource::None) => false,
        Ok(_) => true,
        // Untrusted store: report a backup (so the uninstaller offers a
        // revert, which then explains why it can't go ahead).
        Err(_) => true,
    }
}

/// A per-user copy that is no longer used (the protected store exists), for
/// History to point out. Never read for restoring.
pub fn ignored_legacy_backup() -> Option<std::path::PathBuf> {
    let p = legacy_backup_path();
    (matches!(crate::protected::store_state(), Ok(true)) && p.exists()).then_some(p)
}

/// Normalize "{xxxxxxxx-...}" / "xxxxxxxx-..." to "{XXXXXXXX-...}"; None if not a GUID.
fn normalize_guid(g: &str) -> Option<String> {
    let inner = g.trim().trim_start_matches('{').trim_end_matches('}');
    let ok = inner.len() == 36
        && inner.chars().enumerate().all(|(i, ch)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                ch == '-'
            } else {
                ch.is_ascii_hexdigit()
            }
        });
    ok.then(|| format!("{{{}}}", inner.to_ascii_uppercase()))
}

fn active_adapters() -> Result<Vec<ActiveAdapter>, String> {
    let script = format!(
        "$ErrorActionPreference='Stop'; \
         $r = @({ACTIVE_FILTER} | ForEach-Object {{ \
             $a = Get-NetAdapter -InterfaceIndex $_.InterfaceIndex -ErrorAction SilentlyContinue; \
             [pscustomobject]@{{ if_index = [uint32]$_.InterfaceIndex; alias = [string]$_.InterfaceAlias; guid = [string]$a.InterfaceGuid }} \
         }}); \
         ConvertTo-Json -InputObject $r -Compress"
    );
    let out = util::powershell(&script).map_err(|e| format!("Could not list network adapters: {e}"))?;
    let out = out.trim();
    if out.is_empty() {
        return Ok(Vec::new());
    }
    // PowerShell may still emit a single object instead of an array.
    serde_json::from_str::<Vec<ActiveAdapter>>(out)
        .or_else(|_| serde_json::from_str::<ActiveAdapter>(out).map(|a| vec![a]))
        .map_err(|e| format!("Could not parse adapter list: {e}"))
}

/// Parse a registry NameServer value ("a,b" or "a b"), keeping only valid addresses.
fn parse_nameservers(raw: &str, want_v6: bool) -> Vec<String> {
    raw.split([',', ' ', ';'])
        .filter_map(|s| s.trim().parse::<IpAddr>().ok())
        .filter(|ip| ip.is_ipv6() == want_v6)
        .map(|ip| ip.to_string())
        .collect()
}

/// The adapter's static DNS servers per family. A missing key or value means
/// automatic (DHCP); any other read failure is an error, so an unreadable
/// static list is never recorded as "automatic" and later wiped by Restore
/// (audit C4).
fn read_static_dns(guid: &str) -> Result<(Vec<String>, Vec<String>), String> {
    use std::io::ErrorKind::NotFound;
    use winreg::enums::HKEY_LOCAL_MACHINE;
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let fail = |e: std::io::Error| format!("Couldn't read the current DNS settings ({e}); DNS was not changed");
    let read = |base: &str, v6: bool| -> Result<Vec<String>, String> {
        let path = format!(r"SYSTEM\CurrentControlSet\Services\{base}\Parameters\Interfaces\{guid}");
        let key = match hklm.open_subkey(&path) {
            Ok(k) => k,
            Err(e) if e.kind() == NotFound => return Ok(Vec::new()),
            Err(e) => return Err(fail(e)),
        };
        match key.get_value::<String, _>("NameServer") {
            Ok(s) => Ok(parse_nameservers(&s, v6)),
            Err(e) if e.kind() == NotFound => Ok(Vec::new()),
            Err(e) => Err(fail(e)),
        }
    };
    Ok((read("Tcpip", false)?, read("Tcpip6", true)?))
}

fn load_backup() -> Result<Vec<DnsBackupEntry>, String> {
    let bytes = match dns_source()? {
        DnsSource::Protected(b) => b,
        DnsSource::None => return Err("No DNS backup".into()),
    };
    let text = crate::backup::strip_bom(String::from_utf8_lossy(&bytes).into_owned());
    // A damaged backup is reported and kept; it is never overwritten (the
    // caller stops) or deleted.
    let mut entries: Vec<DnsBackupEntry> = serde_json::from_str(&text)
        .map_err(|e| format!("The DNS backup file is damaged, so DNS was not changed: {e}"))?;
    // Records saved before 0.8.0 carry no origin (saved with the next change).
    for b in &mut entries {
        b.origin = Some(crate::backup::classify_origin(b.origin, b.written.is_some()));
    }
    Ok(entries)
}

/// The adapters this version's DNS backup holds a record for (empty when
/// there is none or it can't be read).
pub(crate) fn backup_guids() -> Vec<String> {
    match dns_source() {
        Ok(DnsSource::Protected(_)) => {
            load_backup().map(|b| b.into_iter().map(|e| e.guid).collect()).unwrap_or_default()
        }
        _ => Vec::new(),
    }
}

/// What the clean migration would do to adapter `guid` (reads only, works
/// without administrator rights): its DNS servers now, and whether they are
/// one of Warden's presets (then the only change is back to automatic).
pub(crate) fn older_record_preview(guid: &str) -> Result<(String, bool), String> {
    let guid = normalize_guid(guid).ok_or("the older record doesn't name a valid network adapter")?;
    let (v4, v6) = read_static_dns(&guid)?;
    let preset = older_dns_plan(&v4, &v6) == OlderDnsPlan::ToAutomatic;
    let mut all = v4;
    all.extend(v6);
    let now = if all.is_empty() { "automatic (DHCP)".to_string() } else { all.join(", ") };
    Ok((now, preset))
}

/// Save to the protected store (set up first if needed).
fn save_backup(entries: &[DnsBackupEntry]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(entries).map_err(|e| format!("Could not encode DNS backup: {e}"))?;
    crate::backup::ensure_store()?;
    crate::protected::write(DNS_FILE, json.as_bytes()).map_err(|e| format!("Could not write DNS backup: {e}"))?;
    Ok(())
}

/// After a full restore: the backup that was used is no longer needed.
fn remove_backup() -> Result<(), String> {
    match dns_source()? {
        DnsSource::Protected(_) => crate::protected::remove(DNS_FILE),
        DnsSource::None => Ok(()),
    }
}

/// Pure (tested): are these an adapter's static servers exactly one of
/// Warden's presets (IPv4 in order; IPv6 in order, or none if the adapter has
/// no IPv6 servers)? Used for records of Warden versions before 0.7.0, which
/// don't say what Warden set.
pub(crate) fn is_warden_preset(v4: &[String], v6: &[String]) -> bool {
    let canon = |s: &String| s.trim().parse::<IpAddr>().map(|ip| ip.to_string()).ok();
    let now4: Vec<Option<String>> = v4.iter().map(canon).collect();
    let now6: Vec<Option<String>> = v6.iter().map(canon).collect();
    if now4.is_empty() || now4.iter().chain(&now6).any(Option::is_none) {
        return false;
    }
    resolvers().iter().any(|r| {
        let list = |a: [&str; 2]| -> Vec<Option<String>> {
            a.iter().filter(|s| !s.is_empty()).map(|s| canon(&s.to_string())).collect()
        };
        now4 == list(r.v4) && (now6.is_empty() || now6 == list(r.v6))
    })
}

/// Pure (tested): what a record of a Warden version before 0.7.0 means for an
/// adapter whose static servers are `v4`/`v6` now. The record's own server
/// lists are never used.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OlderDnsPlan {
    /// No static servers: already automatic.
    AlreadyAutomatic,
    /// Still one of Warden's presets: set to automatic (DHCP).
    ToAutomatic,
    /// Other servers: the user or another program chose them.
    Changed,
}

pub(crate) fn older_dns_plan(v4: &[String], v6: &[String]) -> OlderDnsPlan {
    if v4.is_empty() && v6.is_empty() {
        OlderDnsPlan::AlreadyAutomatic
    } else if is_warden_preset(v4, v6) {
        OlderDnsPlan::ToAutomatic
    } else {
        OlderDnsPlan::Changed
    }
}

/// Clean migration (`crate::legacy`): set the adapter `guid` to automatic DNS
/// (DHCP) if its servers are still one of Warden's presets, then read it back.
/// Only the adapter's id comes from the older record; it is checked here again.
pub(crate) fn older_record_to_automatic(guid: &str) -> crate::legacy::Outcome {
    use crate::legacy::Outcome;
    if !util::is_admin() {
        return Outcome::Failed("Administrator rights are needed to change DNS.".into());
    }
    let Some(guid) = normalize_guid(guid) else {
        return Outcome::LeftUnverifiable("the older record doesn't name a valid network adapter".into());
    };
    let find = format!(
        "$a = Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue | Where-Object {{ $_.InterfaceGuid -eq '{guid}' }} | Select-Object -First 1; "
    );
    match util::powershell(&format!("{find}if ($a) {{ 'present' }} else {{ 'missing' }}")) {
        Ok(o) if o.trim() == "missing" => {
            return Outcome::NotApplicable("this network adapter is no longer on this PC".into());
        }
        Ok(o) if o.trim() == "present" => {}
        Ok(o) => return Outcome::Failed(format!("Warden couldn't find the adapter ({})", o.trim())),
        Err(e) => return Outcome::Failed(format!("Warden couldn't find the adapter ({})", e.trim())),
    }
    let (v4, v6) = match read_static_dns(&guid) {
        Ok(v) => v,
        Err(e) => return Outcome::Failed(e),
    };
    match older_dns_plan(&v4, &v6) {
        OlderDnsPlan::AlreadyAutomatic => {
            return Outcome::NotApplicable("DNS is already automatic (DHCP)".into());
        }
        OlderDnsPlan::Changed => {
            let mut now = v4;
            now.extend(v6);
            return Outcome::LeftChanged(format!(
                "DNS uses other servers now ({}), not the ones Warden set, so Warden left it as it is",
                now.join(", ")
            ));
        }
        OlderDnsPlan::ToAutomatic => {}
    }
    let script = format!(
        "$ErrorActionPreference='Stop'; {find}if (-not $a) {{ throw 'The adapter is no longer present.' }}; \
         Set-DnsClientServerAddress -InterfaceIndex $a.ifIndex -ResetServerAddresses"
    );
    if let Err(e) = util::powershell(&script) {
        return Outcome::Failed(e.trim().to_string());
    }
    let _ = util::powershell("Clear-DnsClientCache");
    match read_static_dns(&guid) {
        Ok((a, b)) if a.is_empty() && b.is_empty() => Outcome::Restored("DNS set to automatic (DHCP)".into()),
        Ok(_) => Outcome::Failed("Windows still reports DNS servers set on this adapter after the change".into()),
        Err(e) => Outcome::Failed(e),
    }
}

/// Validate a list of addresses of one family; returns canonical strings safe to
/// embed in a single-quoted PowerShell literal (only hex digits, dots, colons).
fn validate_list(list: &[String], want_v6: bool) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for s in list {
        let s = s.trim();
        if s.is_empty() {
            continue;
        }
        let ip: IpAddr = s.parse().map_err(|_| format!("Invalid IP address: \"{s}\""))?;
        match (ip, want_v6) {
            (IpAddr::V4(v4), false) => out.push(v4.to_string()),
            (IpAddr::V6(v6), true) => out.push(Ipv6Addr::to_string(&v6)),
            _ => return Err(format!("\"{s}\" is not an {} address", if want_v6 { "IPv6" } else { "IPv4" })),
        }
    }
    Ok(out)
}

fn ps_array(addrs: &[String]) -> String {
    let items: Vec<String> = addrs.iter().map(|a| format!("'{a}'")).collect();
    format!("@({})", items.join(","))
}

/// Set DNS on all active (up, has default gateway) adapters. Backs up originals first
/// (only if no backup exists yet), then flushes the DNS cache. Requires admin.
pub fn apply_dns(v4: &[String], v6: &[String]) -> Result<(), String> {
    if !util::is_admin() {
        return Err("Administrator rights required".into());
    }
    let v4 = validate_list(v4, false)?;
    let v6 = validate_list(v6, true)?;
    if v4.is_empty() {
        return Err("At least one IPv4 DNS server is required".into());
    }

    let adapters = active_adapters()?;
    if adapters.is_empty() {
        return Err("No active network adapter found (needs to be up with a default gateway)".into());
    }

    // Back up originals. If a backup already exists keep it untouched (it holds the
    // true originals) and only add adapters that are not in it yet.
    let mut backup = if has_dns_backup() { load_backup()? } else { Vec::new() };
    let mut changed = !has_dns_backup();
    for a in &adapters {
        let Some(guid) = a.guid.as_deref().and_then(normalize_guid) else {
            return Err(format!(
                "Could not determine the GUID of adapter \"{}\"; DNS was not changed",
                a.alias.as_deref().unwrap_or("?")
            ));
        };
        if backup.iter().any(|b| b.guid.eq_ignore_ascii_case(&guid)) {
            continue;
        }
        let (v4_static, v6_static) = read_static_dns(&guid)?;
        backup.push(DnsBackupEntry {
            if_index: a.if_index,
            alias: a.alias.clone().unwrap_or_default(),
            guid,
            v4_static,
            v6_static,
            written: None,
            origin: Some(crate::backup::Origin::Current),
        });
        changed = true;
    }
    if changed {
        save_backup(&backup)?;
    }

    let mut all = v4.clone();
    all.extend(v6.iter().cloned());
    let list = ps_array(&all);
    let mut errors = Vec::new();
    for a in &adapters {
        let script = format!(
            "$ErrorActionPreference='Stop'; Set-DnsClientServerAddress -InterfaceIndex {} -ServerAddresses {list}",
            a.if_index
        );
        match util::powershell(&script) {
            Ok(_) => {
                // C3: remember what Warden set, so Restore can tell a later change.
                let guid = a.guid.as_deref().and_then(normalize_guid);
                if let Some(b) =
                    backup.iter_mut().find(|b| guid.as_deref().is_some_and(|g| b.guid.eq_ignore_ascii_case(g)))
                {
                    b.written = Some(all.clone());
                }
            }
            Err(e) => errors.push(format!("{}: {}", a.alias.as_deref().unwrap_or("adapter"), e.trim())),
        }
    }
    let _ = util::powershell("Clear-DnsClientCache");
    if let Err(e) = save_backup(&backup) {
        errors.push(format!("the record of what Warden set wasn't saved ({e})"));
    }

    if errors.is_empty() {
        // History (best-effort): originals come from the backup, which always holds
        // the true pre-Warden settings.
        let original = backup
            .iter()
            .map(|b| {
                let label = if b.alias.is_empty() { b.guid.as_str() } else { b.alias.as_str() };
                let mut servers = b.v4_static.clone();
                servers.extend(b.v6_static.iter().cloned());
                if servers.is_empty() {
                    format!("{label}: automatic (DHCP)")
                } else {
                    format!("{label}: {}", servers.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        let adapters_list = adapters
            .iter()
            .map(|a| a.alias.clone().unwrap_or_else(|| format!("#{}", a.if_index)))
            .collect::<Vec<_>>()
            .join(", ");
        crate::history::record_applied(
            crate::history::ChangeKind::Dns,
            "dns",
            "DNS servers",
            "Sets the DNS servers on active network adapters (Set-DnsClientServerAddress).",
            &original,
            &format!("{} (on {adapters_list})", all.join(", ")),
            true,
            true,
        );
        Ok(())
    } else {
        Err(format!("Failed to set DNS on: {}", errors.join("; ")))
    }
}

/// Restore DNS exactly as backed up (DHCP-assigned adapters go back to automatic).
pub fn restore_dns() -> Result<(), String> {
    let r = (|| -> Result<(), String> {
        // Warden's backup can't be read whole (damaged, missing, newer): every
        // restore stops with the reason, this one included.
        if let Some(reason) = crate::backup::restores_blocked() {
            return Err(reason);
        }
        if !util::is_admin() {
            return Err("Administrator rights required".into());
        }
        let backup = load_backup()?;
        let mut errors = Vec::new();
        // C3: adapters whose DNS was changed after Warden's change keep it.
        let mut kept: Vec<String> = Vec::new();
        // Older records' static servers that were not put back (see below).
        let mut not_reapplied: Vec<String> = Vec::new();
        for b in &backup {
            let label = if b.alias.is_empty() { b.guid.clone() } else { b.alias.clone() };
            // Re-validate everything read from disk before it goes near a script.
            let Some(guid) = normalize_guid(&b.guid) else {
                errors.push(format!("{label}: invalid adapter GUID in backup"));
                continue;
            };
            if let Some(w) = &b.written {
                match read_static_dns(&guid) {
                    Ok((c4, c6)) if changed_since_write(w, &c4, &c6) => {
                        kept.push(b.guid.clone());
                        continue;
                    }
                    Ok(_) => {}
                    Err(e) => {
                        errors.push(format!("{label}: {e}"));
                        continue;
                    }
                }
            }
            let (v4, v6) = if b.origin == Some(crate::backup::Origin::Older) {
                // A record saved by Warden 0.7 or earlier without what Warden
                // set: Warden 0.7.0 moved such records in from an older
                // version's per-user file, which any program could edit. Same
                // checks as the clean migration (pre07, item 7): only while
                // the adapter still uses one of Warden's presets, and only
                // back to automatic; its server lists are never applied, only
                // named for the user whatever happens to the adapter (review
                // F3). Records this version made are restored exactly, even
                // when what Warden set wasn't noted (review M2).
                let listed = crate::legacy::listed_servers(&b.v4_static, &b.v6_static);
                if !listed.is_empty() {
                    not_reapplied.push(format!("{label}: {}", listed.join(", ")));
                }
                match read_static_dns(&guid).map(|(c4, c6)| older_dns_plan(&c4, &c6)) {
                    Ok(OlderDnsPlan::ToAutomatic) => (Vec::new(), Vec::new()),
                    Ok(OlderDnsPlan::AlreadyAutomatic) => continue,
                    Ok(OlderDnsPlan::Changed) => {
                        kept.push(b.guid.clone());
                        continue;
                    }
                    Err(e) => {
                        errors.push(format!("{label}: {e}"));
                        continue;
                    }
                }
            } else {
                match (validate_list(&b.v4_static, false), validate_list(&b.v6_static, true)) {
                    (Ok(a), Ok(b)) => (a, b),
                    (Err(e), _) | (_, Err(e)) => {
                        errors.push(format!("{label}: {e}"));
                        continue;
                    }
                }
            };
            // Find the adapter's current index by GUID (indexes can change). If
            // it's gone, skip it: its saved index may now belong to another
            // adapter (audit C5). Reset both families to automatic first, then
            // re-apply any static lists, so a family that was automatic goes
            // back to automatic.
            let mut script = format!(
                "$ErrorActionPreference='Stop'; \
                 $a = Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue | Where-Object {{ $_.InterfaceGuid -eq '{guid}' }} | Select-Object -First 1; \
                 if (-not $a) {{ throw 'This adapter is no longer present, so its DNS was left alone.' }}; \
                 $idx = $a.ifIndex; \
                 Set-DnsClientServerAddress -InterfaceIndex $idx -ResetServerAddresses; "
            );
            let mut all = v4;
            all.extend(v6);
            if !all.is_empty() {
                script.push_str(&format!(
                    "Set-DnsClientServerAddress -InterfaceIndex $idx -ServerAddresses {}; ",
                    ps_array(&all)
                ));
            }
            if let Err(e) = util::powershell(&script) {
                errors.push(format!("{label}: {}", e.trim()));
            }
        }
        let _ = util::powershell("Clear-DnsClientCache");

        let kept_names: Vec<String> = backup
            .iter()
            .filter(|b| kept.contains(&b.guid))
            .map(|b| if b.alias.is_empty() { b.guid.clone() } else { b.alias.clone() })
            .collect();
        let kept_note = || {
            format!("DNS on {} was changed after Warden's change, so Warden left it as it is", kept_names.join(", "))
        };
        if !not_reapplied.is_empty() {
            crate::history::record_note(
                crate::history::ChangeKind::Dns,
                "dns",
                "DNS servers (record from an older version of Warden)",
                &format!(
                    "The older record listed these DNS servers, which Warden never puts back because the record \
                     can't be trusted: {}. If you used them, enter them again in Windows Settings.",
                    not_reapplied.join("; ")
                ),
            );
        }
        if errors.is_empty() {
            remove_backup().map_err(|e| format!("DNS restored, but could not delete backup: {e}"))?;
            if kept.is_empty() {
                Ok(())
            } else {
                Err(format!("{}; the other adapters were restored.", kept_note()))
            }
        } else {
            // The adapters kept as they are are the user's now: drop them from the backup.
            if !kept.is_empty() {
                let rest: Vec<DnsBackupEntry> = backup.iter().filter(|b| !kept.contains(&b.guid)).cloned().collect();
                let _ = save_backup(&rest);
            }
            let mut msg = format!("Some adapters could not be restored (backup kept): {}", errors.join("; "));
            if !kept.is_empty() {
                msg.push_str(&format!(". {}.", kept_note()));
            }
            Err(msg)
        }
    })();
    crate::history::record_restore(crate::history::ChangeKind::Dns, "dns", &r);
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_adapters_ipv4_dns_comes_before_its_ipv6() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let a = ipv4_first(vec![ip("2606:4700:4700::1111"), ip("1.1.1.1"), ip("fe80::1"), ip("1.0.0.1")]);
        assert_eq!(a, [ip("1.1.1.1"), ip("1.0.0.1"), ip("2606:4700:4700::1111"), ip("fe80::1")]);
        // Adapter by adapter: the second adapter's IPv4 stays after the first's IPv6.
        let mut all = a;
        all.extend(ipv4_first(vec![ip("2001:4860:4860::8888"), ip("8.8.8.8")]));
        assert_eq!(
            dedupe_in_order(all),
            ["1.1.1.1", "1.0.0.1", "2606:4700:4700::1111", "fe80::1", "8.8.8.8", "2001:4860:4860::8888"]
        );
        assert!(ipv4_first(Vec::new()).is_empty());
    }

    #[test]
    fn dns_changed_after_warden_is_detected_in_order() {
        let w = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let written = w(&["1.1.1.1", "1.0.0.1", "2606:4700:4700::1111"]);
        // Unchanged (IPv6 written in another form still counts as the same).
        assert!(!changed_since_write(&written, &w(&["1.1.1.1", "1.0.0.1"]), &w(&["2606:4700:4700:0::1111"])));
        // Another server, another order, or back to automatic: changed.
        assert!(changed_since_write(&written, &w(&["8.8.8.8", "1.0.0.1"]), &w(&["2606:4700:4700::1111"])));
        assert!(changed_since_write(&written, &w(&["1.0.0.1", "1.1.1.1"]), &w(&["2606:4700:4700::1111"])));
        assert!(changed_since_write(&written, &[], &[]));
        // Older backups have no record: the caller doesn't check (stored form).
        let old: DnsBackupEntry = serde_json::from_str(
            r#"{"if_index":7,"alias":"Ethernet","guid":"{00000000-0000-0000-0000-000000000001}","v4_static":[],"v6_static":[]}"#,
        )
        .unwrap();
        assert!(old.written.is_none());
        let s = serde_json::to_string(&old).unwrap();
        assert!(!s.contains("written"), "no field written for older readers: {s}");
    }

    #[test]
    fn query_encoding() {
        let q = build_query(0xABCD, "google.com").unwrap();
        assert_eq!(&q[..4], &[0xAB, 0xCD, 0x01, 0x00]);
        assert_eq!(&q[12..], b"\x06google\x03com\x00\x00\x01\x00\x01");
        assert!(build_query(1, "a..b").is_none());
    }

    #[test]
    fn validation() {
        assert!(validate_list(&["1.1.1.1".into(), "".into()], false).is_ok());
        assert!(validate_list(&["1.1.1.1'; rm x".into()], false).is_err());
        assert!(validate_list(&["2606:4700:4700::1111".into()], false).is_err());
        assert!(validate_list(&["1.1.1.1".into()], true).is_err());
        assert_eq!(parse_nameservers("1.1.1.1,8.8.8.8 9.9.9.9", false).len(), 3);
        assert_eq!(
            normalize_guid("{abcdef01-2345-6789-abcd-ef0123456789}").as_deref(),
            Some("{ABCDEF01-2345-6789-ABCD-EF0123456789}")
        );
        assert!(normalize_guid("{x'}").is_none());
    }

    #[test]
    fn candidates_dedupe_current() {
        let c = build_candidates(&["1.0.0.1".into(), "192.168.1.1".into(), "fe80::1".into()]);
        assert!(c.iter().any(|c| c.name == "Cloudflare" && c.is_current));
        assert!(c.iter().any(|c| c.name == "Current: 192.168.1.1" && c.is_current));
        assert_eq!(c.len(), resolvers().len() + 1);
    }

    /// Harmless live test: a handful of read-only DNS queries to public resolvers.
    /// `cargo test live_dns -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_dns() {
        println!("current_dns = {:?}", current_dns());
        let mut rng = Rng::new();
        for server in ["1.1.1.1", "8.8.8.8"] {
            let s = UdpSocket::bind("0.0.0.0:0").unwrap();
            s.connect((server, 53)).unwrap();
            let cached = dns_query(&s, "google.com", &mut rng);
            let nx = dns_query(&s, &format!("{}.com", rng.label(12)), &mut rng);
            println!("{server}: cached={cached:?} uncached/nxdomain={nx:?}");
            assert!(cached.is_some() && nx.is_some());
        }
    }

    #[test]
    fn dns_list_keeps_order_and_drops_repeats() {
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let got = dedupe_in_order([ip("192.168.1.1"), ip("1.1.1.1"), ip("192.168.1.1"), ip("2606:4700:4700:0::1111")]);
        assert_eq!(got, ["192.168.1.1", "1.1.1.1", "2606:4700:4700::1111"]);
        assert!(dedupe_in_order([]).is_empty());
    }

    /// Parity (read-only): the PowerShell read this replaced, kept here only to
    /// compare, against the in-process read on this PC. Same servers, same order.
    /// `cargo test current_dns_matches_old_powershell -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn current_dns_matches_old_powershell() {
        const OLD_SCRIPT: &str =
            "Get-NetIPConfiguration | Where-Object { $_.IPv4DefaultGateway -and $_.NetAdapter.Status -eq 'Up' } \
             | ForEach-Object { $_.DNSServer } | ForEach-Object { $_.ServerAddresses }";
        fn old_parse(out: &str) -> Vec<String> {
            let mut seen = HashSet::new();
            out.lines()
                .filter_map(|l| l.trim().parse::<IpAddr>().ok())
                .map(|ip| ip.to_string())
                .filter(|s| seen.insert(s.clone()))
                .collect()
        }
        let old = util::powershell_timeout(OLD_SCRIPT, Duration::from_secs(30)).map(|o| old_parse(&o));
        let new = read_current_dns();
        println!("old (PowerShell) = {old:?}");
        println!("new (in-process) = {new:?}");
        assert_eq!(new.unwrap(), old.unwrap());
    }

    // ---- Benchmark lifecycle (deterministic: fake queries, no network) ----

    fn fake_env(
        current: Result<Vec<String>, String>,
        q: impl Fn(Ipv4Addr, &str) -> Option<f64> + Send + Sync + 'static,
        deadline: Duration,
    ) -> BenchEnv {
        let q = Arc::new(q);
        BenchEnv {
            current_dns: Box::new(move || current),
            make_query: Arc::new(move |ip: Ipv4Addr| -> QueryFn {
                let q = Arc::clone(&q);
                Box::new(move |name: &str, _rng: &mut Rng| q(ip, name))
            }),
            deadline,
        }
    }

    fn wait_finished(p: &Mutex<BenchProgress>, limit: Duration) -> bool {
        let t = Instant::now();
        while t.elapsed() < limit {
            if lock(p).finished {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn bench_completes_and_counts_every_lookup() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        assert!(start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), |_, _| Some(5.0), Duration::from_secs(10))));
        assert!(wait_finished(&p, Duration::from_secs(10)), "never finished");
        let p = lock(&p);
        assert!(!p.running && p.finished && !p.cancelled);
        assert!(p.total > 0 && p.done == p.total, "{}/{}", p.done, p.total);
        assert_eq!(p.results.len(), resolvers().len());
        assert!(p.error.is_none(), "{:?}", p.error);
        assert_eq!(p.phase, BenchPhase::Done);
    }

    #[test]
    fn a_second_start_while_running_is_refused_not_stuck() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        let slow = |_: Ipv4Addr, _: &str| {
            std::thread::sleep(Duration::from_millis(20));
            Some(5.0)
        };
        assert!(start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), slow, Duration::from_secs(20))));
        assert!(!start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), slow, Duration::from_secs(20))));
        cancel_benchmark(&p);
        assert!(wait_finished(&p, Duration::from_secs(10)));
    }

    #[test]
    fn every_resolver_failing_is_reported_as_an_error() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), |_, _| None, Duration::from_secs(10)));
        assert!(wait_finished(&p, Duration::from_secs(10)));
        let p = lock(&p);
        assert!(!p.running);
        assert!(p.error.as_deref().unwrap_or("").starts_with("No DNS server responded"), "{:?}", p.error);
        assert!(p.results.iter().all(|r| !r.score.is_finite()));
    }

    #[test]
    fn unreadable_current_dns_still_benchmarks_and_says_so() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        start_with(Arc::clone(&p), || {}, fake_env(Err("timed out".into()), |_, _| Some(9.0), Duration::from_secs(10)));
        assert!(wait_finished(&p, Duration::from_secs(10)));
        let p = lock(&p);
        assert!(p.error.is_none());
        assert!(p.note.as_deref().unwrap_or("").contains("timed out"));
        assert_eq!(p.results.len(), resolvers().len());
    }

    #[test]
    fn cancel_ends_the_run_and_old_workers_cannot_touch_the_next_run() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        let slow = |_: Ipv4Addr, _: &str| {
            std::thread::sleep(Duration::from_millis(30));
            Some(5.0)
        };
        start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), slow, Duration::from_secs(30)));
        std::thread::sleep(Duration::from_millis(80));
        cancel_benchmark(&p);
        assert!(wait_finished(&p, Duration::from_secs(5)), "cancel must end the run promptly");
        {
            let g = lock(&p);
            assert!(g.cancelled && !g.running && g.error.is_none());
            assert!(g.results.is_empty(), "partial results are discarded");
        }
        // New run with a very slow first phase: the old workers are still
        // finishing their in-flight queries meanwhile; they must not tick it.
        let gate = Arc::new(Mutex::new(()));
        let held = lock(&gate);
        let g2 = Arc::clone(&gate);
        let env = BenchEnv {
            current_dns: Box::new(move || {
                drop(lock(&g2));
                Ok(vec![])
            }),
            ..fake_env(Ok(vec![]), |_, _| Some(1.0), Duration::from_secs(10))
        };
        assert!(start_with(Arc::clone(&p), || {}, env));
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(lock(&p).done, 0, "a cancelled run's workers counted towards the new run");
        drop(held);
        assert!(wait_finished(&p, Duration::from_secs(10)));
        let g = lock(&p);
        assert_eq!(g.done, g.total);
        assert_eq!(g.results.len(), resolvers().len());
    }

    #[test]
    fn a_panicking_resolver_test_is_reported_and_the_rest_are_ranked() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        let q = |ip: Ipv4Addr, _: &str| {
            if ip == Ipv4Addr::new(1, 1, 1, 1) {
                panic!("boom");
            }
            Some(5.0)
        };
        start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), q, Duration::from_secs(10)));
        assert!(wait_finished(&p, Duration::from_secs(10)));
        let g = lock(&p);
        assert!(!g.running);
        assert_eq!(g.results.len(), resolvers().len() - 1);
        assert!(
            g.error.as_deref().unwrap_or("").contains("Cloudflare: the test stopped unexpectedly"),
            "{:?}",
            g.error
        );
    }

    #[test]
    fn a_hung_resolver_cannot_keep_the_run_going_past_its_deadline() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        let q = |ip: Ipv4Addr, _: &str| {
            if ip == Ipv4Addr::new(8, 8, 8, 8) {
                std::thread::sleep(Duration::from_millis(400));
            }
            Some(5.0)
        };
        let t = Instant::now();
        start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), q, Duration::from_millis(500)));
        assert!(wait_finished(&p, Duration::from_secs(5)));
        assert!(t.elapsed() < Duration::from_secs(2), "deadline not enforced: {:?}", t.elapsed());
        let g = lock(&p);
        assert!(!g.running);
        assert!(g.error.as_deref().unwrap_or("").contains("didn't finish"), "{:?}", g.error);
        assert!(!g.results.iter().any(|r| r.primary == "8.8.8.8"));
    }

    /// Full benchmark run (only sends DNS queries). `cargo test live_bench -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_bench() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        start_benchmark(Arc::clone(&p), || {});
        let t = Instant::now();
        while !lock(&p).finished && t.elapsed() < Duration::from_secs(60) {
            std::thread::sleep(Duration::from_millis(200));
        }
        let p = lock(&p);
        println!("done {}/{} err={:?}", p.done, p.total, p.error);
        for r in &p.results {
            println!(
                "{:<24} {:>15} cached={:?} uncached={:?} jit={:.1} loss={:.0}% score={:.1} cur={}",
                r.name,
                r.primary,
                r.cached_ms.map(|v| v.round()),
                r.uncached_ms.map(|v| v.round()),
                r.jitter_ms,
                r.loss_pct,
                r.score,
                r.is_current
            );
        }
        assert!(p.finished && !p.running);
    }
}

#[cfg(test)]
mod protected_store_tests {
    //! DNS backup location (A1), on throwaway folders only.
    use super::*;

    fn entry(alias: &str) -> DnsBackupEntry {
        DnsBackupEntry {
            if_index: 7,
            alias: alias.into(),
            guid: "{00000000-0000-0000-0000-000000000001}".into(),
            v4_static: vec!["192.168.1.1".into()],
            v6_static: vec![],
            written: None,
            origin: None,
        }
    }

    /// DNS restore (the Network page, and History's undo through it) while
    /// the protected machine backup is damaged: refused with the reason before
    /// any adapter is read or changed; the DNS backup and the damaged file stay.
    #[test]
    fn dns_restore_refuses_while_the_machine_backup_is_damaged() {
        let _d = util::scratch_data_dir("dns-restore-damaged");
        save_backup(&[entry("Ethernet")]).unwrap();
        let path = crate::backup::machine_file_path();
        let cut = r#"{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root"#;
        std::fs::write(&path, cut).unwrap();
        let dns_before = std::fs::read(crate::protected::store_dir().join(DNS_FILE)).unwrap();
        let e = restore_dns().unwrap_err();
        assert!(e.contains("damaged"), "{e}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cut);
        assert_eq!(std::fs::read(crate::protected::store_dir().join(DNS_FILE)).unwrap(), dns_before, "DNS backup kept");
    }

    /// Review M2: a record saved before 0.8.0 without what Warden set is
    /// classified as older (checked like the migration); a record this
    /// version made keeps its origin even when what Warden set wasn't noted,
    /// so Restore puts its servers back exactly.
    #[test]
    fn dns_records_carry_their_origin() {
        use crate::backup::Origin;
        let _d = util::scratch_data_dir("dns-origin");
        let mut noted = entry("Wi-Fi");
        noted.guid = "{00000000-0000-0000-0000-000000000002}".into();
        noted.written = Some(vec!["1.1.1.1".into()]);
        save_backup(&[entry("Ethernet"), noted]).unwrap();
        let b = load_backup().unwrap();
        assert_eq!(b[0].origin, Some(Origin::Older), "no origin, no written: saved before 0.8.0");
        assert_eq!(b[1].origin, Some(Origin::Current));
        let mut mine = entry("Ethernet");
        mine.origin = Some(Origin::Current);
        save_backup(&[mine]).unwrap();
        let raw = std::fs::read_to_string(crate::protected::store_dir().join(DNS_FILE)).unwrap();
        assert!(raw.contains("\"origin\": \"current\""), "{raw}");
        assert_eq!(load_backup().unwrap()[0].origin, Some(Origin::Current), "never mistaken for an older record");
        assert_eq!(backup_guids(), vec!["{00000000-0000-0000-0000-000000000001}".to_string()]);
    }

    /// Warden 0.6's per-user copy is never used for a restore, not even before
    /// the store exists; setting the store up sets it aside for the clean
    /// migration (`crate::legacy`) and never moves it in.
    #[test]
    fn a_06_copy_is_never_used_and_is_set_aside() {
        let _d = util::scratch_data_dir("a1-dns-move");
        assert!(!has_dns_backup());
        std::fs::write(legacy_backup_path(), serde_json::to_string(&vec![entry("Ethernet")]).unwrap()).unwrap();
        assert!(!has_dns_backup());
        assert_eq!(load_backup().unwrap_err(), "No DNS backup");

        let mut mine = entry("Wi-Fi");
        mine.guid = "{00000000-0000-0000-0000-000000000002}".into();
        save_backup(&[mine]).unwrap();
        assert!(!legacy_backup_path().exists(), "set aside");
        let aside = std::fs::read_to_string(util::data_dir().join(crate::legacy::LEGACY_FILE)).unwrap();
        assert!(aside.contains("Ethernet"), "{aside}");
        let now = load_backup().unwrap();
        assert_eq!(now.len(), 1);
        assert_eq!(now[0].alias, "Wi-Fi", "nothing of the 0.6 copy reached the protected store");
    }

    #[test]
    fn a_planted_per_user_copy_never_overrides_the_protected_one() {
        let _d = util::scratch_data_dir("a1-dns-planted");
        save_backup(&[entry("Ethernet")]).unwrap();
        let mut planted = entry("Ethernet");
        planted.v4_static = vec!["203.0.113.66".into()];
        std::fs::write(legacy_backup_path(), serde_json::to_string(&vec![planted]).unwrap()).unwrap();
        assert_eq!(load_backup().unwrap()[0].v4_static, vec!["192.168.1.1".to_string()]);
        // Removing after a restore deletes the protected copy only; the
        // planted file is left for the user to see.
        remove_backup().unwrap();
        assert!(legacy_backup_path().exists());
        assert!(!crate::protected::store_dir().join(DNS_FILE).exists());
    }

    #[test]
    fn a_damaged_backup_is_reported_and_kept() {
        let _d = util::scratch_data_dir("a1-dns-damaged");
        crate::protected::initialize(&[(DNS_FILE, b"[{\"if_index\": 7, \"ali".to_vec())]).unwrap();
        let e = load_backup().unwrap_err();
        assert!(e.contains("damaged"), "{e}");
        assert!(crate::protected::store_dir().join(DNS_FILE).exists());
    }
}

#[cfg(test)]
mod store_fallback_tests {
    //! The fallback closed in A1 verification: once the protected store
    //! exists, a per-user dns_backup.json is never used, even when the store
    //! holds no DNS backup of its own (which is the normal state after a DNS
    //! restore, or before any DNS change).
    use super::*;

    fn planted() -> String {
        let e = DnsBackupEntry {
            if_index: 7,
            alias: "Ethernet".into(),
            guid: "{00000000-0000-0000-0000-000000000001}".into(),
            v4_static: vec!["203.0.113.66".into()],
            v6_static: vec![],
            written: None,
            origin: None,
        };
        serde_json::to_string(&vec![e]).unwrap()
    }

    #[test]
    fn a_per_user_copy_planted_after_setup_is_never_used() {
        let _d = util::scratch_data_dir("a1-dns-fallback");
        crate::backup::ensure_store().unwrap();
        std::fs::write(legacy_backup_path(), planted()).unwrap();
        assert!(!has_dns_backup(), "nothing to restore");
        assert_eq!(load_backup().unwrap_err(), "No DNS backup");
        assert_eq!(ignored_legacy_backup(), Some(legacy_backup_path()), "History points it out");
        assert!(legacy_backup_path().exists(), "left where it is, never deleted");
    }

    /// Elevated, a 0.6 copy is set aside only if it's an ordinary file: a hard
    /// link (which could name a file the user can't otherwise read) stops
    /// setup with nothing changed.
    #[test]
    fn setup_refuses_a_linked_per_user_copy() {
        let _d = util::scratch_data_dir("a1-dns-link");
        let elsewhere = util::data_dir().join("elsewhere.json");
        std::fs::write(&elsewhere, planted()).unwrap();
        std::fs::hard_link(&elsewhere, legacy_backup_path()).unwrap();
        crate::safe_fs::set_test_strict(Some(true));
        let r = crate::backup::ensure_store();
        crate::safe_fs::set_test_strict(None);
        assert!(r.is_err());
        assert_eq!(crate::protected::store_state(), Ok(false), "no store was set up");
        assert!(legacy_backup_path().exists() && elsewhere.exists());
    }

    /// A damaged 0.6 copy is left where it is, untouched (it may hold the only
    /// originals); it is never used, so setup goes ahead.
    #[test]
    fn a_damaged_per_user_copy_is_left_alone() {
        let _d = util::scratch_data_dir("a1-dns-damaged-legacy");
        std::fs::write(legacy_backup_path(), "[{ broken").unwrap();
        crate::backup::ensure_store().unwrap();
        assert_eq!(std::fs::read_to_string(legacy_backup_path()).unwrap(), "[{ broken");
        assert!(!util::data_dir().join(crate::legacy::LEGACY_FILE).exists());
        assert!(!has_dns_backup());
    }
}
