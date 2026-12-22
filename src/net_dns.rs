//! DNS resolver benchmark (raw DNS over UDP) and safe, reversible DNS switching.

use std::collections::HashSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::util::{self, lock};

#[derive(Clone, Debug)]
pub struct Resolver {
    pub name: &'static str,
    pub v4: [&'static str; 2],
    pub v6: [&'static str; 2],
    /// What it blocks on purpose ("" for none), said before switching to it.
    pub blocks: &'static str,
}

/// What Warden's DNS choice `name` blocks on purpose, if anything.
pub fn blocks(name: &str) -> Option<&'static str> {
    resolvers().iter().find(|r| r.name == name).map(|r| r.blocks).filter(|b| !b.is_empty())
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

/// Pure: is this benchmarked server the one in use now? `current`: the
/// addresses Windows uses now, in lower case. The benchmark's own mark is from
/// when it ran, so it only counts when the current ones aren't known.
pub fn in_use(r: &DnsResult, current: &[String]) -> bool {
    if current.is_empty() {
        return r.is_current;
    }
    let same = |a: &String| !a.is_empty() && current.contains(&a.to_ascii_lowercase());
    same(&r.primary) || r.v4.iter().chain(&r.v6).any(same)
}

/// Is this one of the servers Warden can switch to?
pub fn is_preset(name: &str) -> bool {
    resolvers().iter().any(|r| r.name == name)
}

/// What the benchmark calls a server that isn't one of Warden's choices.
const CURRENT_PREFIX: &str = "Current: ";

/// Pure: the name to show: a server that is no longer in use isn't "Current".
pub fn shown_name(r: &DnsResult, in_use: bool) -> &str {
    r.name.strip_prefix(CURRENT_PREFIX).filter(|_| !in_use).unwrap_or(&r.name)
}

/// Pure: is this server the first one on every adapter Warden would change
/// (so switching to it does nothing)?
pub fn set_everywhere(r: &DnsResult, adapters: &[DnsAdapter]) -> bool {
    let mut own = adapters.iter().filter(|a| !a.tunnel).peekable();
    own.peek().is_some() && own.all(|a| a.servers.first() == Some(&r.primary))
}

/// Pure: is `score` worse than the `best` one by enough to matter? One run
/// varies by a few points.
pub fn clearly_slower(score: f64, best: f64) -> bool {
    !score.is_finite() || (score - best > 10.0 && score > best * 1.3)
}

/// Pure: how many of the results (best first) are about as fast as the best.
pub fn about_equal(sorted: &[DnsResult]) -> usize {
    let Some(best) = sorted.first().map(|r| r.score) else { return 0 };
    sorted.iter().take_while(|r| !clearly_slower(r.score, best)).count()
}

/// Pure: the adapters' names, for a sentence.
pub fn names<'a>(adapters: impl IntoIterator<Item = &'a DnsAdapter>) -> String {
    adapters.into_iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// Pure: what the question before a switch says about connected VPNs.
pub fn tunnel_note(adapters: &[DnsAdapter]) -> Option<String> {
    let tunnels = names(adapters.iter().filter(|a| a.tunnel));
    if tunnels.is_empty() {
        return None;
    }
    if adapters.iter().all(|a| a.tunnel) {
        return Some(format!(
            "Only a VPN or dial-up connection is active ({tunnels}), and Warden leaves its DNS alone. Disconnect it \
             first."
        ));
    }
    Some(format!(
        "VPN and dial-up connections keep their own DNS ({tunnels}). While one is connected, Windows may not use the \
         new servers."
    ))
}

/// Pure: what may stop working when the servers in use now are replaced. None
/// when they are all Warden's choices (or not known).
pub fn replaced_note(adapters: &[DnsAdapter]) -> Option<String> {
    let known: Vec<&str> = resolvers().iter().flat_map(|r| r.v4.into_iter().chain(r.v6)).collect();
    let (mut router, mut local, mut public) = (None, None, None);
    for a in adapters.iter().filter(|a| !a.tunnel) {
        // The IPv6 servers usually belong to the same router or provider.
        let has_v4 = a.servers.iter().any(|s| !s.contains(':'));
        for s in a.servers.iter().filter(|s| (!has_v4 || !s.contains(':')) && !known.contains(&s.as_str())) {
            let Ok(ip) = s.parse::<IpAddr>() else { continue };
            let kind = match ip {
                _ if a.routers.contains(s) => &mut router,
                IpAddr::V4(v4) if is_local(v4) => &mut local,
                IpAddr::V4(_) => &mut public,
                // fe80, fec0 and fc00::/7: the router, as a rule.
                IpAddr::V6(v6) if v6.segments()[0] >= 0xfc00 => &mut router,
                IpAddr::V6(_) => &mut public,
            };
            kind.get_or_insert(s.as_str());
        }
    }
    if let Some(s) = local {
        return Some(format!(
            "You now use a DNS server on this PC or your network ({s}). What it provides may stop working: ad \
             blocking, parental controls, names of home devices or a company network."
        ));
    }
    if let Some(s) = public {
        return Some(format!("You now use {s}. If it blocks ads or filters sites for you, that stops."));
    }
    router.map(|s| {
        format!(
            "Your router ({s}) answers DNS now. Names of home devices and site filters set on the router may stop \
             working."
        )
    })
}

/// A private, loopback, link-local or shared (100.64.0.0/10) address.
fn is_local(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    ip.is_private() || ip.is_loopback() || ip.is_link_local() || (a == 100 && b & 0xc0 == 64)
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
            blocks: "",
        },
        Resolver {
            name: "Google",
            v4: ["8.8.8.8", "8.8.4.4"],
            v6: ["2001:4860:4860::8888", "2001:4860:4860::8844"],
            blocks: "",
        },
        Resolver {
            name: "Quad9",
            v4: ["9.9.9.9", "149.112.112.112"],
            v6: ["2620:fe::fe", "2620:fe::9"],
            blocks: "known malware sites",
        },
        Resolver {
            name: "OpenDNS",
            v4: ["208.67.222.222", "208.67.220.220"],
            v6: ["2620:119:35::35", "2620:119:53::53"],
            blocks: "",
        },
        Resolver {
            name: "AdGuard",
            v4: ["94.140.14.14", "94.140.15.15"],
            v6: ["2a10:50c0::ad1:ff", "2a10:50c0::ad2:ff"],
            blocks: "ads and trackers",
        },
        Resolver {
            name: "Control D",
            v4: ["76.76.2.0", "76.76.10.0"],
            v6: ["2606:1a40::", "2606:1a40:1::"],
            blocks: "",
        },
        Resolver { name: "DNS.SB", v4: ["185.222.222.222", "45.11.45.11"], v6: ["2a09::", "2a11::"], blocks: "" },
        Resolver {
            name: "CleanBrowsing Security",
            v4: ["185.228.168.9", "185.228.169.9"],
            v6: ["2a0d:2a00:1::2", "2a0d:2a00:2::2"],
            blocks: "known malware sites",
        },
        Resolver {
            name: "Comodo Secure",
            v4: ["8.26.56.26", "8.20.247.20"],
            v6: ["", ""],
            blocks: "known malware sites",
        },
    ]
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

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

/// The median change from one answer to the next, so one slow answer doesn't
/// decide it.
fn typical_change(v: &[f64]) -> f64 {
    let d: Vec<f64> = v.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    crate::util::median(&d).unwrap_or(0.0)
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
/// Lookups per resolver that are asked again before they count as lost: one lost
/// packet says little. More would only make a dead server take longer.
const RETRIES: usize = 1;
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

/// Each resolver needs at most (QUERIES_PER_RESOLVER + RETRIES) x DNS_TIMEOUT (18 s); a
/// little slack on top, and the run can never exceed this.
const RUN_DEADLINE: Duration = Duration::from_secs(30);

impl BenchEnv {
    fn real() -> Self {
        BenchEnv {
            current_dns: Box::new(|| dns_adapters().map(|a| servers_of(&a))),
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

/// After a switch to Warden's DNS choice `name`: is it in use, and does it
/// answer? Blocking, a few seconds at most.
pub fn check_switch(name: &str) -> (bool, String) {
    let mut other = Vec::new();
    // Windows may take a moment to list the new servers.
    for i in 0..10 {
        if i > 0 {
            std::thread::sleep(Duration::from_millis(300));
        }
        other = not_switched(name, dns_adapters().unwrap_or_default());
        if other.is_empty() {
            break;
        }
    }
    switch_result(name, &other, preset_answers(name))
}

/// Pure: the adapters Windows doesn't report with the servers of `name`. Only
/// IPv4 is compared: an adapter can have IPv6 turned off.
fn not_switched(name: &str, adapters: Vec<DnsAdapter>) -> Vec<DnsAdapter> {
    let Some(r) = resolvers().into_iter().find(|r| r.name == name) else { return Vec::new() };
    let same = |a: &DnsAdapter| a.servers.iter().filter(|s| !s.contains(':')).eq(r.v4.iter().filter(|s| !s.is_empty()));
    adapters.into_iter().filter(|a| !a.tunnel && !same(a)).collect()
}

/// Pure: what to say after a switch that Windows accepted.
fn switch_result(name: &str, other: &[DnsAdapter], answers: bool) -> (bool, String) {
    if !other.is_empty() {
        return (
            false,
            format!(
                "DNS set to {name}, but Windows still reports other servers on {} ({}). Another program or \
                 a policy may be setting them.",
                names(other),
                if servers_of(other).is_empty() { "none".into() } else { servers_of(other).join(", ") }
            ),
        );
    }
    if !answers {
        return (
            false,
            format!(
                "DNS set to {name}, but it didn't answer a test lookup; this network may block it. If websites don't \
                 load, use Restore original DNS."
            ),
        );
    }
    (true, format!("DNS set to {name}"))
}

/// Does Warden's DNS choice `name` answer from this network? Asked once after
/// switching to it (blocking, a few seconds at most).
fn preset_answers(name: &str) -> bool {
    let Some(ip) = resolvers().iter().find(|r| r.name == name).and_then(|r| r.v4[0].parse().ok()) else {
        return false;
    };
    let mut query = (BenchEnv::real().make_query)(ip);
    let mut rng = Rng::new();
    CACHED_DOMAINS.iter().take(3).any(|d| query(d, &mut rng).is_some())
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
    let mut retries = RETRIES;
    let mut run = |name: &str, rng: &mut Rng| -> Result<Option<f64>, ()> {
        let mut r = query(name, rng);
        if r.is_none() && retries > 0 && !cancelled(progress, run_id) {
            retries -= 1;
            r = query(name, rng);
        }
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

    let cached_ms = crate::util::median(&cached);
    let uncached_ms = crate::util::median(&uncached);
    // Jitter over the cached series: uncached lookups vary with authoritative-server
    // distance, which would swamp the network jitter we want to show.
    let jitter_ms = typical_change(&cached);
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
                name: format!("{CURRENT_PREFIX}{ip_s}"),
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
        // Only the servers that happened to finish first: not a ranking.
        p.results.clear();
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
                "Not ranked, because the test didn't finish within {} s: {}.",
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

/// An adapter in use and its DNS servers.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DnsAdapter {
    pub if_index: u32,
    pub guid: String,
    pub name: String,
    /// A VPN, tunnel or dial-up connection: Warden never changes its DNS.
    pub tunnel: bool,
    /// Has an IPv4 default route. Only a VPN that takes part of the traffic is
    /// listed without one.
    pub routed: bool,
    /// IPv4 gateways.
    pub routers: Vec<String>,
    /// IPv4 before IPv6, the first is the primary.
    pub servers: Vec<String>,
}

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
#[cfg(any(test, feature = "e2e-window"))]
pub fn current_dns() -> Vec<String> {
    servers_of(&dns_adapters().unwrap_or_default())
}

/// Pure: the servers of the adapters with a default route, each once.
pub fn servers_of(adapters: &[DnsAdapter]) -> Vec<String> {
    let mut seen = HashSet::new();
    adapters.iter().filter(|a| a.routed).flat_map(|a| &a.servers).filter(|s| seen.insert(s.as_str())).cloned().collect()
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

/// A NUL-terminated UTF-16 string.
///
/// # Safety
/// `p` must point at one.
unsafe fn u16_text(p: *const u16) -> String {
    let len = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
}

/// Every adapter that is up and has an IPv4 default route, in adapter order,
/// and connected VPNs that have DNS servers of their own.
/// A VPN's route often has no gateway address, so the route table counts too.
/// Read in-process with `GetAdaptersAddresses` (no PowerShell; it returns at
/// once, so no timeout is needed). Like Windows' own DNS client list, an IPv6
/// adapter with no server set may show the `fec0:0:0:ffff::1`-`3` placeholders.
pub fn dns_adapters() -> Result<Vec<DnsAdapter>, String> {
    use windows_sys::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, ERROR_NO_DATA, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_INCLUDE_GATEWAYS, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST,
        IP_ADAPTER_ADDRESSES_LH,
    };
    use windows_sys::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows_sys::Win32::Networking::WinSock::AF_UNSPEC;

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

    let routed = crate::net_adapters::v4_default_route_indexes();
    let mut out = Vec::new();
    // SAFETY: on success the buffer holds a linked list of adapters whose
    // pointers all point inside it; `buf` outlives the walk.
    unsafe {
        let mut a = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !a.is_null() {
            let ad = &*a;
            let if_index = ad.Anonymous1.Anonymous.IfIndex;
            let mut routers = Vec::new();
            let mut g = ad.FirstGatewayAddress;
            while !g.is_null() {
                routers.extend(socket_ip(&(*g).Address).filter(IpAddr::is_ipv4).map(|ip| ip.to_string()));
                g = (*g).Next;
            }
            let text = |p: *const u16| if p.is_null() { String::new() } else { u16_text(p) };
            let (name, description) = (text(ad.FriendlyName), text(ad.Description));
            let tunnel = crate::net_adapters::is_tunnel(ad.IfType, &name, &description);
            let has_route = !routers.is_empty() || routed.contains(&if_index);
            if ad.OperStatus == IfOperStatusUp && (has_route || tunnel) {
                let mut this = Vec::new();
                let mut d = ad.FirstDnsServerAddress;
                while !d.is_null() {
                    if let Some(ip) = socket_ip(&(*d).Address) {
                        this.push(ip);
                    }
                    d = (*d).Next;
                }
                let guid = if ad.AdapterName.is_null() {
                    String::new()
                } else {
                    std::ffi::CStr::from_ptr(ad.AdapterName as *const _).to_string_lossy().into_owned()
                };
                let servers = dedupe_in_order(ipv4_first(this));
                if has_route || servers.iter().any(|s| !s.contains(':')) {
                    out.push(DnsAdapter { if_index, guid, name, tunnel, routed: has_route, routers, servers });
                }
            }
            a = ad.Next;
        }
    }
    Ok(out)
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
    /// Going back to automatic was started (by a restore, or by a switch to
    /// servers without IPv6; saved before its first step) and hasn't finished:
    /// it may have been stopped on automatic DNS.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    restoring: bool,
    /// The servers a switch was about to set, saved before its first step and
    /// cleared once Windows' answer is recorded. Still there later: Warden or
    /// the PC stopped in between, and they may be in use.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<Vec<String>>,
}

/// Pure (tested): are these the servers a restore of `b` that stopped half-way
/// leaves behind (each family on automatic, or already put back)?
fn half_restored(b: &DnsBackupEntry, v4: &[String], v6: &[String]) -> bool {
    let done = |now: &[String], original: &[String]| now.is_empty() || !changed_since_write(original, now, &[]);
    b.restoring && done(v4, &b.v4_static) && done(v6, &b.v6_static)
}

/// Pure (tested): were the adapter's static servers changed since Warden set
/// `written`? Compared in order (the first server is the primary). An
/// adapter with IPv6 turned off has no IPv6 servers, whatever Warden set:
/// then only the IPv4 ones are compared.
fn changed_since_write(written: &[String], v4: &[String], v6: &[String]) -> bool {
    let canon = |s: &String| s.trim().parse::<IpAddr>().map(|ip| ip.to_string()).unwrap_or_else(|_| s.clone());
    let now: Vec<String> = v4.iter().chain(v6).map(canon).collect();
    let mut then: Vec<String> = written.iter().map(canon).collect();
    if v6.is_empty() && !v4.is_empty() {
        then.retain(|s| !s.contains(':'));
    }
    now != then
}

/// Does Windows still keep settings for this adapter? None if that can't be
/// read. A key that is gone went with the adapter: there is nothing to restore.
fn adapter_settings_exist(guid: &str) -> Option<bool> {
    let path = format!(r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{guid}");
    match winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(path) {
        Ok(_) => Some(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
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

/// Pure: the adapters a switch changes. VPN and dial-up connections keep the
/// DNS their own program set: replacing it can stop name lookups or send them
/// outside the VPN.
fn to_change(all: Vec<DnsAdapter>) -> Result<Vec<DnsAdapter>, String> {
    let (tunnels, own): (Vec<_>, Vec<_>) = all.into_iter().partition(|a| a.tunnel);
    match (own.is_empty(), tunnels.first()) {
        (false, _) => Ok(own),
        (true, Some(t)) => Err(format!(
            "The only active connection ({}) is a VPN or dial-up connection, and Warden leaves the DNS of those \
             alone. Nothing was changed",
            t.name
        )),
        (true, None) => Err("No active network adapter found (needs to be up with a default gateway)".into()),
    }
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

/// Pure (tested): are an adapter's static servers Warden's presets? Each of
/// IPv4 and IPv6 is one preset's list, in order, or empty, but not both empty.
/// They can be two different presets': Warden 0.9.0 and earlier left the IPv6
/// servers in place when switching to one without them, and a switch can stop
/// between the two. Used for records that don't say what Warden set.
pub(crate) fn is_warden_preset(v4: &[String], v6: &[String]) -> bool {
    let canon = |s: &String| s.trim().parse::<IpAddr>().map(|ip| ip.to_string()).ok();
    let now4: Vec<Option<String>> = v4.iter().map(canon).collect();
    let now6: Vec<Option<String>> = v6.iter().map(canon).collect();
    let list = |a: [&str; 2]| -> Vec<Option<String>> {
        a.iter().filter(|s| !s.is_empty()).map(|s| canon(&s.to_string())).collect()
    };
    if now4.iter().chain(&now6).any(Option::is_none) || (now4.is_empty() && now6.is_empty()) {
        return false;
    }
    (now4.is_empty() || resolvers().iter().any(|r| now4 == list(r.v4)))
        && (now6.is_empty() || resolvers().iter().any(|r| now6 == list(r.v6)))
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

/// An adapter's static servers (IPv4, IPv6); both empty: automatic.
type Servers = (Vec<String>, Vec<String>);

/// Pure: the same servers in the same order, however they are written.
fn same_list(a: &[String], b: &[String]) -> bool {
    let canon = |s: &String| s.trim().parse::<IpAddr>().map(|ip| ip.to_string()).unwrap_or_else(|_| s.clone());
    a.iter().map(canon).eq(b.iter().map(canon))
}

fn flat((v4, v6): &Servers) -> Vec<String> {
    v4.iter().chain(v6).cloned().collect()
}

/// Pure (tested): does the adapter have its original servers?
fn is_original(b: &DnsBackupEntry, (v4, v6): &Servers) -> bool {
    same_list(v4, &b.v4_static) && same_list(v6, &b.v6_static)
}

/// Pure (tested): did Warden leave the adapter with these servers? False: the
/// user or another program chose them since, and they are kept.
fn set_by_warden(b: &DnsBackupEntry, now: &Servers) -> bool {
    let (v4, v6) = now;
    let is = |w: &Option<Vec<String>>| w.as_ref().is_some_and(|w| !changed_since_write(w, v4, v6));
    if is(&b.written) || is(&b.pending) || half_restored(b, v4, v6) {
        return true;
    }
    let family = |w: &Option<Vec<String>>, v6: bool| -> Option<Vec<String>> {
        w.as_ref().map(|w| w.iter().filter(|s| s.contains(':') == v6).cloned().collect())
    };
    if b.pending.is_some() || b.restoring {
        // A switch or restore that was cut off: each family may be at another step.
        let step = |now: &[String], original: &[String], v6: bool| {
            same_list(now, original)
                || [&b.written, &b.pending].into_iter().any(|w| family(w, v6).is_some_and(|w| same_list(now, &w)))
        };
        let on_the_way = (step(v4, &b.v4_static, false) || (b.restoring && v4.is_empty()))
            && (step(v6, &b.v6_static, true) || v6.is_empty());
        if on_the_way || b.pending.is_some() {
            return on_the_way;
        }
    }
    match &b.written {
        // Warden 0.9.0 left the IPv6 servers as they were when it switched to
        // servers without IPv6 ones: the original ones or an earlier preset's.
        Some(w) => {
            let preset = resolvers().iter().any(|r| same_list(v6, &r.v6.map(String::from)));
            w.iter().all(|s| !s.contains(':')) && same_list(v4, w) && (preset || same_list(v6, &b.v6_static))
        }
        // Warden 0.9.0 also kept a record when a switch had failed. Only
        // Warden's own servers are taken to be Warden's then.
        None => is_warden_preset(v4, v6),
    }
}

/// The adapters and Windows' DNS settings (real in Warden, a fake in tests).
trait DnsIo {
    fn read(&mut self, guid: &str) -> Result<Servers, String>;
    /// Set `servers`, going back to automatic first when `reset` says so.
    fn set(&mut self, if_index: u32, servers: &[String], reset: bool) -> Result<(), String>;
    /// Put `servers` back (none: automatic), whatever the adapter's index is now.
    fn put_back(&mut self, guid: &str, servers: &[String]) -> Result<(), String>;
    fn settings_exist(&mut self, guid: &str) -> Option<bool>;
    fn turned_off(&mut self, guid: &str) -> bool;
}

struct WinDns;

/// Longer than Windows ever needs: a network driver that hangs must not keep
/// Warden from making (or undoing) any other change.
const DNS_LIMIT: Duration = Duration::from_secs(120);

impl DnsIo for WinDns {
    fn read(&mut self, guid: &str) -> Result<Servers, String> {
        read_static_dns(guid)
    }
    fn set(&mut self, if_index: u32, servers: &[String], reset: bool) -> Result<(), String> {
        let mut script = "$ErrorActionPreference='Stop'; ".to_string();
        if reset {
            script += &format!("Set-DnsClientServerAddress -InterfaceIndex {if_index} -ResetServerAddresses; ");
        }
        let list = ps_array(servers);
        script += &format!("Set-DnsClientServerAddress -InterfaceIndex {if_index} -ServerAddresses {list}");
        util::powershell_timeout(&script, DNS_LIMIT).map(drop)
    }
    fn put_back(&mut self, guid: &str, servers: &[String]) -> Result<(), String> {
        // Find the adapter's current index by GUID (indexes can change). If
        // it's gone, skip it: its saved index may now belong to another
        // adapter (audit C5). Reset both families to automatic first, then
        // re-apply any static lists, so a family that was automatic goes
        // back to automatic.
        let mut script = format!(
            "$ErrorActionPreference='Stop'; \
             $a = Get-NetAdapter -IncludeHidden -ErrorAction SilentlyContinue | Where-Object {{ $_.InterfaceGuid -eq '{guid}' }} | Select-Object -First 1; \
             if (-not $a) {{ throw 'This adapter isn''t connected now, so its DNS was left alone. Connect it and restore again.' }}; \
             $idx = $a.ifIndex; \
             Set-DnsClientServerAddress -InterfaceIndex $idx -ResetServerAddresses; "
        );
        if !servers.is_empty() {
            let list = ps_array(servers);
            script += &format!("Set-DnsClientServerAddress -InterfaceIndex $idx -ServerAddresses {list}; ");
        }
        util::powershell_timeout(&script, DNS_LIMIT).map(drop)
    }
    fn settings_exist(&mut self, guid: &str) -> Option<bool> {
        adapter_settings_exist(guid)
    }
    fn turned_off(&mut self, guid: &str) -> bool {
        use crate::corrections::OffloadIo;
        crate::corrections::WinOffloads.turned_off(guid).unwrap_or(false)
    }
}

/// Set `servers` on `adapters`. `backup` gets each adapter's original servers
/// and, before the first change, the servers planned: stopped at any point,
/// Restore still tells what Warden set from a later choice. Returns what went
/// wrong per adapter; Err: nothing was changed.
fn switch_all(
    io: &mut impl DnsIo,
    adapters: &[DnsAdapter],
    backup: &mut Vec<DnsBackupEntry>,
    servers: &[String],
    mut save: impl FnMut(&[DnsBackupEntry]) -> Result<(), String>,
) -> Result<Vec<String>, String> {
    // Setting IPv4 servers leaves the IPv6 ones as they are, so those of an
    // earlier choice would stay in use: back to automatic first.
    let reset = !servers.iter().any(|s| s.contains(':'));
    let mut before: Vec<(usize, Servers, Option<Vec<String>>, bool)> = Vec::new();
    for a in adapters {
        let Some(guid) = normalize_guid(&a.guid) else {
            return Err(format!("Could not determine the GUID of adapter \"{}\"; DNS was not changed", a.name));
        };
        let now = io.read(&guid)?;
        let i = match backup.iter().position(|b| b.guid.eq_ignore_ascii_case(&guid)) {
            Some(i) => i,
            None => {
                backup.push(DnsBackupEntry {
                    if_index: a.if_index,
                    alias: a.name.clone(),
                    guid,
                    v4_static: now.0.clone(),
                    v6_static: now.1.clone(),
                    written: None,
                    pending: None,
                    origin: Some(crate::backup::Origin::Current),
                    restoring: false,
                });
                backup.len() - 1
            }
        };
        let b = &mut backup[i];
        // The lists of an older record are never used. Servers chosen since
        // then are the ones to go back to.
        let older = b.origin == Some(crate::backup::Origin::Older);
        if older && older_dns_plan(&now.0, &now.1) == OlderDnsPlan::Changed {
            b.origin = Some(crate::backup::Origin::Current);
            (b.v4_static, b.v6_static) = now.clone();
            (b.written, b.pending, b.restoring) = (None, None, false);
        } else if !older {
            if is_original(b, &now) || !set_by_warden(b, &now) {
                // Changed since Warden's last switch: those servers are the
                // ones to go back to now.
                (b.v4_static, b.v6_static) = now.clone();
                (b.written, b.restoring) = (None, false);
            } else if !flat(&now).is_empty() {
                (b.written, b.restoring) = (Some(flat(&now)), false);
            }
        }
        before.push((i, now, b.written.clone(), b.restoring));
        b.pending = Some(servers.to_vec());
        b.restoring |= reset;
    }
    save(backup)?;

    let mut errors = Vec::new();
    let mut unchanged: Vec<usize> = Vec::new();
    for (a, (i, was, written, restoring)) in adapters.iter().zip(before) {
        let b = &mut backup[i];
        let result = io.set(a.if_index, servers, reset);
        let now = io.read(&b.guid);
        match (&result, &now) {
            // Read back. What is there now is recorded, so Restore still works.
            (_, Ok(now)) if !changed_since_write(servers, &now.0, &now.1) => {
                (b.written, b.pending, b.restoring) = (Some(servers.to_vec()), None, false);
                continue;
            }
            (_, Ok(now)) if same_list(&now.0, &was.0) && same_list(&now.1, &was.1) => {
                // Nothing happened, so the record is as it was before too. One
                // made just now would only put these servers back over a later
                // choice of the user's.
                (b.written, b.pending, b.restoring) = (written, None, restoring);
                if b.written.is_none() && !b.restoring && is_original(b, now) {
                    unchanged.push(i);
                }
            }
            (_, Ok(now)) => {
                b.pending = None;
                b.restoring = flat(now).is_empty();
                if !b.restoring {
                    b.written = Some(flat(now));
                }
            }
            // Not known what is there: the plan stays in the record.
            (_, Err(_)) => {}
        }
        let mut text = match &result {
            Ok(()) if now.is_err() => {
                format!("{}: Windows took the new servers, but Warden couldn't read them back to check", a.name)
            }
            Ok(()) => format!("{}: Windows didn't keep the new servers", a.name),
            Err(e) => format!("{}: {}", a.name, util::command_error(e)),
        };
        if b.restoring && now.is_ok_and(|n| flat(&n).is_empty()) {
            text += ". DNS is automatic there now: choose a server again, or use Restore original DNS";
        }
        errors.push(text);
    }
    let mut n = 0;
    backup.retain(|_| {
        n += 1;
        !unchanged.contains(&(n - 1))
    });
    if let Err(e) = save(backup) {
        errors.push(format!("the record of what Warden set wasn't saved ({e})"));
    }
    Ok(errors)
}

/// Set DNS on all active (up, has default route) adapters except VPNs. Backs up originals first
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
    let adapters = to_change(dns_adapters()?)?;
    let mut backup = if has_dns_backup() { load_backup()? } else { Vec::new() };
    let all: Vec<String> = v4.into_iter().chain(v6).collect();
    let errors = switch_all(&mut WinDns, &adapters, &mut backup, &all, |b| {
        if b.is_empty() {
            remove_backup()
        } else {
            save_backup(b)
        }
    })?;
    let _ = util::powershell_timeout("Clear-DnsClientCache", DNS_LIMIT);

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
                    format!("{label}: automatic")
                } else {
                    format!("{label}: {}", servers.join(", "))
                }
            })
            .collect::<Vec<_>>()
            .join("; ");
        let adapters_list = names(&adapters);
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

/// Pure (tested): why the DNS of adapter `label` wasn't restored. Windows
/// can't change the DNS of an adapter that is turned off.
fn restore_failure(label: &str, error: &str, turned_off: bool) -> String {
    if turned_off {
        return format!(
            "{label} is turned off. Turn it on in Settings > Network & internet > Advanced network settings, then \
             restore again"
        );
    }
    format!("{label}: {}", util::command_error(error))
}

/// Pure (tested): the records a restore leaves in the backup.
fn still_to_restore(backup: &[DnsBackupEntry], kept: &[String], done: &[String]) -> Vec<DnsBackupEntry> {
    backup.iter().filter(|b| !kept.contains(&b.guid) && !done.contains(&b.guid)).cloned().collect()
}

/// What a restore did with each adapter's record.
#[derive(Default)]
struct Restored {
    errors: Vec<String>,
    /// Adapters whose DNS was changed after Warden's change keep it (C3).
    kept: Vec<String>,
    /// Adapters that need nothing more: restored, or no longer on this PC.
    done: Vec<String>,
    gone: Vec<String>,
    /// Older records' static servers that were not put back.
    not_reapplied: Vec<String>,
}

/// Put every adapter in `backup` back. A record is only finished once Windows
/// reports the original servers.
fn restore_all(
    io: &mut impl DnsIo,
    backup: &mut [DnsBackupEntry],
    mut save: impl FnMut(&[DnsBackupEntry]) -> Result<(), String>,
) -> Restored {
    let mut r = Restored::default();
    for i in 0..backup.len() {
        let b = &backup[i];
        let label = if b.alias.is_empty() { b.guid.clone() } else { b.alias.clone() };
        // Re-validate everything read from disk before it goes near a script.
        let Some(guid) = normalize_guid(&b.guid) else {
            r.errors.push(format!("{label}: invalid adapter GUID in backup"));
            continue;
        };
        if io.settings_exist(&guid) == Some(false) {
            r.done.push(b.guid.clone());
            r.gone.push(label);
            continue;
        }
        let now = match io.read(&guid) {
            Ok(now) => now,
            Err(e) => {
                r.errors.push(format!("{label}: {e}"));
                continue;
            }
        };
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
                r.not_reapplied.push(format!("{label}: {}", listed.join(", ")));
            }
            match older_dns_plan(&now.0, &now.1) {
                OlderDnsPlan::ToAutomatic => (Vec::new(), Vec::new()),
                OlderDnsPlan::AlreadyAutomatic => {
                    r.done.push(b.guid.clone());
                    continue;
                }
                OlderDnsPlan::Changed => {
                    r.kept.push(b.guid.clone());
                    continue;
                }
            }
        } else if is_original(b, &now) {
            r.done.push(b.guid.clone());
            continue;
        } else if !set_by_warden(b, &now) {
            r.kept.push(b.guid.clone());
            continue;
        } else {
            match (validate_list(&b.v4_static, false), validate_list(&b.v6_static, true)) {
                (Ok(a), Ok(b)) => (a, b),
                (Err(e), _) | (_, Err(e)) => {
                    r.errors.push(format!("{label}: {e}"));
                    continue;
                }
            }
        };
        let all: Vec<String> = v4.into_iter().chain(v6).collect();
        let restoring = backup[i].restoring;
        if backup[i].origin != Some(crate::backup::Origin::Older) {
            // Noted first: stopped between the steps, the adapter is on
            // automatic or half of it is, which isn't a later choice of the
            // user's.
            backup[i].restoring = true;
            if let Err(e) = save(backup) {
                r.errors.push(format!("{label}: {e}"));
                continue;
            }
        }
        let result = io.put_back(&guid, &all);
        let after = io.read(&guid);
        match (result, &after) {
            (Ok(()), Ok(now)) if !changed_since_write(&all, &now.0, &now.1) => {
                r.done.push(backup[i].guid.clone());
                continue;
            }
            (Ok(()), Ok(now)) => {
                let now = flat(now);
                let now = if now.is_empty() { "automatic".into() } else { now.join(", ") };
                r.errors.push(format!("{label}: Windows still reports other DNS servers ({now})"));
            }
            (Ok(()), Err(e)) => r.errors.push(format!("{label}: the DNS servers couldn't be read afterwards ({e})")),
            (Err(e), _) => {
                let off = io.turned_off(&guid);
                r.errors.push(restore_failure(&label, &e, off));
            }
        }
        // Nothing happened: automatic is a choice of the user's again.
        if after.is_ok_and(|a| same_list(&a.0, &now.0) && same_list(&a.1, &now.1)) && backup[i].restoring != restoring {
            backup[i].restoring = restoring;
            let _ = save(backup);
        }
    }
    r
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
        let mut backup = load_backup()?;
        let Restored { errors, kept, done, gone, not_reapplied } = restore_all(&mut WinDns, &mut backup, save_backup);
        let _ = util::powershell_timeout("Clear-DnsClientCache", DNS_LIMIT);

        let kept_names: Vec<String> = backup
            .iter()
            .filter(|b| kept.contains(&b.guid))
            .map(|b| if b.alias.is_empty() { b.guid.clone() } else { b.alias.clone() })
            .collect();
        let mut notes: Vec<String> = Vec::new();
        if !kept_names.is_empty() {
            notes.push(format!(
                "DNS on {} was changed after Warden's change, so Warden left it as it is",
                kept_names.join(", ")
            ));
        }
        if !gone.is_empty() {
            notes.push(format!("{} is no longer on this PC, so there was nothing to put back", gone.join(", ")));
        }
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
            if notes.is_empty() {
                Ok(())
            } else {
                let others = done.len() > gone.len();
                Err(format!("{}{}", notes.join(". "), if others { "; the other adapters were restored." } else { "." }))
            }
        } else {
            // Only the adapters that failed stay in the backup: a finished one
            // would look changed by someone else at the next try, and one kept
            // as it is belongs to the user now.
            let rest = still_to_restore(&backup, &kept, &done);
            if rest.len() < backup.len() {
                let _ = save_backup(&rest);
            }
            let mut msg = format!("Some adapters could not be restored (backup kept): {}", errors.join("; "));
            if !notes.is_empty() {
                msg.push_str(&format!(". {}.", notes.join(". ")));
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
        // IPv6 was turned off on the adapter since: the IPv4 servers are still Warden's.
        assert!(!changed_since_write(&written, &w(&["1.1.1.1", "1.0.0.1"]), &[]));
        assert!(changed_since_write(&written, &w(&["1.1.1.1"]), &[]));
        assert!(changed_since_write(&written, &w(&["1.1.1.1", "1.0.0.1"]), &w(&["2620:fe::fe"])));
        // Only the adapters that failed are tried again.
        let e = |guid: &str| DnsBackupEntry {
            guid: guid.into(),
            ..serde_json::from_str(r#"{"if_index":7,"alias":"","guid":"","v4_static":[],"v6_static":[]}"#).unwrap()
        };
        let left = still_to_restore(&[e("a"), e("b"), e("c")], &w(&["a"]), &w(&["c"]));
        assert_eq!(left.iter().map(|b| b.guid.as_str()).collect::<Vec<_>>(), ["b"]);
        // A restore stopped after its first step: automatic DNS isn't a later
        // choice then, but other servers still are.
        let mut half = e("a");
        half.v4_static = w(&["192.168.1.1"]);
        half.v6_static = w(&["fd00::1"]);
        assert!(!half_restored(&half, &[], &[]), "no restore was started");
        assert!(!serde_json::to_string(&half).unwrap().contains("restoring"));
        half.restoring = true;
        let half: DnsBackupEntry = serde_json::from_str(&serde_json::to_string(&half).unwrap()).unwrap();
        assert!(half_restored(&half, &[], &[]) && half_restored(&half, &half.v4_static, &[]));
        assert!(!half_restored(&half, &w(&["8.8.8.8"]), &[]) && !half_restored(&half, &[], &w(&["2620:fe::fe"])));
        // Older backups have no record: the caller doesn't check (stored form).
        let old: DnsBackupEntry = serde_json::from_str(
            r#"{"if_index":7,"alias":"Ethernet","guid":"{00000000-0000-0000-0000-000000000001}","v4_static":[],"v6_static":[]}"#,
        )
        .unwrap();
        assert!(old.written.is_none());
        let s = serde_json::to_string(&old).unwrap();
        assert!(!s.contains("written"), "no field written for older readers: {s}");
    }

    fn adapter(name: &str, router: &str, servers: &[&str]) -> DnsAdapter {
        DnsAdapter {
            if_index: 7,
            guid: "{00000000-0000-0000-0000-000000000001}".into(),
            name: name.into(),
            tunnel: false,
            routed: true,
            routers: vec![router.into()],
            servers: servers.iter().map(|s| s.to_string()).collect(),
        }
    }

    fn vpn(servers: &[&str]) -> DnsAdapter {
        DnsAdapter { tunnel: true, routers: Vec::new(), ..adapter("NordLynx", "", servers) }
    }

    fn result(name: &str, primary: &str, score: f64) -> DnsResult {
        DnsResult {
            name: name.into(),
            primary: primary.into(),
            v4: vec![primary.into()],
            v6: Vec::new(),
            cached_ms: None,
            uncached_ms: None,
            jitter_ms: 0.0,
            loss_pct: 0.0,
            score,
            is_current: false,
        }
    }

    #[test]
    fn a_switch_leaves_vpns_alone() {
        let lan = adapter("Ethernet", "192.168.1.1", &["192.168.1.1"]);
        let vpn = vpn(&["10.5.0.1"]);
        assert_eq!(to_change(vec![vpn.clone(), lan.clone()]).unwrap(), std::slice::from_ref(&lan));
        let e = to_change(vec![vpn.clone()]).unwrap_err();
        assert!(e.contains("NordLynx") && e.contains("VPN") && e.contains("Nothing was changed"), "{e}");
        assert!(to_change(Vec::new()).unwrap_err().starts_with("No active network adapter"));
        // The question says so too.
        assert_eq!(tunnel_note(std::slice::from_ref(&lan)), None);
        let note = tunnel_note(&[lan.clone(), vpn.clone()]).unwrap();
        assert!(note.contains("keep their own DNS (NordLynx)"), "{note}");
        assert!(tunnel_note(std::slice::from_ref(&vpn)).unwrap().contains("Disconnect it first"));
        // A VPN that takes only part of the traffic isn't the DNS in use.
        let part = DnsAdapter { routed: false, ..vpn.clone() };
        assert_eq!(servers_of(&[part, lan.clone()]), ["192.168.1.1"]);
        assert_eq!(servers_of(&[vpn, lan]), ["10.5.0.1", "192.168.1.1"]);
    }

    /// Reads this PC's adapters (nothing is changed): the list the switch and
    /// the page share is well formed.
    #[test]
    fn the_adapters_in_use_have_a_name_and_an_id() {
        for a in dns_adapters().unwrap() {
            assert!(!a.name.is_empty() && a.if_index != 0 && normalize_guid(&a.guid).is_some(), "{a:?}");
            assert!(a.routed || a.tunnel, "{a:?}");
        }
    }

    #[test]
    fn the_question_says_what_the_old_servers_may_have_done() {
        let note = |servers: &[&str]| replaced_note(&[adapter("Ethernet", "192.168.1.1", servers)]);
        assert_eq!(note(&["1.1.1.1", "1.0.0.1", "2606:4700:4700::1111"]), None);
        assert_eq!(note(&[]), None);
        let router = note(&["192.168.1.1", "2001:db8::1"]).unwrap();
        assert!(router.starts_with("Your router (192.168.1.1)"), "{router}");
        assert!(note(&["fe80::1"]).unwrap().starts_with("Your router"));
        for local in ["192.168.1.53", "127.0.0.1", "100.100.100.100"] {
            let n = note(&[local, "1.1.1.1"]).unwrap();
            assert!(n.contains(local) && n.contains("ad blocking") && n.contains("company network"), "{n}");
        }
        assert!(note(&["203.0.113.5"]).unwrap().starts_with("You now use 203.0.113.5."));
        // The one with more to lose is named; a VPN's own servers stay.
        assert!(note(&["192.168.1.1", "192.168.1.53"]).unwrap().contains("192.168.1.53"));
        assert_eq!(replaced_note(&[vpn(&["10.5.0.1"])]), None);
    }

    #[test]
    fn best_needs_a_lead_that_matters() {
        let r = |scores: &[f64]| scores.iter().map(|s| result("x", "x", *s)).collect::<Vec<_>>();
        assert_eq!(about_equal(&r(&[20.0, 24.0, 29.0, 45.0])), 3);
        assert_eq!(about_equal(&r(&[20.0, 45.0])), 1);
        assert_eq!(about_equal(&r(&[100.0, 125.0, 140.0])), 2);
        assert_eq!(about_equal(&r(&[20.0, f64::INFINITY])), 1);
        assert_eq!((about_equal(&r(&[f64::INFINITY])), about_equal(&[])), (0, 0));
    }

    #[test]
    fn one_slow_answer_does_not_decide_the_jitter() {
        assert_eq!(typical_change(&[10.0, 11.0, 10.0, 90.0, 10.0, 11.0, 10.0]), 1.0);
        assert_eq!(typical_change(&[10.0]), 0.0);
    }

    #[test]
    fn use_is_off_only_when_every_adapter_has_the_server_first() {
        let cf = result("Cloudflare", "1.1.1.1", 10.0);
        let lan = adapter("Ethernet", "192.168.1.1", &["1.1.1.1", "1.0.0.1"]);
        let wifi = adapter("Wi-Fi", "192.168.1.1", &["192.168.1.1"]);
        assert!(set_everywhere(&cf, std::slice::from_ref(&lan)));
        assert!(set_everywhere(&cf, &[lan.clone(), vpn(&["10.5.0.1"])]), "a VPN's servers don't count");
        assert!(!set_everywhere(&cf, &[lan.clone(), wifi]), "Wi-Fi still has the router");
        assert!(!set_everywhere(&cf, &[adapter("Ethernet", "", &["192.168.1.1", "1.1.1.1"])]), "only the second");
        assert!(!set_everywhere(&cf, &[]));
        // A server Warden can't switch to loses "Current" once it's no longer in use.
        let old = result("Current: 192.168.1.1", "192.168.1.1", 5.0);
        assert_eq!((shown_name(&old, true), shown_name(&old, false)), ("Current: 192.168.1.1", "192.168.1.1"));
        assert!(is_preset("Cloudflare") && !is_preset(&old.name));
    }

    #[test]
    fn a_switch_windows_does_not_use_is_said() {
        let on = |s: &[&str]| vec![adapter("Wi-Fi", "192.168.1.1", s), vpn(&["10.5.0.1"])];
        assert!(not_switched("Cloudflare", on(&["1.1.1.1", "1.0.0.1", "fe80::1"])).is_empty());
        let other = not_switched("Cloudflare", on(&["9.9.9.9"]));
        assert_eq!(names(&other), "Wi-Fi");
        let (ok, text) = switch_result("Cloudflare", &other, true);
        assert!(!ok && text.contains("still reports other servers on Wi-Fi (9.9.9.9)"), "{text}");
        // DNS set for one network in Windows Settings doesn't win over Warden's (tested in Sandbox).
        assert!(text.contains("Another program or a policy") && !text.contains("Windows Settings"), "{text}");
        assert_eq!(switch_result("Cloudflare", &[], true), (true, "DNS set to Cloudflare".into()));
        assert!(switch_result("Cloudflare", &[], false).1.contains("didn't answer a test lookup"));
    }

    #[test]

    fn a_failed_restore_says_why() {
        let raw = "powershell.exe failed: Set-DnsClientServerAddress : No matching MSFT_DNSClientServerAddress \
                   objects\r\nfound. \r\nAt line:1 char:33\r\n+ Set-DnsClientServerAddress\r\n+     ~~~~\r\n";
        let off = restore_failure("Wi-Fi", raw, true);
        assert!(off.starts_with("Wi-Fi is turned off. Turn it on") && !off.contains("MSFT"), "{off}");
        let other = restore_failure("Wi-Fi", raw, false);
        assert!(
            other.starts_with("Wi-Fi: ") && other.contains("objects found.") && !other.contains("At line"),
            "{other}"
        );
    }

    #[test]
    fn choices_that_block_sites_say_so() {
        assert_eq!(blocks("AdGuard"), Some("ads and trackers"));
        assert_eq!(blocks("Comodo Secure"), Some("known malware sites"));
        assert_eq!((blocks("Cloudflare"), blocks("nothing")), (None, None));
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
    fn a_lookup_lost_once_is_asked_again() {
        let run = |lose: usize| {
            let seen = Mutex::new(std::collections::HashMap::<Ipv4Addr, usize>::new());
            let q = move |ip: Ipv4Addr, _: &str| {
                let mut seen = lock(&seen);
                let n = seen.entry(ip).or_default();
                *n += 1;
                // The first lookup is a warm-up, so lose later ones.
                (*n < 3 || *n >= 3 + lose).then_some(5.0)
            };
            let p = Arc::new(Mutex::new(BenchProgress::default()));
            start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), q, Duration::from_secs(10)));
            assert!(wait_finished(&p, Duration::from_secs(10)));
            let g = lock(&p);
            assert_eq!(g.done, g.total, "a repeat isn't counted as another lookup");
            g.results.iter().map(|r| r.loss_pct).collect::<Vec<_>>()
        };
        assert!(run(1).iter().all(|l| *l == 0.0));
        assert!(run(3).iter().all(|l| *l > 0.0), "steady loss still counts");
    }

    #[test]
    fn cancel_discards_the_servers_that_had_finished() {
        let p = Arc::new(Mutex::new(BenchProgress::default()));
        let q = |ip: Ipv4Addr, _: &str| {
            if ip != Ipv4Addr::new(1, 1, 1, 1) {
                std::thread::sleep(Duration::from_millis(100));
            }
            Some(5.0)
        };
        start_with(Arc::clone(&p), || {}, fake_env(Ok(vec![]), q, Duration::from_secs(30)));
        let t = Instant::now();
        while lock(&p).results.is_empty() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!lock(&p).results.is_empty() && !lock(&p).finished);
        cancel_benchmark(&p);
        assert!(wait_finished(&p, Duration::from_secs(5)));
        assert!(lock(&p).cancelled && lock(&p).results.is_empty());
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
mod switch_and_restore_tests {
    //! Whole sequences on a PC in memory: switch, stop, change by hand, restore.
    use super::*;
    use crate::backup::Origin;

    const A: &str = "{00000000-0000-0000-0000-00000000000A}";
    const CLOUDFLARE: &[&str] = &["1.1.1.1", "1.0.0.1", "2606:4700:4700::1111", "2606:4700:4700::1001"];
    const GOOGLE: &[&str] = &["8.8.8.8", "8.8.4.4", "2001:4860:4860::8888", "2001:4860:4860::8844"];
    const COMODO: &[&str] = &["8.26.56.26", "8.20.247.20"];
    const PIHOLE: &[&str] = &["192.168.1.53"];

    fn list(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    fn split(v: &[String]) -> Servers {
        v.iter().cloned().partition(|s| !s.contains(':'))
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Fault {
        None,
        /// The command fails and nothing changed.
        Refused,
        /// It fails after going back to automatic.
        AfterReset,
        /// It fails after the IPv4 servers.
        AfterV4,
        /// Windows reports success and changes nothing.
        Ignored,
    }

    /// One adapter; `saved` is the backup file.
    struct Pc {
        now: Servers,
        fault: Fault,
        unreadable: bool,
        unreadable_after_set: bool,
        saved: Vec<DnsBackupEntry>,
        put_backs: usize,
    }

    impl DnsIo for Pc {
        fn read(&mut self, _: &str) -> Result<Servers, String> {
            if self.unreadable {
                return Err("access denied".into());
            }
            Ok(self.now.clone())
        }
        fn set(&mut self, _: u32, servers: &[String], reset: bool) -> Result<(), String> {
            let (v4, v6) = split(servers);
            self.unreadable |= self.unreadable_after_set;
            match self.fault {
                Fault::Ignored => return Ok(()),
                Fault::Refused => return Err("refused".into()),
                _ => {}
            }
            if reset {
                self.now = Default::default();
            }
            if self.fault == Fault::AfterReset {
                return Err("stopped".into());
            }
            self.now.0 = v4;
            if self.fault == Fault::AfterV4 {
                return Err("stopped".into());
            }
            if !v6.is_empty() {
                self.now.1 = v6;
            }
            Ok(())
        }
        fn put_back(&mut self, _: &str, servers: &[String]) -> Result<(), String> {
            self.put_backs += 1;
            match self.fault {
                Fault::None => self.now = split(servers),
                Fault::Ignored => {}
                Fault::Refused => return Err("not connected".into()),
                // Only IPv4 is reset yet.
                Fault::AfterV4 => {
                    self.now.0.clear();
                    return Err("stopped".into());
                }
                _ => {
                    self.now = Default::default();
                    return Err("stopped".into());
                }
            }
            Ok(())
        }
        fn settings_exist(&mut self, _: &str) -> Option<bool> {
            Some(true)
        }
        fn turned_off(&mut self, _: &str) -> bool {
            false
        }
    }

    impl Pc {
        fn new(now: &[&str]) -> Pc {
            Pc {
                now: split(&list(now)),
                fault: Fault::None,
                unreadable: false,
                unreadable_after_set: false,
                saved: vec![],
                put_backs: 0,
            }
        }
        fn has(&self, v: &[&str]) -> bool {
            flat(&self.now) == list(v)
        }
        fn switch(&mut self, to: &[&str]) -> Vec<String> {
            let a = DnsAdapter { guid: A.into(), name: "Ethernet".into(), ..Default::default() };
            let mut b = self.saved.clone();
            let mut file = self.saved.clone();
            let r = switch_all(self, &[a], &mut b, &list(to), |b| {
                file = b.to_vec();
                Ok(())
            });
            self.saved = file;
            r.unwrap()
        }
        /// The PC loses power in the middle of a switch: only what was saved
        /// before the change is on disk.
        fn cut_off(&mut self, to: &[&str], at: Fault) {
            let a = DnsAdapter { guid: A.into(), name: "Ethernet".into(), ..Default::default() };
            let mut b = self.saved.clone();
            let mut first = None;
            self.fault = at;
            let _ = switch_all(self, &[a], &mut b, &list(to), |b| {
                first.get_or_insert_with(|| b.to_vec());
                Ok(())
            });
            self.fault = Fault::None;
            self.saved = first.unwrap();
        }
        /// Restore, as `restore_dns` finishes it. True: every record is gone.
        fn restore(&mut self) -> (Restored, bool) {
            let mut b = self.saved.clone();
            let mut file = b.clone();
            let r = restore_all(self, &mut b, |b| {
                file = b.to_vec();
                Ok(())
            });
            self.saved = if r.errors.is_empty() { vec![] } else { still_to_restore(&file, &r.kept, &r.done) };
            let finished = self.saved.is_empty();
            (r, finished)
        }
    }

    /// A restore that stopped at any step is finished by the next one. One
    /// that changed nothing doesn't take a later "automatic" for its own work.
    #[test]
    fn a_restore_that_failed_is_finished_later_and_keeps_later_choices() {
        for original in [&[][..], PIHOLE, &["192.168.1.1", "fd00::1"][..]] {
            for at in [Fault::AfterReset, Fault::AfterV4, Fault::Refused, Fault::Ignored] {
                let mut pc = Pc::new(original);
                pc.switch(CLOUDFLARE);
                pc.fault = at;
                assert!(!pc.restore().1 || pc.has(original));
                pc.fault = Fault::None;
                let (r, finished) = pc.restore();
                assert!(finished && r.kept.is_empty() && pc.has(original), "{original:?}: {:?}", pc.now);
            }
        }
        for at in [Fault::Refused, Fault::Ignored] {
            let mut pc = Pc::new(PIHOLE);
            pc.switch(CLOUDFLARE);
            pc.fault = at;
            assert!(!pc.restore().1);
            (pc.fault, pc.now) = (Fault::None, Default::default());
            assert_eq!(pc.restore().0.kept.len(), 1);
            assert!(pc.has(&[]), "automatic, chosen since, stays");
        }
    }

    /// The servers can't be read after a switch: said so, and still undone.
    #[test]
    fn a_switch_that_cant_be_checked_says_so() {
        let mut pc = Pc::new(PIHOLE);
        pc.unreadable_after_set = true;
        assert!(pc.switch(GOOGLE)[0].contains("couldn't read them back"));
        pc.unreadable = false;
        assert!(pc.restore().1 && pc.has(PIHOLE));
    }

    /// Servers chosen after a switch by Warden 0.7 or earlier are the ones the
    /// next switch goes back to.
    #[test]
    fn a_switch_over_a_very_old_record_keeps_servers_chosen_since() {
        let mut pc = Pc::new(&["203.0.113.66"]);
        pc.switch(CLOUDFLARE);
        (pc.saved[0].origin, pc.saved[0].written) = (Some(Origin::Older), None);
        pc.now = split(&list(PIHOLE));
        pc.switch(GOOGLE);
        assert!(pc.restore().1 && pc.has(PIHOLE), "{:?}", pc.now);
    }

    /// The same with only Warden's own servers there, also two presets' mixed
    /// (0.9.0's switch to one without IPv6, or a switch that stopped): Restore
    /// goes to automatic, before and after another switch.
    #[test]
    fn mixed_presets_under_a_very_old_record_go_back_to_automatic() {
        for v4 in [COMODO, &CLOUDFLARE[..2], &[]] {
            for switch in [false, true] {
                let mut pc = Pc::new(&["203.0.113.66"]);
                pc.switch(CLOUDFLARE);
                (pc.saved[0].origin, pc.saved[0].written) = (Some(Origin::Older), None);
                pc.now = split(&list(&[v4, &CLOUDFLARE[2..]].concat()));
                if switch {
                    pc.switch(GOOGLE);
                }
                let (r, finished) = pc.restore();
                assert!(finished && r.kept.is_empty() && pc.has(&[]), "{v4:?} {switch}: {:?}", pc.now);
            }
        }
    }

    #[test]
    fn a_switch_and_restore_bring_every_kind_of_original_back() {
        for original in [&[][..], PIHOLE, &["192.168.1.1", "fd00::1"][..], GOOGLE] {
            for steps in [&[CLOUDFLARE][..], &[COMODO], &[CLOUDFLARE, COMODO], &[COMODO, GOOGLE, CLOUDFLARE]] {
                let mut pc = Pc::new(original);
                for s in steps {
                    assert!(pc.switch(s).is_empty());
                    assert!(pc.has(s), "{:?}", pc.now);
                }
                let (r, finished) = pc.restore();
                assert!(finished && r.kept.is_empty() && pc.has(original), "{original:?} {steps:?} {:?}", pc.now);
            }
        }
    }

    /// The first switch failed and nothing changed: no record stays that
    /// could later replace DNS servers the user chooses.
    #[test]
    fn a_failed_first_switch_leaves_no_record() {
        for fault in [Fault::Refused, Fault::Ignored] {
            let mut pc = Pc::new(&[]);
            pc.fault = fault;
            assert_eq!(pc.switch(CLOUDFLARE).len(), 1);
            assert!(pc.saved.is_empty());
        }
        // A failed later switch keeps the record of the one before.
        let mut pc = Pc::new(PIHOLE);
        pc.switch(CLOUDFLARE);
        pc.fault = Fault::Refused;
        assert_eq!(pc.switch(GOOGLE).len(), 1);
        pc.fault = Fault::None;
        assert!(pc.restore().1 && pc.has(PIHOLE));
    }

    /// Records Warden 0.9.0 kept after a failed switch say nothing about what
    /// it set: only Warden's own servers are replaced.
    #[test]
    fn a_090_record_of_a_failed_switch_keeps_the_users_later_choice() {
        let old = |v4: &[&str]| DnsBackupEntry {
            if_index: 7,
            alias: "Ethernet".into(),
            guid: A.into(),
            v4_static: list(v4),
            v6_static: vec![],
            written: None,
            pending: None,
            origin: Some(Origin::Current),
            restoring: false,
        };
        let mut pc = Pc::new(PIHOLE);
        pc.saved = vec![old(&[])];
        let (r, finished) = pc.restore();
        assert!(finished && r.kept.len() == 1 && pc.has(PIHOLE) && pc.put_backs == 0);
        // It had changed after all.
        let mut pc = Pc::new(CLOUDFLARE);
        pc.saved = vec![old(PIHOLE)];
        assert!(pc.restore().1 && pc.has(PIHOLE));
        // Never changed: nothing to do, and nothing to report.
        let mut pc = Pc::new(PIHOLE);
        pc.saved = vec![old(PIHOLE)];
        let (r, finished) = pc.restore();
        assert!(finished && r.kept.is_empty() && pc.put_backs == 0);
    }

    /// Warden 0.9.0 left the IPv6 servers in place when it switched to
    /// servers without them.
    #[test]
    fn a_090_switch_to_servers_without_ipv6_can_be_restored() {
        let now: Vec<&str> = COMODO.iter().chain(&CLOUDFLARE[2..]).copied().collect();
        let mut pc = Pc::new(&now);
        pc.saved = vec![serde_json::from_str(&format!(
            r#"{{"if_index":7,"alias":"","guid":"{A}","v4_static":["192.168.1.53"],"v6_static":[],
                "written":["8.26.56.26","8.20.247.20"],"origin":"current"}}"#
        ))
        .unwrap()];
        let (r, finished) = pc.restore();
        assert!(finished && r.kept.is_empty() && pc.has(PIHOLE), "{:?}", pc.now);
    }

    #[test]
    fn servers_chosen_between_two_switches_are_the_ones_to_go_back_to() {
        let mut pc = Pc::new(&[]);
        pc.switch(CLOUDFLARE);
        pc.now = split(&list(PIHOLE));
        assert!(pc.switch(GOOGLE).is_empty());
        assert!(pc.restore().1 && pc.has(PIHOLE));
        // Back to automatic by hand is a choice too.
        let mut pc = Pc::new(PIHOLE);
        pc.switch(CLOUDFLARE);
        pc.now = Default::default();
        pc.switch(GOOGLE);
        assert!(pc.restore().1 && pc.has(&[]));
        // Without another switch, the user's servers stay.
        let mut pc = Pc::new(&[]);
        pc.switch(CLOUDFLARE);
        pc.now = split(&list(PIHOLE));
        let (r, finished) = pc.restore();
        assert!(finished && r.kept.len() == 1 && pc.has(PIHOLE));
    }

    /// Power lost at any step of a first or second switch: Restore brings the
    /// original servers back, also after another try, and never replaces
    /// servers chosen since.
    #[test]
    fn a_switch_cut_off_anywhere_can_be_restored() {
        for original in [&[][..], PIHOLE, &["192.168.1.1", "fd00::1"][..]] {
            for earlier in [None, Some(CLOUDFLARE), Some(COMODO)] {
                for to in [GOOGLE, COMODO] {
                    for at in [Fault::Refused, Fault::AfterReset, Fault::AfterV4, Fault::None] {
                        let start = || {
                            let mut pc = Pc::new(original);
                            if let Some(e) = earlier {
                                pc.switch(e);
                            }
                            pc.cut_off(to, at);
                            pc
                        };
                        let what = format!("{original:?} {earlier:?} {to:?} {}", at as u8);
                        let mut pc = start();
                        let (r, finished) = pc.restore();
                        assert!(finished && r.kept.is_empty() && pc.has(original), "{what}: {:?}", pc.now);
                        for retry in [Fault::None, Fault::Refused] {
                            let mut pc = start();
                            pc.fault = retry;
                            pc.switch(GOOGLE);
                            pc.fault = Fault::None;
                            let (r, finished) = pc.restore();
                            assert!(finished && r.kept.is_empty() && pc.has(original), "retry {what}: {:?}", pc.now);
                        }
                        let mut pc = start();
                        pc.now = split(&list(&["10.0.0.2"]));
                        assert!(pc.restore().1 && pc.has(&["10.0.0.2"]), "{what}");
                    }
                }
            }
        }
    }

    /// Restore says so, and keeps its record, when Windows didn't do it.
    #[test]
    fn an_unconfirmed_restore_keeps_its_record() {
        for original in [&[][..], PIHOLE] {
            for fault in [Fault::Ignored, Fault::AfterReset] {
                let mut pc = Pc::new(original);
                pc.switch(CLOUDFLARE);
                pc.fault = fault;
                let (r, finished) = pc.restore();
                assert!(r.errors.len() == 1 && !finished, "{:?}", r.errors);
                pc.fault = Fault::None;
                assert!(pc.restore().1 && pc.has(original));
            }
        }
        let mut pc = Pc::new(PIHOLE);
        pc.switch(CLOUDFLARE);
        pc.unreadable = true;
        assert!(!pc.restore().1);
        pc.unreadable = false;
        assert!(pc.restore().1 && pc.has(PIHOLE));
    }

    #[test]
    fn a_switch_left_on_automatic_says_so() {
        let mut pc = Pc::new(PIHOLE);
        pc.fault = Fault::AfterReset;
        let e = pc.switch(COMODO).remove(0);
        assert!(e.contains("automatic there now") && e.contains("Restore original DNS"), "{e}");
        pc.fault = Fault::None;
        assert!(pc.restore().1 && pc.has(PIHOLE));
        // Nothing is saved, so nothing may be changed.
        let a = DnsAdapter { guid: A.into(), name: "Ethernet".into(), ..Default::default() };
        let r = switch_all(&mut pc, &[a], &mut vec![], &list(GOOGLE), |_| Err("disk full".into()));
        assert!(r.is_err() && pc.has(PIHOLE));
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
            restoring: false,
            pending: None,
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
            restoring: false,
            pending: None,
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
