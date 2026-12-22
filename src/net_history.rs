//! Saved network reports and comparison between two of them (local only).
//!
//! A saved report keeps the Markdown that `netreport::build` produced plus
//! three structured parts, kept apart on purpose:
//! - `Method`: what was measured and how (endpoint, sample count, which tests ran).
//! - `Observed`: the measured conditions (latency, DNS, bufferbloat, traceroute).
//! - `Config`: the configuration context (adapter, link, driver, DNS servers).
//!
//! `compare` reports each part separately. It only calls a metric better or
//! worse when both reports measured it the same way, with enough samples and
//! beyond a conservative noise threshold, and it never attributes an observed
//! change to a configuration change: it states both and says they can't be
//! separated. The netreport wording rules apply: latency is ICMP to a public
//! endpoint, never game-server latency, and nothing unmeasured is guessed
//! (unmeasured parts are `None` / `RunState::NotRun`, never zero).
//!
//! Storage: one JSON file per report, `<dir>/<id>.json`, written via a
//! temporary file + rename. File names come only from ids that pass `valid_id`
//! (`nr-<digits>-<16 hex>`), so a crafted id can't name a file outside the
//! folder. Unreadable files and files from a newer Warden are skipped by
//! `list` with a note and left untouched (a newer file's fields may mean
//! something this version doesn't know, so it is neither shown nor rewritten).
//! Nothing is deleted automatically: beyond `MAX_KEPT` reports `list` adds a
//! note instead.

// UI wiring (save / history list / compare view) comes next.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::net_adapters::AdapterInfo;
use crate::netreport::{is_wifi, ReportInput, Source};
use crate::util::lower_first;

pub const FORMAT_VERSION: u32 = 1;
/// Above this many saved reports `list` notes it (nothing is deleted).
pub const MAX_KEPT: usize = 200;
/// Files larger than this are skipped (a report is a few tens of KB).
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
const MAX_LABEL_CHARS: usize = 120;

/// Latency (average) needs at least this many samples in both reports.
const MIN_LATENCY_SAMPLES: u64 = 20;
/// Loss needs at least this many samples in both reports.
const MIN_LOSS_SAMPLES: u64 = 100;
/// Sample counts differing by this factor or more are not like for like.
const SAMPLE_RATIO_LIMIT: f64 = 5.0;
/// Bufferbloat phases need at least this many samples in both reports.
const MIN_PHASE_SAMPLES: u64 = 10;
/// First-hop averages need at least this many replies in both reports.
const MIN_FIRST_HOP_REPLIES: u64 = 2;

/// Serialises read-modify-write cycles (rename) within this process.
static LOCK: Mutex<()> = Mutex::new(());

fn lock() -> std::sync::MutexGuard<'static, ()> {
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedReport {
    #[serde(default)]
    pub version: u32,
    pub id: String,
    /// Unix seconds.
    pub saved_at: u64,
    /// Local time the report was generated, as shown in the report.
    #[serde(default)]
    pub generated_at: String,
    /// User editable; defaults to `generated_at`.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub method: Method,
    #[serde(default)]
    pub observed: Observed,
    #[serde(default)]
    pub config: Config,
    #[serde(default)]
    pub markdown: String,
}

/// State of one measurement source when the report was saved.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub enum RunState {
    #[default]
    NotRun,
    /// Still running: its result was not included.
    Running,
    /// Ran without a usable result.
    Failed(String),
    Done,
}

impl RunState {
    fn of<T>(s: &Source<T>) -> RunState {
        match s {
            Source::NotRun => RunState::NotRun,
            Source::Running => RunState::Running,
            Source::Failed(e) => RunState::Failed(e.clone()),
            Source::Done(_) => RunState::Done,
        }
    }
    fn done(&self) -> bool {
        matches!(self, RunState::Done)
    }
}

/// What was measured and how.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Method {
    /// None = the latency monitor had no samples.
    #[serde(default)]
    pub ping: Option<PingMethod>,
    #[serde(default)]
    pub dns: DnsMethod,
    #[serde(default)]
    pub trace: TraceMethod,
    #[serde(default)]
    pub bloat: BloatMethod,
    /// Connection check (0.8). None in older reports and when it wasn't run.
    #[serde(default)]
    pub conn: Option<ConnMethod>,
    /// Whether adapter information was read (Config is empty otherwise).
    #[serde(default)]
    pub adapters: RunState,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PingMethod {
    pub target: String,
    pub samples: u64,
    #[serde(default)]
    pub interval_ms: u64,
    /// Monitor still running when the report was generated.
    #[serde(default)]
    pub monitor_running: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DnsMethod {
    #[serde(default)]
    pub state: RunState,
    /// Resolver names tested (empty unless Done).
    #[serde(default)]
    pub resolvers: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TraceMethod {
    #[serde(default)]
    pub state: RunState,
    /// Destination as the user entered it (None unless Done).
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub hops_recorded: Option<u32>,
    #[serde(default)]
    pub cancelled: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BloatMethod {
    #[serde(default)]
    pub state: RunState,
    #[serde(default)]
    pub finished: bool,
    #[serde(default)]
    pub cancelled: bool,
    /// Endpoint the test pinged (None unless Done).
    #[serde(default)]
    pub ping_target: Option<String>,
    /// What the test was set to (0.9.1; None in older reports).
    #[serde(default)]
    pub settings: Option<BloatSettings>,
}

/// The bufferbloat test's settings: they change what it measures, so two
/// reports are compared like for like only when they match.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BloatSettings {
    #[serde(default)]
    pub phase_secs: u32,
    /// Speed limits in Mbps; None = no limit.
    #[serde(default)]
    pub down_limit_mbps: Option<u32>,
    #[serde(default)]
    pub up_limit_mbps: Option<u32>,
    /// Also downloaded and uploaded at the same time.
    #[serde(default)]
    pub combined: bool,
}

impl BloatSettings {
    fn text(&self) -> String {
        let limit = |v: Option<u32>| v.map_or("no limit".to_string(), |m| format!("{m} Mbps"));
        format!(
            "{} s per phase, download {}, upload {}, both at once {}",
            self.phase_secs,
            limit(self.down_limit_mbps),
            limit(self.up_limit_mbps),
            if self.combined { "on" } else { "off" }
        )
    }
}

/// Measured conditions. Every figure is optional: None means not measured.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Observed {
    #[serde(default)]
    pub latency: Option<LatencyObs>,
    /// Empty unless the DNS benchmark finished.
    #[serde(default)]
    pub dns: Vec<DnsObs>,
    #[serde(default)]
    pub bloat: Option<BloatObs>,
    #[serde(default)]
    pub trace: Option<TraceObs>,
    /// Connection check (0.8): router and public endpoint.
    #[serde(default)]
    pub conn: Option<ConnObs>,
}

/// How the connection check ran. The router's address is not kept (audit V2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnMethod {
    /// Public endpoint as entered.
    pub public: String,
    #[serde(default)]
    pub interval_ms: u64,
    /// Planned length in seconds.
    #[serde(default)]
    pub secs: u32,
    #[serde(default)]
    pub cancelled: bool,
    /// The router was on the route and pinged.
    #[serde(default)]
    pub router_measured: bool,
    /// The route to the router was Wi-Fi (None: unknown).
    #[serde(default)]
    pub wifi: Option<bool>,
    /// The first hop was confirmed as the home router (not a VPN or unknown adapter).
    #[serde(default)]
    pub home_router: Option<bool>,
}

/// One target of the connection check.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TargetObs {
    pub sent: u64,
    #[serde(default)]
    pub replies: u64,
    #[serde(default)]
    pub median_ms: Option<f64>,
    #[serde(default)]
    pub p95_ms: Option<f64>,
    #[serde(default)]
    pub jitter_ms: Option<f64>,
    #[serde(default)]
    pub spikes: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ConnObs {
    #[serde(default)]
    pub router: Option<TargetObs>,
    #[serde(default)]
    pub public: TargetObs,
    /// What the check pointed to (its headline), as shown at the time.
    #[serde(default)]
    pub reading: String,
}

/// ICMP latency to `Method::ping.target`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LatencyObs {
    /// None when no echo got a reply.
    #[serde(default)]
    pub avg_ms: Option<f64>,
    #[serde(default)]
    pub min_ms: Option<f64>,
    #[serde(default)]
    pub max_ms: Option<f64>,
    #[serde(default)]
    pub jitter_ms: Option<f64>,
    #[serde(default)]
    pub loss_pct: f64,
    pub count: u64,
    #[serde(default)]
    pub replies: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DnsObs {
    pub name: String,
    /// Median cached lookup.
    #[serde(default)]
    pub cached_ms: Option<f64>,
    /// Median uncached lookup.
    #[serde(default)]
    pub uncached_ms: Option<f64>,
    #[serde(default)]
    pub is_current: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BloatObs {
    #[serde(default)]
    pub idle: Option<PhaseObs>,
    #[serde(default)]
    pub download: Option<PhaseObs>,
    #[serde(default)]
    pub upload: Option<PhaseObs>,
    #[serde(default)]
    pub grade: Option<String>,
    #[serde(default)]
    pub added_ms: Option<f64>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PhaseObs {
    #[serde(default)]
    pub median_ms: Option<f64>,
    #[serde(default)]
    pub samples: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TraceObs {
    /// Average reply time of hop 1 (usually the router); None if it never answered.
    #[serde(default)]
    pub first_hop_avg_ms: Option<f64>,
    #[serde(default)]
    pub first_hop_replies: u64,
    /// TTL at which the destination answered; None if it was not reached.
    #[serde(default)]
    pub reached_in: Option<u32>,
}

/// Configuration context.
///
/// Privacy: no MAC address and no address of this PC or its gateway is
/// stored, only whether IPv4 / routable IPv6 addresses exist and how many
/// gateways the primary adapter has. Configured DNS servers are stored
/// because they are normally public resolvers (1.1.1.1, the ISP's) that
/// identify nothing about this PC and make a DNS change visible; private,
/// loopback and link-local ones (a home router, for example) are replaced by
/// a placeholder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    /// False when adapter information was not read: nothing below is known.
    #[serde(default)]
    pub read: bool,
    #[serde(default)]
    pub primary: Option<AdapterCfg>,
    /// Gateways of the primary adapter.
    #[serde(default)]
    pub gateway_count: Option<u32>,
    /// DNS servers configured on adapters that are up (deduplicated, in order).
    #[serde(default)]
    pub dns_servers: Vec<String>,
    /// Any adapter that is up has an IPv4 address.
    #[serde(default)]
    pub has_ipv4: Option<bool>,
    /// Any adapter that is up has an IPv6 address beyond link-local (fe80::).
    #[serde(default)]
    pub has_ipv6: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AdapterCfg {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub media: Option<String>,
    #[serde(default)]
    pub wifi: bool,
    #[serde(default)]
    pub link_speed: Option<String>,
    #[serde(default)]
    pub duplex: Option<String>,
    #[serde(default)]
    pub driver_version: Option<String>,
}

// ---------------------------------------------------------------------------
// Snapshot (pure)
// ---------------------------------------------------------------------------

/// Builds the saved form of a report. Pure: the id is derived from `now` and
/// a hash of the content, so the same report saved twice gets the same id.
pub fn snapshot(input: &ReportInput, markdown: String, now: u64) -> SavedReport {
    let mut method = Method::default();
    let mut observed = Observed::default();

    if let Some(p) = input.ping.as_ref().filter(|p| p.stats.count > 0) {
        let s = &p.stats;
        let count = s.count as u64;
        let loss = if s.loss_pct.is_finite() { s.loss_pct.clamp(0.0, 100.0) } else { 0.0 };
        let lost = ((loss / 100.0) * count as f64).round() as u64;
        let replies = count.saturating_sub(lost);
        let got = |v: f64| (replies > 0).then_some(v).and_then(fin);
        method.ping = Some(PingMethod {
            target: p.target.clone(),
            samples: count,
            interval_ms: crate::net_ping::INTERVAL_MS,
            monitor_running: p.running,
        });
        observed.latency = Some(LatencyObs {
            avg_ms: got(s.avg),
            min_ms: got(s.min),
            max_ms: got(s.max),
            jitter_ms: if replies >= 2 { fin(s.jitter) } else { None },
            loss_pct: loss,
            count,
            replies,
        });
    }

    method.dns.state = match &input.dns {
        Source::Done(v) if v.is_empty() => RunState::Failed("no resolver results".into()),
        other => RunState::of(other),
    };
    if let Source::Done(v) = &input.dns {
        method.dns.resolvers = v.iter().map(|d| d.name.clone()).collect();
        observed.dns = v
            .iter()
            .map(|d| DnsObs {
                name: d.name.clone(),
                cached_ms: d.cached_ms.and_then(fin),
                uncached_ms: d.uncached_ms.and_then(fin),
                is_current: d.is_current,
            })
            .collect();
    }

    method.trace.state = match &input.trace {
        Source::Done(t) if t.hops.is_empty() => RunState::Failed("no hops recorded".into()),
        other => RunState::of(other),
    };
    if let Source::Done(t) = &input.trace {
        if !t.hops.is_empty() {
            method.trace.target = Some(t.target.clone());
            method.trace.hops_recorded = Some(t.hops.len() as u32);
            method.trace.cancelled = t.cancelled;
            let h1: Vec<f64> = t
                .hops
                .iter()
                .find(|h| h.ttl == 1)
                .map(|h| h.rtts.iter().flatten().copied().filter(|v| v.is_finite()).collect())
                .unwrap_or_default();
            observed.trace = Some(TraceObs {
                first_hop_avg_ms: (!h1.is_empty()).then(|| h1.iter().sum::<f64>() / h1.len() as f64),
                first_hop_replies: h1.len() as u64,
                reached_in: t.hops.iter().find(|h| h.reached).map(|h| h.ttl as u32),
            });
        }
    }

    method.bloat.state = RunState::of(&input.bloat);
    if let Source::Done(b) = &input.bloat {
        let p = &b.progress;
        method.bloat.finished = p.finished;
        method.bloat.cancelled = p.cancelled;
        method.bloat.ping_target = Some(b.ping_target.clone());
        method.bloat.settings = b.settings.as_ref().map(|c| BloatSettings {
            phase_secs: c.phase_secs,
            down_limit_mbps: c.down_limit_mbps,
            up_limit_mbps: c.up_limit_mbps,
            combined: c.combined,
        });
        let ph = |x: &Option<crate::net_bloat::PhaseResult>| {
            x.as_ref().map(|r| PhaseObs { median_ms: r.median_ms.and_then(fin), samples: r.samples as u64 })
        };
        observed.bloat = Some(BloatObs {
            idle: ph(&p.idle),
            download: ph(&p.download),
            upload: ph(&p.upload),
            grade: p.grade.clone(),
            added_ms: p.added_ms.and_then(fin),
        });
    }

    if let Source::Done(p) = &input.conn {
        if p.error.is_none() && !p.public_samples.is_empty() {
            let obs = |s: &crate::net_check::TargetStats| TargetObs {
                sent: s.sent as u64,
                replies: s.replies as u64,
                median_ms: s.median_ms.and_then(fin),
                p95_ms: s.p95_ms.and_then(fin),
                jitter_ms: s.jitter_ms.and_then(fin),
                spikes: s.spikes as u64,
            };
            method.conn = Some(ConnMethod {
                public: p.public.clone(),
                interval_ms: crate::net_check::INTERVAL_MS,
                secs: p.secs,
                cancelled: p.cancelled,
                router_measured: p.router.is_some(),
                wifi: p.wifi,
                home_router: p.home_router,
            });
            observed.conn = Some(ConnObs {
                router: p.router_stats().as_ref().map(obs),
                public: obs(&p.public_stats()),
                reading: mask_local_addresses(&p.reading().headline),
            });
        }
    }

    method.adapters = RunState::of(&input.adapters);
    let config = match &input.adapters {
        Source::Done(list) => config_of(list),
        _ => Config::default(),
    };

    SavedReport {
        version: FORMAT_VERSION,
        id: make_id(now, &input.generated_at, &markdown),
        saved_at: now,
        generated_at: input.generated_at.clone(),
        label: clean_label(&input.generated_at),
        method,
        observed,
        config,
        // The saved copy names no local addresses (audit V2).
        markdown: mask_local_addresses(&markdown),
    }
}

/// The report text with local network addresses (router, hops, this PC)
/// replaced by "(local address)" (audit V2). Public addresses stay: they
/// name the servers that were measured.
pub(crate) fn mask_local_addresses(text: &str) -> String {
    let is_part = |c: char| c.is_ascii_hexdigit() || c == '.' || c == ':' || c == '%';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find(is_part) {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        let len = tail.find(|c: char| !is_part(c)).unwrap_or(tail.len());
        let run = &tail[..len];
        // A sentence's full stop or a label's colon isn't part of the address.
        let core = run.trim_end_matches(['.', ':']);
        match public_or_placeholder(core) {
            Some(p) if p.starts_with("local") => {
                out.push_str("(local address)");
                out.push_str(&run[core.len()..]);
            }
            _ => out.push_str(run),
        }
        rest = &tail[len..];
    }
    out.push_str(rest);
    out
}

fn fin(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

fn config_of(list: &[AdapterInfo]) -> Config {
    let up: Vec<&AdapterInfo> = list.iter().filter(|a| a.status.trim().eq_ignore_ascii_case("up")).collect();
    // Same rule as the report: the adapter with the default route, else the first one that is up.
    let primary = list.iter().find(|a| a.is_primary).or_else(|| up.first().copied());
    let mut dns_servers: Vec<String> = Vec::new();
    for a in &up {
        for s in &a.dns_servers {
            if let Some(v) = public_or_placeholder(s) {
                if !dns_servers.contains(&v) {
                    dns_servers.push(v);
                }
            }
        }
    }
    let parsed = |a: &&AdapterInfo, v6: bool| -> bool {
        let addrs = if v6 { &a.ipv6 } else { &a.ipv4 };
        addrs.iter().filter_map(|s| parse_ip(s)).any(|ip| match ip {
            IpAddr::V4(_) => !v6,
            IpAddr::V6(x) => v6 && (x.segments()[0] & 0xffc0) != 0xfe80,
        })
    };
    Config {
        read: true,
        primary: primary.map(|a| AdapterCfg {
            name: a.name.clone(),
            description: a.description.clone(),
            media: a.media.clone(),
            wifi: is_wifi(a),
            link_speed: a.link_speed.clone(),
            duplex: a.duplex.clone(),
            driver_version: a.driver_version.clone(),
        }),
        gateway_count: primary.map(|a| a.gateways.len() as u32),
        dns_servers,
        has_ipv4: Some(up.iter().any(|a| parsed(a, false))),
        has_ipv6: Some(up.iter().any(|a| parsed(a, true))),
    }
}

fn parse_ip(s: &str) -> Option<IpAddr> {
    let s = s.trim();
    let s = s.split('%').next().unwrap_or(s); // zone index
    s.parse().ok()
}

/// A DNS server address to store: public addresses as they are, private /
/// loopback / link-local / unique-local ones as a placeholder, anything that
/// isn't an address dropped.
fn public_or_placeholder(s: &str) -> Option<String> {
    let ip = parse_ip(s)?;
    let local = match ip {
        IpAddr::V4(v) => {
            let o = v.octets();
            v.is_private()
                || v.is_loopback()
                || v.is_link_local()
                || v.is_unspecified()
                || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        IpAddr::V6(v) => {
            let s0 = v.segments()[0];
            v.is_loopback() || v.is_unspecified() || (s0 & 0xffc0) == 0xfe80 || (s0 & 0xfe00) == 0xfc00
        }
    };
    Some(if local {
        match ip {
            IpAddr::V4(_) => "local network address (IPv4)".into(),
            IpAddr::V6(_) => "local network address (IPv6)".into(),
        }
    } else {
        ip.to_string()
    })
}

/// FNV-1a 64.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for b in p.iter().chain(&[0xffu8]) {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    h
}

fn make_id(now: u64, generated_at: &str, markdown: &str) -> String {
    format!("nr-{now}-{:016x}", fnv(&[&now.to_le_bytes(), generated_at.as_bytes(), markdown.as_bytes()]))
}

/// `nr-<1..20 digits>-<16 lowercase hex>`: the only ids used as file names.
pub fn valid_id(id: &str) -> bool {
    let Some(rest) = id.strip_prefix("nr-") else { return false };
    let Some((digits, hex)) = rest.split_once('-') else { return false };
    (1..=20).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && hex.len() == 16
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Trimmed, single line, no control characters, at most `MAX_LABEL_CHARS`.
fn clean_label(s: &str) -> String {
    let one: String = s.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    one.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_LABEL_CHARS).collect()
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

/// `<data dir>/network-reports`.
pub fn dir() -> PathBuf {
    crate::util::data_dir().join("network-reports")
}

fn path_of(dir: &Path, id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err("Invalid report id.".into());
    }
    Ok(dir.join(format!("{id}.json")))
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    crate::safe_fs::replace_file(path, bytes).map_err(|e| format!("Could not write the saved report: {e}"))
}

/// Read one report file. Err is a user-facing reason; newer versions are refused.
fn read_file(path: &Path) -> Result<SavedReport, String> {
    let meta = fs::metadata(path).map_err(|e| format!("could not be read ({e})"))?;
    if meta.len() > MAX_FILE_BYTES {
        return Err("is too large to be a saved report".into());
    }
    let text = fs::read_to_string(path).map_err(|e| format!("could not be read ({e})"))?;
    let value: serde_json::Value =
        serde_json::from_str(&crate::backup::strip_bom(text)).map_err(|_| "is damaged (not valid JSON)".to_string())?;
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    if version > FORMAT_VERSION as u64 {
        return Err(format!("was saved by a newer version of Warden (format {version}); it is left untouched"));
    }
    serde_json::from_value(value).map_err(|_| "is damaged (not a saved network report)".to_string())
}

/// Save a new report. Refuses to replace an existing file with the same id.
pub fn save(dir: &Path, r: &SavedReport) -> Result<(), String> {
    let path = path_of(dir, &r.id)?;
    let _g = lock();
    fs::create_dir_all(dir).map_err(|e| format!("Could not create the reports folder: {e}"))?;
    if path.exists() {
        return Err("This report is already saved.".into());
    }
    let mut r = r.clone();
    r.version = FORMAT_VERSION;
    r.label = clean_label(&r.label);
    let json = serde_json::to_vec_pretty(&r).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)
}

/// Saved reports, newest first, plus notes about files that were skipped and
/// about the number of saved reports.
pub fn list(dir: &Path) -> (Vec<SavedReport>, Vec<String>) {
    let mut out = Vec::new();
    let mut notes = Vec::new();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (out, notes),
        Err(e) => {
            notes.push(format!("The saved reports folder could not be read ({e})."));
            return (out, notes);
        }
    };
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        // Only `<valid id>.json`; temporary and foreign files are ignored.
        let Some(stem) = name.strip_suffix(".json").filter(|s| valid_id(s)) else { continue };
        match read_file(&e.path()) {
            Ok(r) if r.id == stem => out.push(r),
            Ok(_) => notes.push(format!("Skipped {name}: its content belongs to a different report id.")),
            Err(why) => notes.push(format!("Skipped {name}: it {why}.")),
        }
    }
    out.sort_by(|a, b| b.saved_at.cmp(&a.saved_at).then_with(|| b.id.cmp(&a.id)));
    if out.len() > MAX_KEPT {
        notes.push(format!(
            "{} saved network reports (more than {MAX_KEPT}). Warden doesn't delete old ones by itself; delete the \
             ones you no longer need.",
            out.len()
        ));
    }
    notes.sort();
    (out, notes)
}

/// Delete one saved report (any file named after a valid id, readable or not).
pub fn delete(dir: &Path, id: &str) -> Result<(), String> {
    let path = path_of(dir, id)?;
    let _g = lock();
    fs::remove_file(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => "That saved report no longer exists.".to_string(),
        _ => format!("Could not delete the saved report: {e}"),
    })
}

/// Change a report's label. Refuses files from a newer Warden.
pub fn rename(dir: &Path, id: &str, label: &str) -> Result<SavedReport, String> {
    let path = path_of(dir, id)?;
    let _g = lock();
    if !path.exists() {
        return Err("That saved report no longer exists.".into());
    }
    let mut r = read_file(&path).map_err(|why| format!("Can't rename: the file {why}."))?;
    if r.id != id {
        return Err("Can't rename: the file belongs to a different report id.".into());
    }
    r.label = clean_label(label);
    let json = serde_json::to_vec_pretty(&r).map_err(|e| e.to_string())?;
    write_atomic(&path, &json)?;
    Ok(r)
}

/// Delete every saved report (only `<valid id>.json` files; anything else in
/// the folder is left alone). Returns how many were deleted.
pub fn delete_all(dir: &Path) -> Result<usize, String> {
    let _g = lock();
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("Could not read the saved reports folder: {e}")),
    };
    let mut n = 0;
    let mut failed = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.strip_suffix(".json").is_some_and(valid_id) {
            match fs::remove_file(e.path()) {
                Ok(()) => n += 1,
                Err(err) => failed.push(format!("{name} ({err})")),
            }
        }
    }
    if failed.is_empty() {
        Ok(n)
    } else {
        let n = crate::util::count(n, "saved report", "saved reports");
        Err(format!("Deleted {n}; could not delete {}.", failed.join(", ")))
    }
}

// ---------------------------------------------------------------------------
// Compare (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Better,
    Worse,
    /// Within the noise threshold.
    Similar,
    /// Not measured in both, measured differently, or too few samples.
    NotComparable,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub metric: String,
    /// Display value ("14 ms", "not measured").
    pub older: String,
    pub newer: String,
    pub direction: Direction,
    /// Why this direction (threshold, or why it isn't comparable).
    pub note: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Diff {
    pub config_changes: Vec<String>,
    pub method_differences: Vec<String>,
    pub observed_changes: Vec<Change>,
    pub summary: String,
}

/// Compare two saved reports (`older` first). Pure.
pub fn compare(older: &SavedReport, newer: &SavedReport) -> Diff {
    let mut d = Diff { config_changes: config_changes(&older.config, &newer.config), ..Default::default() };
    // The adapter details can be from another moment than the check: what the
    // check itself ran over counts too.
    let wifi = |r: &SavedReport| r.method.conn.as_ref().and_then(|c| c.wifi);
    if let (Some(o), Some(n)) = (wifi(older), wifi(newer)) {
        if o != n && !d.config_changes.iter().any(|c| c.starts_with(CONNECTION_TYPE_CHANGED)) {
            let kind = |w: bool| if w { "Wi-Fi" } else { "a wired connection" };
            d.config_changes.push(format!(
                "The connection check used {} in the older report and {} in the newer one.",
                kind(o),
                kind(n)
            ));
        }
    }
    latency_changes(older, newer, &mut d);
    conn_changes(older, newer, &mut d);
    dns_changes(older, newer, &mut d);
    bloat_changes(older, newer, &mut d);
    trace_changes(older, newer, &mut d);
    if older.config.read != newer.config.read {
        d.method_differences.push(format!(
            "Adapter information was read only in the {} report, so configuration changes can't be checked.",
            if older.config.read { "older" } else { "newer" }
        ));
    }
    d.summary = summary(older, newer, &d);
    d
}

const CONNECTION_TYPE_CHANGED: &str = "Connection type changed";

/// What to say when `compare` lists no configuration change.
pub fn no_config_changes(older: &SavedReport, newer: &SavedReport) -> &'static str {
    if older.config.read && newer.config.read {
        "No configuration change was recorded between them."
    } else {
        "Configuration changes couldn't be checked."
    }
}

/// A test that wasn't run again between two reports is in both. Its times are
/// fractions of a millisecond, so two separate runs don't match exactly.
fn not_same_run<T: PartialEq>(older: &T, newer: &T, time: Option<f64>) -> Result<(), String> {
    if time.is_some() && older == newer {
        Err("The same measurement is in both reports, so there is nothing to compare.".into())
    } else {
        Ok(())
    }
}

fn fmt_ms(v: f64) -> String {
    if v.abs() < 10.0 {
        format!("{v:.1} ms")
    } else {
        format!("{v:.0} ms")
    }
}

fn only_in(older: bool) -> &'static str {
    if older {
        "Measured only in the older report."
    } else {
        "Measured only in the newer report."
    }
}

/// A lower-is-better measurement compared with a noise threshold of
/// max(`abs_min`, `rel` × older value). `gate` = Err(reason) makes it not comparable.
fn judge(
    metric: String,
    older: Option<f64>,
    newer: Option<f64>,
    abs_min: f64,
    rel: f64,
    gate: Result<(), String>,
    fmt: fn(f64) -> String,
) -> Change {
    let show = |v: Option<f64>| v.map(fmt).unwrap_or_else(|| "not measured".into());
    let mut c = Change {
        metric,
        older: show(older),
        newer: show(newer),
        direction: Direction::NotComparable,
        note: String::new(),
    };
    match (older, newer, gate) {
        (_, _, Err(why)) => c.note = why,
        (None, None, _) => c.note = "Not measured in either report.".into(),
        (Some(_), None, _) => c.note = only_in(true).into(),
        (None, Some(_), _) => c.note = only_in(false).into(),
        (Some(o), Some(n), Ok(())) => {
            let thr = abs_min.max(rel * o.abs());
            let diff = n - o;
            if diff.abs() <= thr {
                c.direction = Direction::Similar;
                c.note = format!("Difference within the noise threshold ({}).", fmt(thr));
            } else {
                c.direction = if diff < 0.0 { Direction::Better } else { Direction::Worse };
                c.note = format!(
                    "{} by {} (more than the noise threshold of {}).",
                    if diff < 0.0 { "Lower" } else { "Higher" },
                    fmt(diff.abs()),
                    fmt(thr)
                );
            }
        }
    }
    c
}

fn same_target(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

fn latency_changes(older: &SavedReport, newer: &SavedReport, d: &mut Diff) {
    let (om, nm) = (older.method.ping.as_ref(), newer.method.ping.as_ref());
    let (ol, nl) = (older.observed.latency.as_ref(), newer.observed.latency.as_ref());
    if om.is_none() && nm.is_none() {
        return;
    }
    // Why the latency figures are not like for like (method), if they aren't.
    let mut method_gate: Result<(), String> = Ok(());
    match (om, nm) {
        (Some(o), Some(n)) => {
            if !same_target(&o.target, &n.target) {
                d.method_differences.push(format!(
                    "Latency was measured to {} in the older report and to {} in the newer one, so latency figures \
                     are not compared like for like.",
                    o.target, n.target
                ));
                method_gate = Err("Different endpoints: not comparable like for like.".into());
            } else if o.interval_ms != n.interval_ms && o.interval_ms != 0 && n.interval_ms != 0 {
                d.method_differences.push(format!(
                    "Latency samples were taken every {} ms in the older report and every {} ms in the newer one, \
                     so latency figures are not compared like for like.",
                    o.interval_ms, n.interval_ms
                ));
                method_gate = Err("Different sampling interval: not comparable like for like.".into());
            } else {
                let (lo, hi) = (o.samples.min(n.samples) as f64, o.samples.max(n.samples) as f64);
                if lo > 0.0 && hi / lo >= SAMPLE_RATIO_LIMIT {
                    d.method_differences.push(format!(
                        "The older report has {} latency samples and the newer one {}. Runs of very different \
                         length are not compared like for like.",
                        o.samples, n.samples
                    ));
                    method_gate = Err("Very different sample counts: not comparable like for like.".into());
                }
            }
        }
        (Some(_), None) => {
            d.method_differences.push("The latency monitor had samples only in the older report.".into())
        }
        (None, Some(_)) => {
            d.method_differences.push("The latency monitor had samples only in the newer report.".into())
        }
        (None, None) => {}
    }
    let target = nm.or(om).map(|m| m.target.as_str()).unwrap_or_default();
    let counts = (ol.map(|l| l.count).unwrap_or(0), nl.map(|l| l.count).unwrap_or(0));
    let min_gate = |min: u64| -> Result<(), String> {
        method_gate.clone()?;
        not_same_run(&ol, &nl, ol.and_then(|l| l.avg_ms))?;
        if ol.is_some() && nl.is_some() && (counts.0 < min || counts.1 < min) {
            return Err(format!(
                "Too few samples to compare ({} and {}; at least {min} in each are needed).",
                counts.0, counts.1
            ));
        }
        Ok(())
    };
    let label = |what: &str| match (om, nm) {
        (Some(o), Some(n)) if !same_target(&o.target, &n.target) => format!("{what} (ICMP, different endpoints)"),
        _ => format!("{what} to {target} (ICMP)"),
    };
    d.observed_changes.push(judge(
        label("Average latency"),
        ol.and_then(|l| l.avg_ms),
        nl.and_then(|l| l.avg_ms),
        2.0,
        0.15,
        min_gate(MIN_LATENCY_SAMPLES),
        fmt_ms,
    ));
    // Jitter is noisier than the average: a wider threshold.
    d.observed_changes.push(judge(
        label("Jitter"),
        ol.and_then(|l| l.jitter_ms),
        nl.and_then(|l| l.jitter_ms),
        3.0,
        0.30,
        min_gate(MIN_LATENCY_SAMPLES),
        fmt_ms,
    ));
    let mut loss = judge(
        label("ICMP echoes without a reply"),
        ol.map(|l| l.loss_pct),
        nl.map(|l| l.loss_pct),
        1.0,
        0.0,
        min_gate(MIN_LOSS_SAMPLES),
        |v| format!("{v:.1}%"),
    );
    // Loss differences are percentage points, not percent of the older value.
    loss.note = loss.note.replace('%', " percentage points");
    if loss.direction != Direction::NotComparable {
        loss.note.push_str(" Not game packet loss: the endpoint or a router may limit ICMP.");
    }
    d.observed_changes.push(loss);
}

/// Connection check (0.8): both targets, with the noise limits of the
/// before/after procedure (research section 5): typical max(2 ms, 15%),
/// jitter max(3 ms, 30%), 95th percentile max(5 ms, 25%); no-reply rates
/// differ only when their 95% intervals don't overlap.
fn conn_changes(older: &SavedReport, newer: &SavedReport, d: &mut Diff) {
    let (om, nm) = (older.method.conn.as_ref(), newer.method.conn.as_ref());
    let (oo, no) = (older.observed.conn.as_ref(), newer.observed.conn.as_ref());
    let (Some(om), Some(nm), Some(oo), Some(no)) = (om, nm, oo, no) else {
        if om.is_some() != nm.is_some() {
            d.method_differences.push(format!(
                "The connection check ran only in the {} report.",
                if om.is_some() { "older" } else { "newer" }
            ));
        }
        return;
    };
    let gate: Result<(), String> = if !same_target(&om.public, &nm.public) {
        d.method_differences.push(format!(
            "The connection check used {} in the older report and {} in the newer one, so its public figures are not \
             compared like for like.",
            om.public, nm.public
        ));
        Err("Different endpoints: not comparable like for like.".into())
    } else if om.interval_ms != nm.interval_ms {
        Err("Different sampling interval: not comparable like for like.".into())
    } else {
        not_same_run(&(&oo.router, &oo.public), &(&no.router, &no.public), oo.public.median_ms)
    };
    // "Your router" only when both checks confirmed it; a VPN's first hop is not the home network.
    let hop =
        if om.home_router == Some(true) && nm.home_router == Some(true) { "your router" } else { "the first hop" };
    let pairs =
        [(hop, oo.router.as_ref(), no.router.as_ref()), (nm.public.as_str(), Some(&oo.public), Some(&no.public))];
    for (name, o, n) in pairs {
        let (Some(o), Some(n)) = (o, n) else {
            if name == hop && (o.is_some() || n.is_some()) {
                d.method_differences.push(format!(
                    "The router or first hop was measured only in the {} report.",
                    if o.is_some() { "older" } else { "newer" }
                ));
            }
            continue;
        };
        let g = gate.clone().and_then(|()| {
            let (lo, hi) = (o.sent.min(n.sent), o.sent.max(n.sent));
            if lo < MIN_CONN_SAMPLES {
                Err(format!(
                    "Too few echoes to compare ({} and {}; at least {MIN_CONN_SAMPLES} in each are needed: run the \
                     check for a minute or longer).",
                    o.sent, n.sent
                ))
            } else if hi as f64 / lo as f64 >= SAMPLE_RATIO_LIMIT {
                Err("Very different check lengths: not comparable like for like.".into())
            } else {
                Ok(())
            }
        });
        let label = |what: &str| format!("Connection check: {what} to {name} (ICMP)");
        d.observed_changes.push(judge(
            label("typical latency"),
            o.median_ms,
            n.median_ms,
            2.0,
            0.15,
            g.clone(),
            fmt_ms,
        ));
        d.observed_changes.push(judge(label("jitter"), o.jitter_ms, n.jitter_ms, 3.0, 0.30, g.clone(), fmt_ms));
        d.observed_changes.push(judge(label("95th percentile"), o.p95_ms, n.p95_ms, 5.0, 0.25, g.clone(), fmt_ms));
        d.observed_changes.push(loss_change(label("echoes without a reply"), o, n, g));
    }
}

/// Fewest echoes per target before connection checks are compared (50 s).
const MIN_CONN_SAMPLES: u64 = 100;

/// No-reply rates compared by their 95% intervals: different only when the
/// intervals don't overlap.
fn loss_change(metric: String, o: &TargetObs, n: &TargetObs, gate: Result<(), String>) -> Change {
    use crate::net_check::loss_interval;
    let rate = |t: &TargetObs| {
        let lost = t.sent.saturating_sub(t.replies) as usize;
        (lost as f64 * 100.0 / (t.sent.max(1)) as f64, loss_interval(lost, t.sent as usize))
    };
    let ((op, oci), (np, nci)) = (rate(o), rate(n));
    let mut c = Change {
        metric,
        older: format!("{op:.1}%"),
        newer: format!("{np:.1}%"),
        direction: Direction::NotComparable,
        note: String::new(),
    };
    if let Err(why) = gate {
        c.note = why;
        return c;
    }
    let iv = |ci: (f64, f64)| format!("{:.1} to {:.1}%", ci.0, ci.1);
    if nci.1 < oci.0 {
        c.direction = Direction::Better;
    } else if nci.0 > oci.1 {
        c.direction = Direction::Worse;
    } else {
        c.direction = Direction::Similar;
    }
    c.note = format!(
        "95% intervals: {} before, {} after ({}). Not game packet loss: the endpoint or a router may limit ICMP.",
        iv(oci),
        iv(nci),
        if c.direction == Direction::Similar { "they overlap" } else { "they don't overlap" }
    );
    c
}

fn dns_changes(older: &SavedReport, newer: &SavedReport, d: &mut Diff) {
    let (o, n) = (older.method.dns.state.done(), newer.method.dns.state.done());
    match (o, n) {
        (false, false) => return,
        (true, false) | (false, true) => {
            d.method_differences.push(format!(
                "The DNS benchmark finished only in the {} report, so DNS lookups are not compared.",
                if o { "older" } else { "newer" }
            ));
            return;
        }
        (true, true) => {}
    }
    let only = |a: &[DnsObs], b: &[DnsObs]| -> Vec<String> {
        a.iter().filter(|x| !b.iter().any(|y| y.name == x.name)).map(|x| x.name.clone()).collect()
    };
    let only_old = only(&older.observed.dns, &newer.observed.dns);
    let only_new = only(&newer.observed.dns, &older.observed.dns);
    if !only_old.is_empty() {
        d.method_differences.push(format!("Resolvers tested only in the older report: {}.", only_old.join(", ")));
    }
    if !only_new.is_empty() {
        d.method_differences.push(format!("Resolvers tested only in the newer report: {}.", only_new.join(", ")));
    }
    for a in &older.observed.dns {
        let Some(b) = newer.observed.dns.iter().find(|b| b.name == a.name) else { continue };
        let times = |x: &DnsObs| (x.cached_ms, x.uncached_ms);
        let gate = not_same_run(&times(a), &times(b), a.cached_ms.or(a.uncached_ms));
        d.observed_changes.push(judge(
            format!("DNS cached lookup, {}", a.name),
            a.cached_ms,
            b.cached_ms,
            5.0,
            0.20,
            gate.clone(),
            fmt_ms,
        ));
        d.observed_changes.push(judge(
            format!("DNS uncached lookup, {}", a.name),
            a.uncached_ms,
            b.uncached_ms,
            5.0,
            0.20,
            gate,
            fmt_ms,
        ));
    }
}

fn grade_rank(g: &str) -> Option<u8> {
    ["A+", "A", "B", "C", "D", "F"].iter().position(|x| *x == g.trim()).map(|i| i as u8)
}

fn bloat_changes(older: &SavedReport, newer: &SavedReport, d: &mut Diff) {
    let (om, nm) = (&older.method.bloat, &newer.method.bloat);
    let (ob, nb) = match (older.observed.bloat.as_ref(), newer.observed.bloat.as_ref()) {
        (None, None) => return,
        (Some(ob), Some(nb)) => (ob, nb),
        (ob, _) => {
            d.method_differences.push(format!(
                "The bufferbloat test ran only in the {} report, so latency under load is not compared.",
                if ob.is_some() { "older" } else { "newer" }
            ));
            return;
        }
    };
    let ot = om.ping_target.clone().unwrap_or_default();
    let nt = nm.ping_target.clone().unwrap_or_default();
    let mut gate: Result<(), String> = Ok(());
    if !same_target(&ot, &nt) {
        d.method_differences.push(format!(
            "The bufferbloat test pinged {ot} in the older report and {nt} in the newer one, so its results are not \
             compared like for like."
        ));
        gate = Err("Different endpoints: not comparable like for like.".into());
    }
    if let (Some(a), Some(b)) = (&om.settings, &nm.settings) {
        if a != b {
            d.method_differences.push(format!(
                "The bufferbloat test used different settings, so its results are not compared like for like. Older: \
                 {}. Newer: {}.",
                a.text(),
                b.text()
            ));
            if gate.is_ok() {
                gate = Err("Different test settings: not comparable like for like.".into());
            }
        }
    }
    gate = gate.and_then(|()| not_same_run(ob, nb, ob.idle.as_ref().and_then(|p| p.median_ms)));
    if om.cancelled || nm.cancelled {
        d.method_differences.push(format!(
            "The bufferbloat test was cancelled in the {} report; only phases that finished in both are compared, \
             and the grade is not.",
            match (om.cancelled, nm.cancelled) {
                (true, true) => "older and the newer",
                (true, false) => "older",
                _ => "newer",
            }
        ));
    }
    let phases: [(&str, &Option<PhaseObs>, &Option<PhaseObs>); 3] =
        [("idle", &ob.idle, &nb.idle), ("download", &ob.download, &nb.download), ("upload", &ob.upload, &nb.upload)];
    for (name, a, b) in phases {
        if a.is_none() && b.is_none() {
            continue;
        }
        let g = gate.clone().and_then(|_| match (a, b) {
            (Some(a), Some(b)) if a.samples < MIN_PHASE_SAMPLES || b.samples < MIN_PHASE_SAMPLES => Err(format!(
                "Too few samples to compare ({} and {}; at least {MIN_PHASE_SAMPLES} in each are needed).",
                a.samples, b.samples
            )),
            _ => Ok(()),
        });
        d.observed_changes.push(judge(
            format!("Latency under load, {name} phase median (ICMP)"),
            a.as_ref().and_then(|p| p.median_ms),
            b.as_ref().and_then(|p| p.median_ms),
            5.0,
            0.20,
            g,
            fmt_ms,
        ));
    }
    let g = gate.and_then(|_| {
        if om.cancelled || nm.cancelled {
            Err("A cancelled run has no complete grade.".into())
        } else {
            Ok(())
        }
    });
    let mut c = judge("Bufferbloat: added latency under load".into(), ob.added_ms, nb.added_ms, 10.0, 0.25, g, fmt_ms);
    let with_grade = |grade: &Option<String>, v: String| match grade {
        Some(g) if grade_rank(g).is_some() => format!("{v} (grade {})", g.trim()),
        _ => v,
    };
    c.older = with_grade(&ob.grade, c.older);
    c.newer = with_grade(&nb.grade, c.newer);
    d.observed_changes.push(c);
}

fn trace_changes(older: &SavedReport, newer: &SavedReport, d: &mut Diff) {
    let (ot, nt) = match (older.observed.trace.as_ref(), newer.observed.trace.as_ref()) {
        (None, None) => return,
        (Some(ot), Some(nt)) => (ot, nt),
        (ot, _) => {
            d.method_differences.push(format!(
                "A traceroute ran only in the {} report, so first-hop and route results are not compared.",
                if ot.is_some() { "older" } else { "newer" }
            ));
            return;
        }
    };
    let otg = older.method.trace.target.clone().unwrap_or_default();
    let ntg = newer.method.trace.target.clone().unwrap_or_default();
    let same = same_target(&otg, &ntg);
    if !same {
        d.method_differences.push(format!(
            "The traceroute went to {otg} in the older report and to {ntg} in the newer one. The first hop (usually \
             your router) is still compared; the route length is not."
        ));
    }
    let rerun = not_same_run(ot, nt, ot.first_hop_avg_ms);
    let g = if rerun.is_err() {
        rerun.clone()
    } else if ot.first_hop_replies < MIN_FIRST_HOP_REPLIES || nt.first_hop_replies < MIN_FIRST_HOP_REPLIES {
        Err(format!(
            "Too few first-hop replies to compare ({} and {}; at least {MIN_FIRST_HOP_REPLIES} in each are needed).",
            ot.first_hop_replies, nt.first_hop_replies
        ))
    } else {
        Ok(())
    };
    let mut c = judge(
        "First hop (usually your router), average reply (ICMP)".into(),
        ot.first_hop_avg_ms,
        nt.first_hop_avg_ms,
        5.0,
        0.50,
        g,
        fmt_ms,
    );
    if c.direction != Direction::NotComparable {
        c.note.push_str(" Based on only a few traceroute probes; routers answer ICMP to themselves at low priority.");
    }
    d.observed_changes.push(c);
    if same && (ot.reached_in.is_some() || nt.reached_in.is_some()) {
        let show = |v: Option<u32>| {
            v.map(|h| crate::util::count(h as usize, "hop", "hops")).unwrap_or_else(|| "not reached".into())
        };
        let equal = ot.reached_in == nt.reached_in;
        d.observed_changes.push(Change {
            metric: format!("Route length to {ntg}"),
            older: show(ot.reached_in),
            newer: show(nt.reached_in),
            direction: if equal && rerun.is_ok() { Direction::Similar } else { Direction::NotComparable },
            note: if let Err(why) = rerun {
                why
            } else if equal {
                "Same number of hops.".into()
            } else {
                "The route differs; a different route length is not better or worse by itself.".into()
            },
        });
    }
}

fn config_changes(o: &Config, n: &Config) -> Vec<String> {
    let mut out = Vec::new();
    if !o.read || !n.read {
        return out;
    }
    let opt = |v: &Option<String>| v.clone().unwrap_or_else(|| "not reported".into());
    match (&o.primary, &n.primary) {
        (Some(a), Some(b)) => {
            let label = |x: &AdapterCfg| {
                if x.description.is_empty() || x.description == x.name {
                    x.name.clone()
                } else {
                    format!("{} ({})", x.name, x.description)
                }
            };
            let same_adapter = a.name == b.name && a.description == b.description;
            if !same_adapter {
                out.push(format!("Primary adapter changed from {} to {}.", label(a), label(b)));
            }
            if a.wifi != b.wifi {
                let kind = |w: bool| if w { "Wi-Fi" } else { "wired (or other non-Wi-Fi)" };
                out.push(format!("{CONNECTION_TYPE_CHANGED} from {} to {}.", kind(a.wifi), kind(b.wifi)));
            }
            if same_adapter {
                if a.link_speed != b.link_speed {
                    out.push(format!("Link speed changed from {} to {}.", opt(&a.link_speed), opt(&b.link_speed)));
                }
                if a.duplex != b.duplex {
                    out.push(format!("Duplex changed from {} to {}.", opt(&a.duplex), opt(&b.duplex)));
                }
                if a.driver_version != b.driver_version {
                    out.push(format!(
                        "Network driver version changed from {} to {}.",
                        opt(&a.driver_version),
                        opt(&b.driver_version)
                    ));
                }
            }
        }
        (Some(_), None) => out.push("No active adapter was identified in the newer report.".into()),
        (None, Some(_)) => out.push("No active adapter was identified in the older report.".into()),
        (None, None) => {}
    }
    if o.gateway_count != n.gateway_count {
        let s = |v: Option<u32>| v.map(|c| c.to_string()).unwrap_or_else(|| "unknown".into());
        out.push(format!("Number of gateways changed from {} to {}.", s(o.gateway_count), s(n.gateway_count)));
    }
    if o.dns_servers != n.dns_servers {
        let s = |v: &Vec<String>| if v.is_empty() { "none".to_string() } else { v.join(", ") };
        out.push(format!("Configured DNS servers changed from {} to {}.", s(&o.dns_servers), s(&n.dns_servers)));
    }
    for (name, a, b) in [("IPv4", o.has_ipv4, n.has_ipv4), ("IPv6", o.has_ipv6, n.has_ipv6)] {
        match (a, b) {
            (Some(false), Some(true)) => out.push(format!("An {name} address appeared.")),
            (Some(true), Some(false)) => out.push(format!("The {name} address disappeared.")),
            _ => {}
        }
    }
    out
}

fn summary(older: &SavedReport, newer: &SavedReport, d: &Diff) -> String {
    let pick = |dir: Direction| -> Vec<String> {
        d.observed_changes.iter().filter(|c| c.direction == dir).map(|c| lower_first(&c.metric)).collect()
    };
    let (better, worse, similar) = (pick(Direction::Better), pick(Direction::Worse), pick(Direction::Similar));
    let mut s: Vec<String> = Vec::new();
    if d.observed_changes.is_empty() {
        s.push("Neither report has a measurement that the other also has.".into());
    } else if better.is_empty() && worse.is_empty() && similar.is_empty() {
        s.push("No measurement could be compared like for like.".into());
    } else {
        if !worse.is_empty() {
            s.push(format!("Worse in the newer report: {}.", worse.join("; ")));
        }
        if !better.is_empty() {
            s.push(format!("Better in the newer report: {}.", better.join("; ")));
        }
        if better.is_empty() && worse.is_empty() {
            s.push("The measurements that could be compared were similar in both reports.".into());
        }
    }
    let differs = !better.is_empty() || !worse.is_empty();
    match d.config_changes.len() {
        0 => {}
        n => {
            let first = d.config_changes[0].trim_end_matches('.');
            let more = if n > 1 { format!(", and {} more", n - 1) } else { String::new() };
            if differs {
                s.push(format!(
                    "The configuration also changed between them ({}{more}), so the two can't be separated.",
                    lower_first(first)
                ));
            } else {
                s.push(format!("The configuration changed between them ({}{more}).", lower_first(first)));
            }
        }
    }
    if !(older.config.read && newer.config.read) {
        s.push(
            "Adapter information is missing from at least one report, so configuration changes can't be checked."
                .into(),
        );
    }
    if !d.method_differences.is_empty() {
        s.push(
            "Some tests were run differently or in only one report; those results are not compared like for like."
                .into(),
        );
    }
    if d.observed_changes.iter().any(|c| c.metric.contains("(ICMP")) {
        s.push("Latency here is ICMP to public endpoints, not latency to a game server.".into());
    }
    s.join(" ")
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::store::tests::TempDir;
    use crate::net_bloat::{BloatProgress, PhaseResult};
    use crate::net_dns::DnsResult;
    use crate::net_ping::PingStats;
    use crate::net_trace::{Hop, TraceProgress};
    use crate::netreport::{BloatInput, PingInput};

    const MAC: &str = "AA-BB-CC-DD-EE-FF";
    const MY_V4: &str = "192.168.1.23";
    const MY_V6: &str = "2001:db8:1234:5678:9abc:def0:1234:5678";
    const GW: &str = "192.168.1.254";

    fn empty() -> ReportInput {
        ReportInput {
            generated_at: "2026-12-12 14:03".into(),
            ping: None,
            dns: Source::NotRun,
            trace: Source::NotRun,
            bloat: Source::NotRun,
            adapters: Source::NotRun,
            conn: Source::NotRun,
        }
    }

    fn adapter() -> AdapterInfo {
        AdapterInfo {
            name: "Ethernet".into(),
            description: "Realtek PCIe 2.5GbE".into(),
            status: "Up".into(),
            link_speed: Some("1 Gbps".into()),
            media: Some("802.3".into()),
            ipv4: vec![MY_V4.into()],
            ipv6: vec![MY_V6.into(), "fe80::1234".into()],
            gateways: vec![GW.into(), "fe80::1".into()],
            dns_servers: vec!["1.1.1.1".into(), "192.168.1.1".into(), "fe80::1".into(), "junk".into()],
            mac: Some(MAC.into()),
            duplex: Some("Full".into()),
            driver_version: Some("10.1.0".into()),
            is_primary: true,
        }
    }

    fn dns(name: &str, cached: f64, uncached: f64) -> DnsResult {
        DnsResult {
            name: name.into(),
            primary: "1.1.1.1".into(),
            v4: vec![],
            v6: vec![],
            cached_ms: Some(cached),
            uncached_ms: Some(uncached),
            jitter_ms: 1.0,
            loss_pct: 0.0,
            score: cached + uncached,
            is_current: false,
        }
    }

    fn phase(median: f64, samples: usize) -> PhaseResult {
        PhaseResult { median_ms: Some(median), samples, ..Default::default() }
    }

    fn full(avg: f64, count: usize) -> ReportInput {
        ReportInput {
            generated_at: "2026-12-12 14:03".into(),
            ping: Some(PingInput {
                target: "1.1.1.1".into(),
                stats: PingStats {
                    avg,
                    min: avg - 2.0,
                    max: avg + 20.0,
                    jitter: 2.0,
                    loss_pct: 0.0,
                    count,
                    ..Default::default()
                },
                running: true,
            }),
            dns: Source::Done(vec![dns("Cloudflare", 4.0, 20.0), dns("Quad9", 8.0, 40.0)]),
            trace: Source::Done(TraceProgress {
                target: "1.1.1.1".into(),
                hops: vec![
                    Hop { ttl: 1, rtts: vec![Some(1.0), Some(3.0), None], ..Default::default() },
                    Hop {
                        ttl: 2,
                        addr: Some("1.1.1.1".into()),
                        rtts: vec![Some(9.0)],
                        reached: true,
                        ..Default::default()
                    },
                ],
                finished: true,
                ..Default::default()
            }),
            bloat: Source::Done(BloatInput {
                progress: BloatProgress {
                    finished: true,
                    idle: Some(phase(12.0, 40)),
                    download: Some(phase(80.0, 40)),
                    upload: Some(phase(30.0, 40)),
                    grade: Some("C".into()),
                    added_ms: Some(68.0),
                    ..Default::default()
                },
                ping_target: "1.1.1.1".into(),
                settings: Some(Default::default()),
            }),
            adapters: Source::Done(vec![adapter()]),
            conn: Source::NotRun,
        }
    }

    fn snap(i: &ReportInput, now: u64) -> SavedReport {
        snapshot(i, crate::netreport::build(i), now)
    }

    fn change<'a>(d: &'a Diff, prefix: &str) -> &'a Change {
        d.observed_changes
            .iter()
            .find(|c| c.metric.starts_with(prefix))
            .unwrap_or_else(|| panic!("no {prefix}: {d:#?}"))
    }

    // ----- snapshot -------------------------------------------------------

    #[test]
    fn snapshot_sources() {
        // (name, input, check)
        type Check = fn(&SavedReport);
        let cases: Vec<(&str, ReportInput, Check)> = vec![
            ("not run", empty(), |r| {
                assert!(r.method.ping.is_none() && r.observed.latency.is_none());
                assert_eq!(r.method.dns.state, RunState::NotRun);
                assert_eq!(r.method.trace.state, RunState::NotRun);
                assert_eq!(r.method.bloat.state, RunState::NotRun);
                assert_eq!(r.method.adapters, RunState::NotRun);
                assert!(r.observed.dns.is_empty() && r.observed.bloat.is_none() && r.observed.trace.is_none());
                assert_eq!(r.config, Config::default());
            }),
            (
                "running",
                ReportInput { dns: Source::Running, trace: Source::Running, bloat: Source::Running, ..empty() },
                |r| {
                    assert_eq!(r.method.dns.state, RunState::Running);
                    assert_eq!(r.method.trace.state, RunState::Running);
                    assert_eq!(r.method.bloat.state, RunState::Running);
                    assert!(r.observed.dns.is_empty() && r.observed.bloat.is_none() && r.observed.trace.is_none());
                    assert!(r.method.trace.target.is_none() && r.method.bloat.ping_target.is_none());
                },
            ),
            (
                "failed",
                ReportInput {
                    dns: Source::Done(vec![]),
                    trace: Source::Failed("no route".into()),
                    adapters: Source::Failed("PowerShell failed".into()),
                    ..empty()
                },
                |r| {
                    assert_eq!(r.method.dns.state, RunState::Failed("no resolver results".into()));
                    assert_eq!(r.method.trace.state, RunState::Failed("no route".into()));
                    assert_eq!(r.method.adapters, RunState::Failed("PowerShell failed".into()));
                    assert!(!r.config.read);
                },
            ),
            ("done", full(14.0, 120), |r| {
                let p = r.method.ping.as_ref().unwrap();
                assert_eq!(
                    (p.target.as_str(), p.samples, p.interval_ms),
                    ("1.1.1.1", 120, crate::net_ping::INTERVAL_MS)
                );
                let l = r.observed.latency.as_ref().unwrap();
                assert_eq!((l.avg_ms, l.replies, l.loss_pct), (Some(14.0), 120, 0.0));
                assert_eq!(r.method.dns.resolvers, ["Cloudflare", "Quad9"]);
                assert_eq!(r.observed.dns[1].uncached_ms, Some(40.0));
                let t = r.observed.trace.as_ref().unwrap();
                assert_eq!((t.first_hop_avg_ms, t.first_hop_replies, t.reached_in), (Some(2.0), 2, Some(2)));
                assert_eq!(r.method.trace.hops_recorded, Some(2));
                let b = r.observed.bloat.as_ref().unwrap();
                assert_eq!((b.grade.as_deref(), b.added_ms), (Some("C"), Some(68.0)));
                assert_eq!(b.download.as_ref().unwrap().median_ms, Some(80.0));
                assert!(r.method.bloat.finished && !r.method.bloat.cancelled);
                let c = &r.config;
                assert!(c.read);
                let a = c.primary.as_ref().unwrap();
                assert_eq!((a.name.as_str(), a.wifi, a.driver_version.as_deref()), ("Ethernet", false, Some("10.1.0")));
                assert_eq!(c.gateway_count, Some(2));
                assert_eq!(c.dns_servers, ["1.1.1.1", "local network address (IPv4)", "local network address (IPv6)"]);
                assert_eq!((c.has_ipv4, c.has_ipv6), (Some(true), Some(true)));
                assert_eq!(r.label, "2026-12-12 14:03");
                assert!(valid_id(&r.id) && r.id.starts_with("nr-1000-"));
            }),
        ];
        for (name, input, check) in cases {
            let r = snap(&input, 1000);
            assert_eq!(r.version, FORMAT_VERSION, "{name}");
            check(&r);
        }
    }

    fn conn_report(n: usize, router: Option<f64>, public: f64, lost: usize, now: u64) -> SavedReport {
        let mut i = empty();
        i.conn = Source::Done(crate::net_check::fixture(n, router, public, lost));
        snap(&i, now)
    }

    #[test]
    fn connection_check_is_saved_without_the_router_address() {
        let r = conn_report(120, Some(1.0), 14.0, 0, 1000);
        let m = r.method.conn.as_ref().unwrap();
        assert!(m.router_measured && m.public == "1.1.1.1" && m.interval_ms == 500 && m.wifi == Some(false));
        let o = r.observed.conn.as_ref().unwrap();
        assert_eq!(o.router.as_ref().unwrap().sent, 120);
        assert_eq!(o.public.replies, 120);
        assert!(o.reading.starts_with("Looks healthy"));
        assert!(!r.markdown.contains("192.168.1.1"), "local address masked");
        let json = serde_json::to_string(&r).unwrap();
        assert!(!json.contains("192.168.1.1"), "{json}");
        // Older reports without the fields still load.
        let old: SavedReport = serde_json::from_str(&json.replace(",\"conn\":", ",\"_x\":")).unwrap();
        assert!(old.observed.conn.is_none() && old.method.conn.is_none());
        // A failed or not-run check saves nothing.
        assert!(snap(&empty(), 1).method.conn.is_none());
    }

    #[test]
    fn connection_checks_compare_with_noise_limits() {
        let before = conn_report(600, Some(1.0), 20.0, 0, 1000);
        // Same within noise: 20 -> 21 ms is under max(2 ms, 15%).
        let d = compare(&before, &conn_report(600, Some(1.2), 21.0, 0, 2000));
        assert_eq!(change(&d, "Connection check: typical latency to 1.1.1.1").direction, Direction::Similar);
        assert_eq!(change(&d, "Connection check: typical latency to your router").direction, Direction::Similar);
        // Clearly lower, and a no-reply rate whose interval doesn't overlap.
        let d = compare(&conn_report(600, Some(1.0), 30.0, 30, 1000), &conn_report(600, Some(1.0), 20.0, 0, 2000));
        assert_eq!(change(&d, "Connection check: typical latency to 1.1.1.1").direction, Direction::Better);
        let loss = change(&d, "Connection check: echoes without a reply to 1.1.1.1");
        assert_eq!(loss.direction, Direction::Better, "{loss:?}");
        assert!(loss.note.contains("Not game packet loss"));
        // A few lost echoes: the intervals overlap, so not a difference.
        let d = compare(&conn_report(600, Some(1.0), 20.0, 2, 1000), &before);
        assert_eq!(change(&d, "Connection check: echoes without a reply to 1.1.1.1").direction, Direction::Similar);
        // Too short to compare.
        let d = compare(&conn_report(60, Some(1.0), 30.0, 0, 1000), &conn_report(60, Some(1.0), 20.0, 0, 2000));
        let c = change(&d, "Connection check: typical latency to 1.1.1.1");
        assert_eq!(c.direction, Direction::NotComparable);
        assert!(c.note.contains("Too few echoes"), "{}", c.note);
        // Different endpoint.
        let mut other = conn_report(600, Some(1.0), 20.0, 0, 2000);
        other.method.conn.as_mut().unwrap().public = "8.8.8.8".into();
        let d = compare(&before, &other);
        assert!(d.method_differences.iter().any(|m| m.contains("8.8.8.8")));
        // Router only in one report; check only in one report.
        let d = compare(&before, &conn_report(600, None, 20.0, 0, 2000));
        assert!(d.method_differences.iter().any(|m| m.contains("router or first hop was measured only in the older")));
        // Behind a VPN the first hop is not called "your router".
        let mut vpn = conn_report(600, Some(1.0), 21.0, 0, 2000);
        vpn.method.conn.as_mut().unwrap().home_router = Some(false);
        let d = compare(&before, &vpn);
        assert!(d
            .observed_changes
            .iter()
            .any(|c| c.metric == "Connection check: typical latency to the first hop (ICMP)"));
        assert!(!d.observed_changes.iter().any(|c| c.metric.contains("your router")), "{d:#?}");
        let d = compare(&before, &snap(&empty(), 2000));
        assert!(d.method_differences.iter().any(|m| m.contains("connection check ran only in the older")));
    }

    #[test]
    fn snapshot_no_replies_and_link_local_only() {
        let mut i = empty();
        i.ping = Some(PingInput {
            target: "9.9.9.9".into(),
            stats: PingStats { loss_pct: 100.0, count: 8, ..Default::default() },
            running: false,
        });
        let mut a = adapter();
        a.ipv6 = vec!["fe80::1".into()];
        i.adapters = Source::Done(vec![a]);
        let r = snap(&i, 5);
        let l = r.observed.latency.unwrap();
        // No replies: no invented zeros.
        assert_eq!((l.avg_ms, l.min_ms, l.max_ms, l.jitter_ms, l.replies), (None, None, None, None, 0));
        assert_eq!(r.config.has_ipv6, Some(false));
        // Zero samples = not run.
        i.ping.as_mut().unwrap().stats.count = 0;
        assert!(snap(&i, 5).method.ping.is_none());
    }

    #[test]
    fn saved_text_hides_local_addresses_only() {
        let t = "The first hop (192.168.1.1, usually your router) answered. Hops: 10.0.0.1, fe80::1%12, \
                 100.64.1.2. Server 1.1.1.1. Cafe dead beef. 2606:4700:4700::1111: ok. 172.16.0.9.";
        let m = mask_local_addresses(t);
        for bad in ["192.168.1.1", "10.0.0.1", "fe80::1", "100.64.1.2", "172.16.0.9"] {
            assert!(!m.contains(bad), "{bad} in {m}");
        }
        assert!(m.contains("The first hop ((local address), usually"), "{m}");
        assert!(m.contains("Server 1.1.1.1.") && m.contains("2606:4700:4700::1111: ok"), "{m}");
        assert!(m.contains("Cafe dead beef.") && m.ends_with("(local address)."), "{m}");
    }

    #[test]
    fn privacy_no_mac_or_own_addresses() {
        let r = snap(&full(14.0, 120), 1000);
        let json = serde_json::to_string(&r).unwrap();
        for bad in [MAC, MY_V4, MY_V6, GW, "192.168.1.1", "fe80::1234"] {
            assert!(!json.contains(bad), "saved file contains {bad}");
        }
        assert!(json.contains("1.1.1.1"));
    }

    // ----- store ----------------------------------------------------------

    #[test]
    fn id_validation() {
        for (id, ok) in [
            ("nr-1000-0123456789abcdef", true),
            ("nr-1-ffffffffffffffff", true),
            ("nr-1000-0123456789ABCDEF", false),
            ("nr-1000-0123456789abcde", false),
            ("nr--0123456789abcdef", false),
            ("nr-12a-0123456789abcdef", false),
            ("..\\..\\evil", false),
            ("nr-1000-0123456789abcdef/../x", false),
            ("nr-1000-../../../../abcd", false),
            ("", false),
            ("x-1000-0123456789abcdef", false),
            ("nr-123456789012345678901-0123456789abcdef", false),
        ] {
            assert_eq!(valid_id(id), ok, "{id}");
        }
        let t = TempDir::new("ids");
        assert!(delete(&t.0, "../x").is_err());
        assert!(rename(&t.0, "..\\x", "a").is_err());
        let mut r = snap(&empty(), 1);
        r.id = "../../escape".into();
        assert!(save(&t.0, &r).is_err());
        assert!(!t.0.parent().unwrap().join("escape.json").exists());
    }

    #[test]
    fn round_trip_save_list_rename_delete() {
        let t = TempDir::new("rt");
        let dir = t.0.join("network-reports");
        assert_eq!(list(&dir), (vec![], vec![]));
        let a = snap(&full(14.0, 120), 100);
        let b = snap(&empty(), 200);
        save(&dir, &a).unwrap();
        save(&dir, &b).unwrap();
        assert_eq!(save(&dir, &a), Err("This report is already saved.".into()));
        let (all, notes) = list(&dir);
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(all, vec![b.clone(), a.clone()]); // newest first, identical after the round trip

        let renamed = rename(&dir, &a.id, "  Before\nrouter swap  ").unwrap();
        assert_eq!(renamed.label, "Before router swap");
        let (all, _) = list(&dir);
        assert_eq!(all[1].label, "Before router swap");
        assert_eq!(all[1].markdown, a.markdown);

        delete(&dir, &b.id).unwrap();
        assert!(delete(&dir, &b.id).is_err());
        assert_eq!(list(&dir).0.len(), 1);

        fs::write(dir.join("notes.txt"), "keep me").unwrap();
        save(&dir, &b).unwrap();
        assert_eq!(delete_all(&dir), Ok(2));
        assert!(list(&dir).0.is_empty());
        assert!(dir.join("notes.txt").exists(), "foreign files are left alone");
        assert!(!fs::read_dir(&dir).unwrap().flatten().any(|e| e.file_name().to_string_lossy().ends_with(".tmp")));
    }

    #[test]
    fn corrupt_and_newer_files_are_skipped_with_notes() {
        let t = TempDir::new("bad");
        let good = snap(&empty(), 50);
        save(&t.0, &good).unwrap();
        let corrupt = "nr-60-00000000000000aa";
        fs::write(t.0.join(format!("{corrupt}.json")), "{ not json").unwrap();
        let wrong_shape = "nr-61-00000000000000bb";
        fs::write(t.0.join(format!("{wrong_shape}.json")), r#"{"version":1,"id":5}"#).unwrap();
        let mismatch = "nr-62-00000000000000cc";
        let mut m = good.clone();
        m.id = "nr-63-00000000000000dd".into();
        fs::write(t.0.join(format!("{mismatch}.json")), serde_json::to_string(&m).unwrap()).unwrap();
        // Newer format: skipped, left untouched, never rewritten.
        let newer = "nr-70-00000000000000ee";
        let mut n = good.clone();
        n.id = newer.into();
        n.version = FORMAT_VERSION + 1;
        let newer_text = serde_json::to_string(&n).unwrap();
        fs::write(t.0.join(format!("{newer}.json")), &newer_text).unwrap();

        let (all, notes) = list(&t.0);
        assert_eq!(all, vec![good.clone()]);
        assert_eq!(notes.len(), 4, "{notes:?}");
        assert!(notes.iter().any(|n| n.contains(corrupt) && n.contains("not valid JSON")));
        assert!(notes.iter().any(|n| n.contains(wrong_shape) && n.contains("damaged")));
        assert!(notes.iter().any(|n| n.contains(mismatch) && n.contains("different report id")));
        assert!(notes.iter().any(|n| n.contains(newer) && n.contains("newer version of Warden")));

        assert!(rename(&t.0, newer, "x").unwrap_err().contains("newer version"));
        assert_eq!(fs::read_to_string(t.0.join(format!("{newer}.json"))).unwrap(), newer_text);
        assert!(t.0.join(format!("{corrupt}.json")).exists(), "corrupt files are not deleted by list");
    }

    #[test]
    fn cap_is_noted_not_enforced() {
        let t = TempDir::new("cap");
        let base = snap(&empty(), 0);
        for i in 0..(MAX_KEPT as u64 + 1) {
            let mut r = base.clone();
            r.id = format!("nr-{i}-{:016x}", i);
            r.saved_at = i;
            save(&t.0, &r).unwrap();
        }
        let (all, notes) = list(&t.0);
        assert_eq!(all.len(), MAX_KEPT + 1);
        assert_eq!(all[0].saved_at, MAX_KEPT as u64);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("doesn't delete old ones"));
    }

    // ----- compare --------------------------------------------------------

    fn assert_no_attribution(d: &Diff) {
        let s = d.summary.to_lowercase();
        for bad in ["because", "caused", "due to", "led to", "result of", "thanks to", "game latency", "game ping"] {
            assert!(!s.contains(bad), "summary attributes or claims: {bad}: {}", d.summary);
        }
        for line in s.split(". ") {
            if line.contains("game") {
                assert!(line.contains("not "), "{line}");
            }
        }
    }

    /// The same tests run again: every figure a little different.
    fn again(mut i: ReportInput) -> ReportInput {
        const D: f64 = 0.1;
        if let Some(p) = &mut i.ping {
            p.stats.avg += D;
        }
        if let Source::Done(v) = &mut i.dns {
            v.iter_mut().for_each(|r| r.cached_ms = r.cached_ms.map(|x| x + D));
        }
        if let Source::Done(t) = &mut i.trace {
            t.hops.iter_mut().flat_map(|h| h.rtts.iter_mut()).for_each(|x| *x = x.map(|x| x + D));
        }
        if let Source::Done(b) = &mut i.bloat {
            let idle = b.progress.idle.as_mut().unwrap();
            idle.median_ms = idle.median_ms.map(|x| x + D);
        }
        i
    }

    /// Generating a second report without running a test again compares
    /// nothing: "similar" would say it was measured twice.
    #[test]
    fn a_test_that_wasnt_run_again_isnt_compared_with_itself() {
        let conn = |ms: f64| Source::Done(crate::net_check::fixture(120, Some(1.0), ms, 0));
        let first = ReportInput { conn: conn(14.0), ..full(14.0, 120) };
        let d = compare(&snap(&first, 100), &snap(&first, 200));
        assert!(d.observed_changes.len() > 10, "{d:#?}");
        for c in &d.observed_changes {
            assert_eq!(c.direction, Direction::NotComparable, "{c:?}");
            assert!(c.note.starts_with("The same measurement is in both reports"), "{c:?}");
        }
        assert!(d.summary.contains("No measurement could be compared"), "{}", d.summary);
        // Only the connection check was run again.
        let d = compare(&snap(&first, 100), &snap(&ReportInput { conn: conn(14.2), ..first.clone() }, 200));
        assert_eq!(change(&d, "Connection check: typical latency to 1.1.1.1").direction, Direction::Similar);
        assert_eq!(change(&d, "Bufferbloat").direction, Direction::NotComparable);
    }

    /// Wi-Fi before, a cable after, with adapter details read only once.
    #[test]
    fn a_switch_from_wifi_to_cable_is_a_configuration_change() {
        let conn = |wifi: bool, ms: f64| {
            let mut p = crate::net_check::fixture(120, Some(1.0), ms, 0);
            p.wifi = Some(wifi);
            Source::Done(p)
        };
        let a = snap(&ReportInput { conn: conn(true, 30.0), ..full(14.0, 120) }, 100);
        let b = snap(&ReportInput { conn: conn(false, 14.0), ..full(14.0, 120) }, 200);
        let d = compare(&a, &b);
        let want = "The connection check used Wi-Fi in the older report and a wired connection in the newer one.";
        assert_eq!(d.config_changes, [want]);
        assert!(d.summary.contains("The configuration also changed between them"), "{}", d.summary);
        // Said once when the adapter details show it too.
        let mut c = a.clone();
        c.config.primary.as_mut().unwrap().wifi = true;
        let d = compare(&c, &b);
        assert_eq!(d.config_changes.len(), 1, "{:?}", d.config_changes);
        // Without adapter details nothing is claimed about other changes.
        assert_eq!(no_config_changes(&a, &b), "No configuration change was recorded between them.");
        let mut unread = b.clone();
        unread.config = Config::default();
        assert_eq!(no_config_changes(&a, &unread), "Configuration changes couldn't be checked.");
        assert!(compare(&a, &unread).summary.contains("configuration changes can't be checked"));
    }

    #[test]
    fn compare_cases() {
        type Check = fn(&Diff);
        let with_wifi = || {
            let mut i = full(30.0, 120);
            let mut a = adapter();
            a.name = "Wi-Fi".into();
            a.description = "Intel Wi-Fi 6".into();
            a.media = Some("Native 802.11".into());
            i.adapters = Source::Done(vec![a]);
            i
        };
        let cases: Vec<(&str, ReportInput, ReportInput, Check)> = vec![
            ("run again", full(14.0, 120), again(full(14.0, 120)), |d| {
                assert!(d.config_changes.is_empty() && d.method_differences.is_empty(), "{d:#?}");
                assert!(d.observed_changes.iter().all(|c| c.direction == Direction::Similar), "{d:#?}");
                assert!(d.summary.contains("similar in both reports"));
                assert!(d.summary.contains("not latency to a game server"));
            }),
            ("better", full(30.0, 120), full(14.0, 120), |d| {
                assert_eq!(change(d, "Average latency").direction, Direction::Better);
                assert!(d.summary.contains("Better in the newer report: average latency to 1.1.1.1 (ICMP)"));
                assert!(!d.summary.contains("configuration"));
            }),
            ("worse", full(14.0, 120), full(30.0, 120), |d| {
                let c = change(d, "Average latency");
                assert_eq!((c.direction, c.older.as_str(), c.newer.as_str()), (Direction::Worse, "14 ms", "30 ms"));
                assert!(d.summary.contains("Worse in the newer report"));
            }),
            ("within noise", full(14.0, 120), full(15.5, 120), |d| {
                assert_eq!(change(d, "Average latency").direction, Direction::Similar);
            }),
            ("too few samples", full(14.0, 10), full(30.0, 12), |d| {
                let c = change(d, "Average latency");
                assert_eq!(c.direction, Direction::NotComparable);
                assert!(c.note.contains("Too few samples"));
                assert!(
                    d.summary.contains("No measurement could be compared") || !d.summary.contains("latency to 1.1.1.1")
                );
            }),
            ("loss needs 100 samples", full(14.0, 60), again(full(14.0, 60)), |d| {
                assert_eq!(change(d, "ICMP echoes").direction, Direction::NotComparable);
                assert_eq!(change(d, "Average latency").direction, Direction::Similar);
            }),
            ("config changed", full(14.0, 120), with_wifi(), |d| {
                assert!(d.config_changes.iter().any(|c| c.starts_with("Primary adapter changed from Ethernet")));
                assert!(d.config_changes.iter().any(|c| c.contains("from wired (or other non-Wi-Fi) to Wi-Fi")));
                assert_eq!(change(d, "Average latency").direction, Direction::Worse);
                assert!(d.summary.contains("The configuration also changed between them"));
                assert!(d.summary.contains("so the two can't be separated"));
            }),
            (
                "method changed",
                full(14.0, 120),
                {
                    let mut i = full(30.0, 120);
                    i.ping.as_mut().unwrap().target = "8.8.8.8".into();
                    if let Source::Done(b) = &mut i.bloat {
                        b.ping_target = "8.8.8.8".into();
                    }
                    again(i)
                },
                |d| {
                    assert!(d
                        .method_differences
                        .iter()
                        .any(|m| m.contains("to 1.1.1.1 in the older report and to 8.8.8.8")));
                    assert!(d.method_differences.iter().any(|m| m.contains("bufferbloat test pinged 1.1.1.1")));
                    let c = change(d, "Average latency");
                    assert_eq!(c.direction, Direction::NotComparable);
                    assert!(c.note.contains("Different endpoints"));
                    assert_eq!(change(d, "Bufferbloat").direction, Direction::NotComparable);
                    // The first hop is compared whatever the endpoint.
                    assert_eq!(change(d, "First hop").direction, Direction::Similar);
                    assert!(d.summary.contains("not compared like for like"));
                },
            ),
            (
                "bufferbloat settings changed",
                full(14.0, 120),
                {
                    let mut i = full(14.0, 120);
                    if let Source::Done(b) = &mut i.bloat {
                        b.settings.as_mut().unwrap().down_limit_mbps = Some(50);
                    }
                    again(i)
                },
                |d| {
                    assert!(d
                        .method_differences
                        .iter()
                        .any(|m| m.contains("download no limit") && m.contains("download 50 Mbps")));
                    let c = change(d, "Bufferbloat");
                    assert_eq!(c.direction, Direction::NotComparable);
                    assert!(c.note.contains("Different test settings"));
                    assert_eq!(
                        change(d, "Average latency").direction,
                        Direction::Similar,
                        "only this test is affected"
                    );
                },
            ),
            (
                "older report without the settings",
                {
                    let mut i = full(14.0, 120);
                    if let Source::Done(b) = &mut i.bloat {
                        b.settings = None;
                    }
                    i
                },
                again(full(14.0, 120)),
                |d| assert_eq!(change(d, "Bufferbloat").direction, Direction::Similar),
            ),
            ("sample counts very different", full(14.0, 40), full(30.0, 600), |d| {
                assert!(d.method_differences.iter().any(|m| m.contains("40 latency samples")));
                assert_eq!(change(d, "Average latency").direction, Direction::NotComparable);
            }),
            ("missing measurements", empty(), full(14.0, 120), |d| {
                assert!(d.method_differences.iter().any(|m| m.contains("only in the newer report")));
                let c = change(d, "Average latency");
                assert_eq!((c.direction, c.older.as_str()), (Direction::NotComparable, "not measured"));
                assert!(d.method_differences.iter().any(|m| m.contains("DNS benchmark finished only in the newer")));
                assert!(d.method_differences.iter().any(|m| m.contains("bufferbloat test ran only in the newer")));
                assert!(d
                    .method_differences
                    .iter()
                    .any(|m| m.contains("Adapter information was read only in the newer")));
                assert!(d.config_changes.is_empty());
                assert!(d.summary.contains("configuration changes can't be checked"));
            }),
            ("nothing measured", empty(), empty(), |d| {
                assert!(d.observed_changes.is_empty());
                assert!(d.summary.contains("Neither report has a measurement"));
            }),
        ];
        for (name, a, b, check) in cases {
            let d = compare(&snap(&a, 100), &snap(&b, 200));
            assert_no_attribution(&d);
            eprintln!("case {name}");
            check(&d);
        }
    }

    #[test]
    fn config_change_details_and_bloat() {
        let mut a = snap(&full(14.0, 120), 1);
        let mut b = a.clone();
        let p = b.config.primary.as_mut().unwrap();
        p.link_speed = Some("100 Mbps".into());
        p.driver_version = Some("10.2.0".into());
        b.config.dns_servers = vec!["9.9.9.9".into()];
        b.config.gateway_count = Some(1);
        b.config.has_ipv6 = Some(false);
        let bl = b.observed.bloat.as_mut().unwrap();
        bl.added_ms = Some(250.0);
        bl.grade = Some("D".into());
        let d = compare(&a, &b);
        for want in [
            "Link speed changed from 1 Gbps to 100 Mbps.",
            "Network driver version changed from 10.1.0 to 10.2.0.",
            "Number of gateways changed from 2 to 1.",
            "The IPv6 address disappeared.",
        ] {
            assert!(d.config_changes.iter().any(|c| c == want), "missing {want}: {:?}", d.config_changes);
        }
        assert!(d.config_changes.iter().any(|c| c.starts_with("Configured DNS servers changed from 1.1.1.1")));
        let c = change(&d, "Bufferbloat");
        assert_eq!((c.direction, c.newer.as_str()), (Direction::Worse, "250 ms (grade D)"));
        assert!(d.summary.contains("Worse in the newer report: bufferbloat"));
        assert!(d.summary.contains("so the two can't be separated"));
        assert_no_attribution(&d);

        // A cancelled run: no grade comparison.
        a.method.bloat.cancelled = true;
        let d = compare(&a, &b);
        assert_eq!(change(&d, "Bufferbloat").direction, Direction::NotComparable);
        assert!(d.method_differences.iter().any(|m| m.contains("cancelled in the older report")));
    }
}
