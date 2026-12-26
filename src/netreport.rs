//! Network stability report (docs/design/v0.4-features.md section 2.F).
//!
//! Pure: assembles Markdown from measurements the user already ran in this
//! session (latency monitor samples, DNS benchmark, traceroute, bufferbloat
//! test, adapter information). Building a report sends no traffic, starts no
//! probe and changes nothing.
//!
//! Wording rules (tested):
//! - Latency is always labelled "latency to <endpoint> (ICMP)".
//! - ICMP to a public endpoint is never presented as game-server latency or
//!   game packet loss; every line that mentions games is a negation.
//! - The ICMP rate-limiting caveat is always present.
//! - Anything not measured is stated as not measured, never guessed.

use crate::net_adapters::AdapterInfo;
use crate::net_bloat::{BloatProgress, PhaseResult};
use crate::net_dns::DnsResult;
use crate::net_ping::{PingStats, INTERVAL_MS};
use crate::net_trace::{Hop, TraceProgress};
use crate::util::capitalise;

/// Always included, verbatim.
pub const ICMP_CAVEAT: &str = "Public endpoints and routers may rate-limit or deprioritise ICMP, so higher ICMP \
latency or loss can come from the endpoint or a router itself rather than from your connection.";

/// Always included, verbatim.
pub const GAME_SERVER_LINE: &str =
    "Game-server performance: not measured by Warden (use the game's own network graph).";

/// Fewer latency samples than this (10 s) are too few to judge stability.
const MIN_PING_SAMPLES: usize = 20;
/// Jitter (mean change between consecutive replies) worth mentioning.
const HIGH_JITTER_MS: f64 = 10.0;
/// A single reply this far above the average counts as a spike.
const SPIKE_ABOVE_AVG_MS: f64 = 50.0;
/// First-hop spread (max - min of the traceroute probes) worth mentioning.
const FIRST_HOP_SPREAD_MS: f64 = 20.0;
/// First-hop average worth mentioning (a home router usually answers in a few ms).
const FIRST_HOP_SLOW_MS: f64 = 20.0;
/// Rise between consecutive answering hops that counts as a jump.
const JUMP_MS: f64 = 40.0;
/// Wired link speeds below this suggest a cable or negotiation problem.
const SLOW_WIRED_MBPS: f64 = 100.0;

/// State of one measurement source at report time.
#[derive(Clone, Debug)]
pub enum Source<T> {
    /// Not run in this session.
    NotRun,
    /// Still running when the report was generated (not included).
    Running,
    /// Ran but produced no usable result.
    Failed(String),
    Done(T),
}

#[derive(Clone, Debug)]
pub struct PingInput {
    pub target: String,
    pub stats: PingStats,
    /// Monitor still running when the report was generated.
    pub running: bool,
}

#[derive(Clone, Debug)]
pub struct BloatInput {
    pub progress: BloatProgress,
    /// Endpoint the bufferbloat test pinged.
    pub ping_target: String,
    /// What the test was set to (None if not known).
    pub settings: Option<crate::net_bloat::BloatConfig>,
}

/// Everything the report may use (snapshots taken by the UI).
#[derive(Clone, Debug)]
pub struct ReportInput {
    /// Local time, already formatted (e.g. "2026-12-12 14:03").
    pub generated_at: String,
    /// None = no latency samples in this session.
    pub ping: Option<PingInput>,
    pub dns: Source<Vec<DnsResult>>,
    pub trace: Source<TraceProgress>,
    pub bloat: Source<BloatInput>,
    pub adapters: Source<Vec<AdapterInfo>>,
    /// Connection check (0.8): router and public endpoint together.
    pub conn: Source<crate::net_check::CheckProgress>,
}

/// Builds the Markdown report.
pub fn build(input: &ReportInput) -> String {
    let mut r = Out { text: String::new(), missing: Vec::new() };
    r.line("# Warden network stability report");
    r.blank();
    r.line(format!(
        "Generated {}. Built only from measurements you ran in Warden during this session. Generating it sent no \
         network traffic and changed no settings.",
        md(&input.generated_at)
    ));
    r.blank();
    r.line("## How to read this report");
    r.blank();
    r.bullet(
        "Latency figures are ICMP echo (\"ping\") round trips to public endpoints, labelled \"latency to \\<endpoint\\> \
         (ICMP)\". They are not latency to a game server and not game packet loss.",
    );
    r.bullet(ICMP_CAVEAT);
    r.bullet("Where something was not measured, this report says so instead of guessing.");

    dns_section(&mut r, &input.dns);
    conn_section(&mut r, &input.conn);
    ping_section(&mut r, input.ping.as_ref());
    bloat_section(&mut r, &input.bloat);
    local_section(&mut r, input);
    isp_section(&mut r, input);

    r.blank();
    r.line("## Game-server performance (not measured)");
    r.blank();
    r.line(GAME_SERVER_LINE);
    r.blank();
    r.line(
        "Warden does not connect to game servers or read game traffic, so nothing in this report is your latency \
         or packet loss to a game server.",
    );

    r.blank();
    r.line("## Not measured in this session");
    r.blank();
    if r.missing.is_empty() {
        r.line("Every measurement this report can use was available.");
    } else {
        for m in r.missing.clone() {
            r.bullet(m);
        }
    }
    r.text
}

struct Out {
    text: String,
    missing: Vec<String>,
}

impl Out {
    fn line(&mut self, s: impl AsRef<str>) {
        self.text.push_str(s.as_ref());
        self.text.push('\n');
    }
    fn blank(&mut self) {
        self.text.push('\n');
    }
    fn bullet(&mut self, s: impl AsRef<str>) {
        self.text.push_str("- ");
        self.line(s);
    }
    fn heading(&mut self, s: impl AsRef<str>) {
        self.blank();
        self.line(format!("## {}", s.as_ref()));
        self.blank();
    }
    /// Standard text for a source that has no result, and record it as missing.
    fn unavailable<T>(&mut self, src: &Source<T>, what: &str, how: &str) {
        let text = match src {
            Source::Running => format!("Not included: the {what} was still running when this report was generated."),
            Source::Failed(e) => format!("Not measured: the {what} did not produce a result ({}).", md(e)),
            _ => format!("Not measured: {how}"),
        };
        self.line(text);
        self.missing.push(capitalise(what));
    }
}

// ---------------------------------------------------------------------------
// Sections
// ---------------------------------------------------------------------------

fn dns_section(r: &mut Out, dns: &Source<Vec<DnsResult>>) {
    r.heading("DNS response time (name lookups only)");
    r.line(
        "How quickly resolvers answer name lookups (used by launchers, matchmaking and browsing). DNS speed does \
         not change your in-game latency.",
    );
    r.blank();
    let results = match dns {
        Source::Done(v) if !v.is_empty() => v,
        Source::Done(_) => {
            r.unavailable(&Source::<()>::Failed("no resolver results".into()), "DNS benchmark", "");
            return;
        }
        other => {
            r.unavailable(other, "DNS benchmark", "run the DNS benchmark on Network > DNS and latency.");
            return;
        }
    };
    let mut rows: Vec<&DnsResult> = results.iter().collect();
    rows.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal));
    r.line("| Resolver | Cached lookup | Uncached lookup | Jitter | Failed lookups |");
    r.line("|---|---|---|---|---|");
    for d in &rows {
        let name = if d.is_current { format!("{} (in use when tested)", md(&d.name)) } else { md(&d.name) };
        if d.score.is_finite() {
            r.line(format!(
                "| {name} | {} | {} | {:.1} ms | {:.0}% |",
                opt_ms(d.cached_ms),
                opt_ms(d.uncached_ms),
                d.jitter_ms,
                d.loss_pct
            ));
        } else {
            r.line(format!("| {name} | unreachable | unreachable | n/a | {:.0}% |", d.loss_pct));
        }
    }
    r.blank();
    if let Some(best) = rows.first().filter(|d| d.score.is_finite()) {
        r.line(format!(
            "Fastest overall by Warden's score: {}. Differences of a few milliseconds are rarely noticeable.",
            md(&best.name)
        ));
    } else {
        r.line("No resolver answered during the benchmark.");
    }
}

fn conn_section(r: &mut Out, conn: &Source<crate::net_check::CheckProgress>) {
    use crate::net_check::{loss_text, CheckProgress, TargetStats};
    r.heading("Connection check: your router and a public endpoint (ICMP)");
    let p: &CheckProgress = match conn {
        Source::Done(p) if p.error.is_none() && !p.public_samples.is_empty() => p,
        Source::Done(p) => {
            let why = p.error.clone().unwrap_or_else(|| "no samples".into());
            r.unavailable(&Source::<()>::Failed(why), "connection check", "");
            return;
        }
        other => {
            r.unavailable(other, "connection check", "run the connection check on Network > Connection diagnostics.");
            return;
        }
    };
    let state = if p.cancelled { "stopped early" } else { "complete" };
    r.bullet(format!(
        "Both pinged together for at least {:.0} s, at most one echo each every {:.1} s ({state}).",
        p.elapsed_s(),
        crate::net_check::INTERVAL_MS as f64 / 1000.0
    ));
    let row = |r: &mut Out, name: String, s: &TargetStats| {
        let v = |x: Option<f64>| match x {
            Some(x) if x < 10.0 => format!("{x:.1} ms"),
            Some(x) => format!("{x:.0} ms"),
            None => "n/a".into(),
        };
        r.bullet(format!(
            "{name}: typical {} · 95th percentile {} · lowest {} · jitter {} · spikes {} · without a reply: {}",
            v(s.median_ms),
            v(s.p95_ms),
            v(s.min_ms),
            v(s.jitter_ms),
            s.spikes,
            loss_text(s)
        ));
    };
    let who = if p.home_router == Some(true) { "your router" } else { "the first hop" };
    match (&p.router, p.router_stats()) {
        (Some(ip), Some(s)) => row(r, format!("Latency to {who} {} (ICMP)", md(ip)), &s),
        _ => r.bullet("Router: no router on the route to the endpoint, so only the whole path was measured."),
    }
    let target = match &p.public_ip {
        Some(ip) if ip != &p.public => format!("{} ({ip})", md(&p.public)),
        _ => md(&p.public),
    };
    if let (Some(label), Some(s)) = (p.isp_label(), p.isp_stats()) {
        if s.sent > 0 {
            row(r, format!("Latency to {} ({}, once a second)", p.outside_router(), md(&label)), &s);
        }
    } else if p.route_done && p.router.is_some() {
        r.bullet(if p.home_router == Some(true) {
            "ISP's first router: not found in the short traceroute, so the ISP can't be told apart from the route."
        } else {
            "First router outside the local network: not found in the short traceroute."
        });
    }
    row(r, format!("Latency to {target} (ICMP)"), &p.public_stats());
    if let Some(tr) = p.traffic_summary() {
        r.bullet(format!("This PC's own traffic during the check: {}.", tr.text()));
    }
    if let Some(pre) = &p.pre {
        match pre.rate {
            Some(rate) if pre.busy() => r.bullet(format!(
                "Busy pre-check: this PC was downloading about {} and uploading about {}; the check was started \
                 anyway.",
                crate::net_busy::fmt_mbps(rate.down_mbps),
                crate::net_busy::fmt_mbps(rate.up_mbps)
            )),
            Some(_) => r.bullet("Busy pre-check: the connection was quiet before the check."),
            None => {}
        }
    }
    if let Some(line) = p.ipv6_line().filter(|_| !matches!(p.ipv6, crate::net_check::Ipv6State::NotChecked)) {
        r.bullet(md(&line));
    }
    match p.wifi.filter(|_| p.router.is_some()) {
        Some(true) => r.bullet(format!("The route to {who} uses Wi-Fi.")),
        Some(false) => r.bullet(format!("The route to {who} is wired.")),
        None => {}
    }
    let reading = p.reading();
    r.blank();
    r.line(format!("What it points to: {}", reading.headline));
    r.blank();
    for x in reading.points.iter().chain(&reading.next) {
        r.bullet(x);
    }
    r.bullet(
        "Thresholds are Warden's: jitter above 3 ms at the router or 5 ms beyond it, spikes left out, two or more \
         spikes (twice the median plus 20 ms), or a no-reply rate whose 95% interval stays above 1%.",
    );
}

fn ping_section(r: &mut Out, ping: Option<&PingInput>) {
    let Some(p) = ping.filter(|p| p.stats.count > 0) else {
        r.heading("Public-endpoint latency (ICMP)");
        r.unavailable(
            &Source::<()>::NotRun,
            "latency monitor",
            "the latency monitor has no samples in this session. It runs after you press Start on DNS and latency, \
             while Overview or that page is open and Warden's window is visible.",
        );
        return;
    };
    let t = md(&p.target);
    let s = &p.stats;
    r.heading(format!("Public-endpoint latency: latency to {t} (ICMP)"));
    let lost = ((s.loss_pct / 100.0) * s.count as f64).round() as usize;
    let ok = s.count.saturating_sub(lost);
    let interval = INTERVAL_MS as f64 / 1000.0;
    let covered = s.count as f64 * interval;
    let state = if p.running { "still running" } else { "stopped" };
    // The next echo waits for the reply (up to 1 s), so late or missing
    // replies stretch the run; by how much isn't recorded.
    let (pace, span) = if lost > 0 || s.max > INTERVAL_MS as f64 { (" or slower", "at least") } else { ("", "about") };
    r.bullet(format!(
        "Samples: {} ICMP echoes, one every {interval:.1} s{pace}, covering {span} the last {covered:.0} s of the most \
         recent run (monitor {state} when this report was generated).",
        s.count
    ));
    if ok > 0 {
        r.bullet(format!("Average {} · lowest {} · highest {}", ms(s.avg), ms(s.min), ms(s.max)));
        r.bullet(format!("Jitter (average change between consecutive replies): {:.1} ms", s.jitter));
    }
    r.bullet(format!("ICMP echoes without a reply: {:.0}% ({lost} of {})", s.loss_pct, s.count));
    r.blank();
    r.line("Observations:");
    r.blank();
    if ok == 0 {
        r.bullet(format!(
            "No ICMP replies from {t}. The endpoint may block or limit ICMP; try another endpoint before \
             concluding that the connection is down."
        ));
    } else {
        let mut any = false;
        if s.count < MIN_PING_SAMPLES {
            any = true;
            r.bullet(format!(
                "Only {} samples: too few to judge stability. Keep Overview or DNS and latency open for at least {} s and \
                 generate the report again.",
                s.count,
                MIN_PING_SAMPLES as u64 * INTERVAL_MS / 1000
            ));
        }
        if lost > 0 {
            any = true;
            r.bullet(format!(
                "{:.0}% of ICMP echoes to {t} got no reply. The endpoint or a router may be limiting ICMP, so this \
                 is not necessarily loss on your connection, and it is not game packet loss.",
                s.loss_pct
            ));
        }
        if s.jitter >= HIGH_JITTER_MS {
            any = true;
            r.bullet(format!(
                "Latency to {t} (ICMP) varied noticeably (jitter {:.1} ms). Other devices or apps using the \
                 connection, Wi-Fi, or the endpoint itself can cause this. Compare with another endpoint.",
                s.jitter
            ));
        }
        if s.count >= MIN_PING_SAMPLES && s.max >= s.avg + SPIKE_ABOVE_AVG_MS {
            any = true;
            r.bullet(format!(
                "At least one reply took {} against an average of {}: an occasional spike.",
                ms(s.max),
                ms(s.avg)
            ));
        }
        if !any {
            r.bullet("No instability visible in these samples.");
        }
    }
    r.bullet(format!("This is latency to {t} (ICMP), not latency to a game server."));
}

fn bloat_section(r: &mut Out, bloat: &Source<BloatInput>) {
    let b = match bloat {
        Source::Done(b) => b,
        other => {
            r.heading("Latency under load (bufferbloat test, ICMP)");
            r.unavailable(
                other,
                "bufferbloat test",
                "run the bufferbloat test on Network > Connection diagnostics (it uses data, and its card shows how much).",
            );
            return;
        }
    };
    let p = &b.progress;
    r.heading(format!("Latency under load (bufferbloat test): latency to {} (ICMP)", md(&b.ping_target)));
    if p.cancelled {
        r.line("The test was cancelled. Only the phases that finished are shown.");
        r.blank();
    }
    r.line("| Phase | Median | 95th percentile | Jitter | No reply | Throughput |");
    r.line("|---|---|---|---|---|---|");
    let phases: [(&str, Option<&PhaseResult>); 4] = [
        ("Idle", p.idle.as_ref()),
        ("Download", p.download.as_ref()),
        ("Upload", p.upload.as_ref()),
        ("Download + upload", p.both.as_ref()),
    ];
    let mbps = |v: Option<f64>| v.filter(|v| v.is_finite()).map(|v| format!("{v:.1} Mbps"));
    for (i, (name, ph)) in phases.into_iter().enumerate() {
        match ph {
            Some(x) => r.line(format!(
                "| {name} | {} | {} | {} | {:.0}% | {} |",
                opt_ms(x.median_ms),
                opt_ms(x.p95_ms),
                if x.median_ms.is_some() { format!("{:.1} ms", x.jitter_ms) } else { "n/a".into() },
                x.loss_pct,
                // Idle generates no load: no throughput (as on Connection diagnostics).
                match i {
                    0 => "n/a".to_string(),
                    3 => format!(
                        "{} down, {} up",
                        mbps(x.throughput_mbps).unwrap_or("n/a".into()),
                        mbps(x.upload_mbps).unwrap_or("n/a".into())
                    ),
                    _ => mbps(x.throughput_mbps).unwrap_or("n/a".into()),
                }
            )),
            // The combined phase is optional: older runs and runs with it off skip the row.
            None if i == 3 => {}
            None => r.line(format!("| {name} | not measured | n/a | n/a | n/a | n/a |")),
        }
    }
    r.blank();
    match (&p.grade, p.added_ms) {
        (Some(g), Some(a)) => r.line(format!(
            "Bufferbloat grade: {} (latency rose by about {} while the connection was busy).",
            md(g),
            ms(a)
        )),
        (Some(g), None) => r.line(format!("Bufferbloat grade: {}.", md(g))),
        _ => r.line("No bufferbloat grade could be computed from this run."),
    }
    if p.grade.is_some() {
        if let Some(a) = p.added_p95_ms {
            r.line(format!("95th percentile ping rose by about {} under load.", ms(a)));
        }
        if p.may_understate {
            r.line(
                "This grade may understate bufferbloat: the line may not have been fully loaded, or was already busy \
                 before the test (see the notes).",
            );
        }
    }
    for n in &p.notes {
        r.bullet(format!("Test note: {}", md(n)));
    }
}

/// The connection check's verdict (None: it gave none).
fn conn_reading(input: &ReportInput) -> Option<crate::net_check::Reading> {
    match &input.conn {
        Source::Done(p) if p.error.is_none() && !p.public_samples.is_empty() => Some(p.reading()),
        _ => None,
    }
}

fn local_section(r: &mut Out, input: &ReportInput) {
    use crate::net_check::Pointer;
    r.heading("Signs of local-network problems");
    let mut findings: Vec<String> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut checked: Vec<&str> = Vec::new();
    let mut not_checked: Vec<&str> = Vec::new();

    match &input.adapters {
        Source::Done(list) => {
            match primary_adapter(list) {
                Some(a) => {
                    checked.push("network adapters");
                    let name = md(adapter_label(a));
                    if is_wifi(a) {
                        findings.push(format!(
                            "Your active connection uses Wi-Fi ({name}). Wi-Fi is more prone to latency spikes and \
                             packet loss than a wired connection. If you see spikes, compare with Ethernet."
                        ));
                    } else {
                        if let Some(mbps) = a.link_speed.as_deref().and_then(link_mbps) {
                            if mbps < SLOW_WIRED_MBPS {
                                findings.push(format!(
                                    "{name} reports a link speed of {}. A wired link this slow often points to a \
                                     damaged cable, a bad port or a negotiation problem.",
                                    md(a.link_speed.as_deref().unwrap_or_default())
                                ));
                            }
                        }
                    }
                    // Wi-Fi is half duplex by design: only a wired half-duplex link is a problem.
                    if !is_wifi(a) && a.duplex.as_deref().is_some_and(|d| d.trim().eq_ignore_ascii_case("half")) {
                        findings.push(format!(
                            "{name} reports half duplex, which can cause collisions and slowdowns. This usually \
                             points to a cable, port or negotiation problem."
                        ));
                    }
                }
                None => {
                    not_checked.push("network adapters (no active one)");
                    notes.push("No active network adapter was identified.".into());
                }
            }
        }
        _ => not_checked.push("network adapters (not read)"),
    }

    match conn_reading(input) {
        Some(c) => match c.pointer {
            Pointer::HomeNetwork | Pointer::Busy | Pointer::Unclassified => {
                checked.push("connection check");
                findings.push(format!("Connection check: {}", c.headline));
            }
            Pointer::Steady | Pointer::Isp | Pointer::Route | Pointer::BeyondRouter => checked.push("connection check"),
            Pointer::RouterSilent | Pointer::NoRouter | Pointer::NoReplies | Pointer::TooShort => {
                not_checked.push("connection check (it couldn't judge the home network)")
            }
        },
        None => not_checked.push("connection check (no result)"),
    }
    // With a VPN the first hop is the VPN's, which says nothing about the home network.
    let not_home = matches!(&input.conn, Source::Done(p) if p.home_router == Some(false));

    match &input.trace {
        Source::Done(tr) => match tr.hops.iter().find(|h| h.ttl == 1) {
            Some(_) if not_home => not_checked.push("traceroute first hop (not confirmed as your router)"),
            Some(h1) => match first_hop(tr) {
                Some(f) => {
                    checked.push("traceroute first hop");
                    let addr = f.addr.as_deref().map(md).unwrap_or_else(|| "address unknown".into());
                    if f.replies >= 2 && f.max - f.min >= FIRST_HOP_SPREAD_MS {
                        findings.push(format!(
                            "The first hop ({addr}, usually your router) answered the traceroute in {} to {}. \
                                 Large variation this close to you suggests a local problem (Wi-Fi, a busy router \
                                 or another device using the connection). Routers answer ICMP to themselves at low \
                                 priority and this is only {} probes, so treat it as a hint.",
                            ms(f.min),
                            ms(f.max),
                            f.replies
                        ));
                    } else if f.avg >= FIRST_HOP_SLOW_MS {
                        findings.push(format!(
                            "The first hop ({addr}, usually your router) took {} on average to answer. A home \
                                 router usually answers in a few milliseconds; Wi-Fi or a busy router can slow \
                                 this. Routers answer ICMP to themselves at low priority, so treat it as a hint.",
                            ms(f.avg)
                        ));
                    }
                }
                None => {
                    not_checked.push("traceroute first hop (no answer)");
                    if !h1.rtts.is_empty() {
                        notes.push(
                            "The first hop did not answer ICMP in the traceroute. Many routers do this. It is not \
                                 a sign of a problem."
                                .into(),
                        );
                    }
                }
            },
            None => not_checked.push("traceroute first hop (no hops recorded)"),
        },
        _ => not_checked.push("traceroute first hop (no traceroute)"),
    }

    match &input.bloat {
        Source::Done(b) => match b.progress.grade.as_deref().map(str::trim) {
            Some(g) => {
                checked.push("bufferbloat test");
                if matches!(g, "C" | "D" | "F") {
                    findings.push(format!(
                        "Bufferbloat grade {}: latency rises sharply while the connection is busy. This usually \
                         comes from queueing in your router or modem. Router SQM/QoS (for example CAKE or fq_codel) \
                         is the usual fix.",
                        md(g)
                    ));
                }
            }
            None => not_checked.push("latency under load (the bufferbloat test gave no grade)"),
        },
        _ => not_checked.push("latency under load (no bufferbloat test)"),
    }

    if checked.is_empty() {
        r.line(
            "Not measured: no adapter information, connection check, traceroute or bufferbloat test gave a usable \
             result in this session.",
        );
        r.missing.push("Local-network checks".into());
        r.blank();
        for n in &notes {
            r.bullet(n);
        }
    } else {
        if findings.is_empty() {
            r.line("No signs of local-network problems in the data collected.");
            r.blank();
        } else {
            for f in &findings {
                r.bullet(f);
            }
        }
        for n in &notes {
            r.bullet(n);
        }
        r.blank();
        r.line(format!("Checked: {}.", checked.join(", ")));
    }
    if !not_checked.is_empty() {
        r.blank();
        r.line(format!("Not checked: {}.", not_checked.join(", ")));
    }
}

fn isp_section(r: &mut Out, input: &ReportInput) {
    use crate::net_check::Pointer;
    r.heading("Signs of ISP routing problems");
    if let Some(c) = conn_reading(input) {
        if matches!(c.pointer, Pointer::Isp | Pointer::Route | Pointer::BeyondRouter) {
            r.bullet(format!("Connection check: {}", c.headline));
            r.blank();
        }
    }
    let tr = match &input.trace {
        Source::Done(tr) if !tr.hops.is_empty() => tr,
        Source::Done(_) => {
            r.unavailable(&Source::<()>::Failed("no hops recorded".into()), "traceroute", "");
            return;
        }
        other => {
            r.unavailable(other, "traceroute", "run a traceroute on Network > Connection diagnostics.");
            return;
        }
    };
    let target = match &tr.resolved {
        Some(ip) if *ip != tr.target => format!("{} ({})", md(&tr.target), md(ip)),
        _ => md(&tr.target),
    };
    let outcome = if tr.cancelled {
        format!("cancelled after {} hops (partial)", tr.hops.len())
    } else {
        match tr.hops.iter().find(|h| h.reached) {
            Some(h) => format!("reached in {} hops", h.ttl),
            None => format!("did not reach the destination within {} hops", tr.hops.len()),
        }
    };
    r.line(format!("Based on one traceroute to {target} ({outcome})."));
    r.blank();
    let jumps = route_jumps(&tr.hops);
    let mut persistent = false;
    for j in &jumps {
        let from = hop_name(j.from_ttl, j.from_addr.as_deref());
        let to = hop_name(j.to_ttl, j.to_addr.as_deref());
        match j.kind {
            JumpKind::Persistent => {
                persistent = true;
                r.bullet(format!(
                    "Latency rises by about {} between {from} and {to} and stays higher on later hops. A rise that \
                     carries through can mean a congested or indirect route in your ISP's network or where traffic \
                     passes to another network. It can also simply be physical distance (for example an undersea \
                     cable).",
                    ms(j.rise_ms)
                ));
            }
            JumpKind::Isolated => r.bullet(format!(
                "{} answered about {} slower than {from}, but later hops are faster again. A rise that does not \
                 carry through usually means that router answers ICMP at low priority, not a routing problem.",
                capitalise(&to),
                ms(j.rise_ms)
            )),
            JumpKind::Unclear => r.bullet(format!(
                "Latency rises by about {} at {to}, but no later hop answered, so Warden cannot tell whether it \
                 carries through.",
                ms(j.rise_ms)
            )),
        }
    }
    if tr.hops.iter().filter(|h| hop_avg(&h.rtts).is_some()).count() < 2 {
        r.bullet("Too few hops answered to judge the route.");
    } else if !persistent {
        r.bullet("No large latency jumps that carry through to later hops.");
    }
    r.bullet("Hops that did not answer ('*') are normal: many routers ignore ICMP. They are not packet loss.");
    r.bullet("A single traceroute is a snapshot. Run it again at a different time to see whether a pattern repeats.");
}

// ---------------------------------------------------------------------------
// Analysis helpers (pure)
// ---------------------------------------------------------------------------

/// Adapter carrying the default route, else the first one that is up.
fn primary_adapter(list: &[AdapterInfo]) -> Option<&AdapterInfo> {
    list.iter().find(|a| a.is_primary).or_else(|| list.iter().find(|a| a.status.eq_ignore_ascii_case("up")))
}

fn adapter_label(a: &AdapterInfo) -> &str {
    if a.description.is_empty() {
        &a.name
    } else {
        &a.description
    }
}

/// Wi-Fi by media type, name or description.
pub(crate) fn is_wifi(a: &AdapterInfo) -> bool {
    let hay = format!("{} {} {}", a.media.as_deref().unwrap_or_default(), a.name, a.description).to_ascii_lowercase();
    ["wi-fi", "wifi", "wireless", "802.11", "wlan"].iter().any(|k| hay.contains(k))
}

/// "1 Gbps" / "100 Mbps" / "300 Kbps" → Mbps.
fn link_mbps(s: &str) -> Option<f64> {
    let s = s.trim();
    let (num, unit) = s.split_once(' ')?;
    let v: f64 = num.trim().replace(',', ".").parse().ok()?;
    let f = match unit.trim().to_ascii_lowercase().as_str() {
        "gbps" => 1000.0,
        "mbps" => 1.0,
        "kbps" => 0.001,
        "bps" => 0.000_001,
        _ => return None,
    };
    Some(v * f)
}

fn hop_avg(rtts: &[Option<f64>]) -> Option<f64> {
    let ok: Vec<f64> = rtts.iter().flatten().copied().filter(|v| v.is_finite()).collect();
    if ok.is_empty() {
        None
    } else {
        Some(ok.iter().sum::<f64>() / ok.len() as f64)
    }
}

fn hop_name(ttl: u8, addr: Option<&str>) -> String {
    match addr {
        Some(a) => format!("hop {ttl} ({})", md(a)),
        None => format!("hop {ttl}"),
    }
}

/// First-hop replies in a traceroute.
#[derive(Clone, Debug, PartialEq)]
struct FirstHop {
    addr: Option<String>,
    min: f64,
    max: f64,
    avg: f64,
    replies: usize,
}

/// None when there is no hop 1 or it never answered.
fn first_hop(tr: &TraceProgress) -> Option<FirstHop> {
    let h = tr.hops.iter().find(|h| h.ttl == 1)?;
    let ok: Vec<f64> = h.rtts.iter().flatten().copied().filter(|v| v.is_finite()).collect();
    if ok.is_empty() {
        return None;
    }
    Some(FirstHop {
        addr: h.addr.clone(),
        min: ok.iter().copied().fold(f64::INFINITY, f64::min),
        max: ok.iter().copied().fold(0.0, f64::max),
        avg: ok.iter().sum::<f64>() / ok.len() as f64,
        replies: ok.len(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JumpKind {
    /// The rise carries through to the last answering hop (or is the destination).
    Persistent,
    /// Later hops are fast again: that router answers ICMP slowly.
    Isolated,
    /// No later hop answered.
    Unclear,
}

#[derive(Clone, Debug, PartialEq)]
struct Jump {
    from_ttl: u8,
    from_addr: Option<String>,
    to_ttl: u8,
    to_addr: Option<String>,
    rise_ms: f64,
    kind: JumpKind,
}

/// Latency jumps of at least `JUMP_MS` between consecutive answering hops,
/// from hop 2 on (hop 1 is the local router). A jump carries through when the
/// last answering hop is still at least half the rise above the earlier hop.
fn route_jumps(hops: &[Hop]) -> Vec<Jump> {
    let pts: Vec<(&Hop, f64)> = hops.iter().filter_map(|h| hop_avg(&h.rtts).map(|a| (h, a))).collect();
    let mut out = Vec::new();
    for i in 1..pts.len() {
        let (ph, prev) = pts[i - 1];
        let (h, v) = pts[i];
        if h.ttl < 2 {
            continue;
        }
        let rise = v - prev;
        if rise < JUMP_MS {
            continue;
        }
        let threshold = prev + rise / 2.0;
        let kind = if h.reached {
            JumpKind::Persistent
        } else {
            match pts[i + 1..].last() {
                None => JumpKind::Unclear,
                Some((_, last)) if *last >= threshold => JumpKind::Persistent,
                Some(_) => JumpKind::Isolated,
            }
        };
        out.push(Jump {
            from_ttl: ph.ttl,
            from_addr: ph.addr.clone(),
            to_ttl: h.ttl,
            to_addr: h.addr.clone(),
            rise_ms: rise,
            kind,
        });
    }
    out
}

// ---------------------------------------------------------------------------
// Formatting
// ---------------------------------------------------------------------------

fn ms(v: f64) -> String {
    if !v.is_finite() {
        "n/a".into()
    } else if v < 1.0 {
        "<1 ms".into()
    } else {
        format!("{v:.0} ms")
    }
}

fn opt_ms(v: Option<f64>) -> String {
    v.map(ms).unwrap_or_else(|| "n/a".into())
}

/// Escape text from outside Warden (targets, host names, adapter names, error
/// messages) so it cannot change the Markdown structure; line breaks become spaces.
pub fn md(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' | '`' | '*' | '_' | '[' | ']' | '<' | '>' | '#' | '|' => {
                o.push('\\');
                o.push(c);
            }
            '\r' | '\n' | '\t' => o.push(' '),
            c if c.is_control() => {}
            c => o.push(c),
        }
    }
    o
}

/// Reverse of `md` for on-screen display (drops the escaping backslashes).
pub fn unescape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(n) = chars.next() {
                o.push(n);
            }
        } else {
            o.push(c);
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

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

    fn hop(ttl: u8, addr: &str, rtts: &[Option<f64>], reached: bool) -> Hop {
        Hop {
            ttl,
            addr: if addr.is_empty() { None } else { Some(addr.into()) },
            hostname: None,
            rtts: rtts.to_vec(),
            reached,
        }
    }

    fn dns(name: &str, cached: f64, uncached: f64, current: bool) -> DnsResult {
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
            is_current: current,
        }
    }

    fn phase(median: f64) -> PhaseResult {
        PhaseResult {
            median_ms: Some(median),
            p95_ms: Some(median + 5.0),
            jitter_ms: 2.0,
            loss_pct: 0.0,
            samples: 40,
            throughput_mbps: Some(90.0),
            upload_mbps: None,
        }
    }

    fn full() -> ReportInput {
        ReportInput {
            generated_at: "2026-12-12 14:03".into(),
            ping: Some(PingInput {
                target: "1.1.1.1".into(),
                stats: PingStats {
                    last: Some(12.0),
                    avg: 14.0,
                    min: 10.0,
                    max: 90.0,
                    jitter: 12.5,
                    loss_pct: 5.0,
                    count: 120,
                },
                running: true,
            }),
            dns: Source::Done(vec![dns("Quad9", 8.0, 40.0, true), dns("Cloudflare", 4.0, 20.0, false)]),
            trace: Source::Done(TraceProgress {
                target: "1.1.1.1".into(),
                resolved: Some("1.1.1.1".into()),
                hops: vec![
                    hop(1, "192.168.1.1", &[Some(1.0), Some(35.0), Some(3.0)], false),
                    hop(2, "10.0.0.1", &[Some(8.0), Some(9.0), Some(10.0)], false),
                    hop(3, "", &[None, None, None], false),
                    hop(4, "203.0.113.4", &[Some(70.0), Some(72.0), Some(71.0)], false),
                    hop(5, "1.1.1.1", &[Some(72.0), Some(73.0), Some(74.0)], true),
                ],
                finished: true,
                ..Default::default()
            }),
            bloat: Source::Done(BloatInput {
                progress: BloatProgress {
                    finished: true,
                    idle: Some(phase(12.0)),
                    download: Some(phase(250.0)),
                    upload: Some(phase(60.0)),
                    grade: Some("D".into()),
                    added_ms: Some(238.0),
                    ..Default::default()
                },
                ping_target: "1.1.1.1".into(),
                settings: None,
            }),
            adapters: Source::Done(vec![AdapterInfo {
                name: "Wi-Fi".into(),
                description: "Intel(R) Wi-Fi 6 AX201".into(),
                status: "Up".into(),
                media: Some("Native 802.11".into()),
                is_primary: true,
                ..Default::default()
            }]),
            conn: Source::Done(crate::net_check::fixture(120, Some(1.0), 14.0, 0)),
        }
    }

    /// The report never presents ICMP results as game-server measurements.
    fn assert_no_game_claims(text: &str) {
        let lower = text.to_lowercase();
        for bad in [
            "game latency:",
            "game ping",
            "in-game ping:",
            "game-server latency:",
            "game server latency:",
            "game packet loss:",
            "your game server latency",
            "latency to the game server is",
        ] {
            assert!(!lower.contains(bad), "claims a game measurement: {bad}");
        }
        for line in lower.lines() {
            if line.contains("game") {
                assert!(line.contains("not "), "line mentions games without a negation: {line}");
            }
        }
    }

    fn assert_fixed_parts(text: &str) {
        assert!(text.contains(ICMP_CAVEAT));
        assert!(text.contains(GAME_SERVER_LINE));
        for h in [
            "## DNS response time (name lookups only)",
            "## Signs of local-network problems",
            "## Signs of ISP routing problems",
            "## Game-server performance (not measured)",
            "## Not measured in this session",
        ] {
            assert!(text.contains(h), "missing heading {h}");
        }
        assert_no_game_claims(text);
    }

    #[test]
    fn connection_check_section() {
        let text = build(&empty());
        assert!(text.contains("Not measured: run the connection check on Network > Connection diagnostics."));
        let text =
            build(&ReportInput { conn: Source::Done(crate::net_check::fixture(120, Some(1.0), 14.0, 0)), ..empty() });
        assert!(text.contains("## Connection check: your router and a public endpoint (ICMP)"), "{text}");
        assert!(text.contains("Latency to your router 192.168.1.1 (ICMP): typical 1.1 ms"), "{text}");
        assert!(text.contains("Latency to 1.1.1.1 (ICMP): typical 14 ms"), "{text}");
        assert!(
            text.contains("What it points to: Looks healthy: steady to your router and beyond it during the check.")
        );
        assert!(text.contains("The route to your router is wired."));
        assert_no_game_claims(&text);
        let failed = build(&ReportInput {
            conn: Source::Done(crate::net_check::CheckProgress {
                finished: true,
                error: Some("Could not resolve x".into()),
                ..Default::default()
            }),
            ..empty()
        });
        assert!(failed.contains("Not measured: the connection check did not produce a result (Could not resolve x)."));
        let no_router =
            build(&ReportInput { conn: Source::Done(crate::net_check::fixture(120, None, 14.0, 0)), ..empty() });
        assert!(no_router.contains("Router: no router on the route"), "{no_router}");
        assert!(!no_router.contains("didn't answer ping"), "{no_router}");
        assert!(
            no_router.contains("What it points to: The connection was steady. No router was found on the route"),
            "{no_router}"
        );
    }

    /// Behind a VPN the first router outside is the VPN provider's.
    #[test]
    fn the_isp_is_only_named_after_the_home_router() {
        let mut p = crate::net_check::fixture(120, Some(20.0), 40.0, 0);
        p.isp_hop = Some((2, "185.0.0.1".into()));
        p.isp_samples = vec![Some(30.0); 60];
        let report = |p: &crate::net_check::CheckProgress| {
            let md = build(&ReportInput { conn: Source::Done(p.clone()), ..empty() });
            section(&md, "Connection check: your router and a public endpoint (ICMP)").to_string()
        };
        assert!(report(&p).contains("Latency to your ISP's first router ("), "{}", report(&p));
        p.home_router = Some(false);
        let vpn = report(&p);
        assert!(vpn.contains("Latency to the first router outside the local network ("), "{vpn}");
        assert!(!vpn.contains("ISP"), "{vpn}");
        p.isp_hop = None;
        p.route_done = true;
        assert!(!report(&p).contains("ISP"), "{}", report(&p));
    }

    #[test]
    fn hostnames_never_reach_the_report() {
        const NAME: &str = "cpe-1-2-3.town.isp.example";
        let named = |ttl, addr: &str| Hop { hostname: Some(NAME.into()), ..hop(ttl, addr, &[Some(5.0)], false) };
        let mut conn = crate::net_check::fixture(120, Some(1.0), 14.0, 0);
        conn.public_samples = crate::net_check::fixture(120, Some(1.0), 40.0, 0).public_samples;
        conn.isp_hop = Some((2, "100.64.0.1".into()));
        conn.isp_samples = conn.public_samples.clone();
        conn.route = vec![named(1, "192.168.1.1"), named(2, "100.64.0.1")];
        assert!(conn.isp_label_on_screen().unwrap().contains(NAME), "the screen still shows it");
        let hops = vec![named(1, "192.168.1.1"), named(2, "100.64.0.1"), hop(3, "1.1.1.1", &[Some(9.0)], true)];
        let text = build(&ReportInput {
            conn: Source::Done(conn),
            trace: Source::Done(TraceProgress { target: "1.1.1.1".into(), hops, finished: true, ..Default::default() }),
            ..empty()
        });
        assert!(text.contains("Latency to your ISP's first router (hop 2, 100.64.0.1, once a second)"), "{text}");
        assert!(!text.contains("isp.example") && !text.contains("cpe-1-2-3"), "{text}");
    }

    #[test]
    fn empty_session_states_what_was_not_measured() {
        let text = build(&empty());
        assert_fixed_parts(&text);
        assert!(text.contains("## Public-endpoint latency (ICMP)"));
        assert!(text.contains("Not measured: run the DNS benchmark on Network > DNS and latency."));
        assert!(text.contains("Not measured: the latency monitor has no samples in this session."));
        assert!(text.contains("Not measured: run the bufferbloat test on Network > Connection diagnostics"));
        assert!(text.contains("Not measured: run a traceroute on Network > Connection diagnostics."));
        assert!(text.contains("Not measured: no adapter information, connection check, traceroute or bufferbloat test"));
        let missing = text.split("## Not measured in this session").nth(1).unwrap();
        for m in
            ["- DNS benchmark", "- Latency monitor", "- Bufferbloat test", "- Traceroute", "- Local-network checks"]
        {
            assert!(missing.contains(m), "missing list lacks {m}");
        }
        // No invented numbers.
        assert!(!text.contains(" ms"), "{text}");
    }

    #[test]
    fn full_session_report() {
        let text = build(&full());
        assert_fixed_parts(&text);
        // Latency label.
        assert!(text.contains("## Public-endpoint latency: latency to 1.1.1.1 (ICMP)"));
        assert!(text.contains("This is latency to 1.1.1.1 (ICMP), not latency to a game server."));
        assert!(text.contains("Average 14 ms · lowest 10 ms · highest 90 ms"));
        assert!(text.contains("ICMP echoes without a reply: 5% (6 of 120)"));
        assert!(text.contains("is not necessarily loss on your connection, and it is not game packet loss."));
        assert!(text.contains("varied noticeably (jitter 12.5 ms)"));
        assert!(text.contains("an occasional spike"));
        // DNS: sorted by score, current marked, lookups only.
        assert!(text.contains("| Cloudflare | 4 ms | 20 ms | 1.0 ms | 0% |"));
        assert!(text.contains("| Quad9 (in use when tested) | 8 ms | 40 ms | 1.0 ms | 0% |"));
        assert!(text.find("| Cloudflare").unwrap() < text.find("| Quad9").unwrap());
        assert!(text.contains("Fastest overall by Warden's score: Cloudflare."));
        // Bufferbloat.
        assert!(text.contains("## Latency under load (bufferbloat test): latency to 1.1.1.1 (ICMP)"));
        assert!(text.contains("| Idle | 12 ms | 17 ms | 2.0 ms | 0% | n/a |"));
        assert!(text.contains("| Download | 250 ms | 255 ms | 2.0 ms | 0% | 90.0 Mbps |"));
        assert!(text.contains("labelled \"latency to \\<endpoint\\> (ICMP)\""));
        assert!(text.contains("Bufferbloat grade: D (latency rose by about 238 ms while the connection was busy)."));
        // No combined phase in this run: no row for it, no p95 or caveat line without data.
        assert!(!text.contains("| Download + upload |"));
        assert!(!text.contains("95th percentile ping rose") && !text.contains("may understate"));
        // Local network: Wi-Fi, first-hop jitter, bufferbloat.
        let local = section(&text, "## Signs of local-network problems");
        assert!(local.contains("Your active connection uses Wi-Fi (Intel(R) Wi-Fi 6 AX201)."));
        assert!(local
            .contains("The first hop (192.168.1.1, usually your router) answered the traceroute in 1 ms to 35 ms."));
        assert!(local.contains("Bufferbloat grade D:"));
        assert!(local.contains("Checked: network adapters, connection check, traceroute first hop, bufferbloat test."));
        assert!(!local.contains("Not checked"));
        // ISP routing: jump from hop 2 to hop 4 carries through to the destination.
        let isp = section(&text, "## Signs of ISP routing problems");
        assert!(isp.contains("Based on one traceroute to 1.1.1.1 (reached in 5 hops)."));
        assert!(isp.contains(
            "Latency rises by about 62 ms between hop 2 (10.0.0.1) and hop 4 (203.0.113.4) and stays higher"
        ));
        assert!(!isp.contains("No large latency jumps"));
        // Everything available.
        assert!(text.contains("Every measurement this report can use was available."));
        assert!(!text.contains("Not measured:"));
    }

    fn section<'a>(text: &'a str, heading: &str) -> &'a str {
        let start = text.find(heading).unwrap();
        let rest = &text[start + heading.len()..];
        &rest[..rest.find("\n## ").unwrap_or(rest.len())]
    }

    #[test]
    fn custom_target_is_still_icmp_not_game_server() {
        let mut i = empty();
        i.ping = Some(PingInput {
            target: "192.0.2.10".into(),
            stats: PingStats { avg: 30.0, min: 29.0, max: 31.0, jitter: 0.5, count: 40, ..Default::default() },
            running: false,
        });
        let text = build(&i);
        assert_fixed_parts(&text);
        assert!(text.contains("## Public-endpoint latency: latency to 192.0.2.10 (ICMP)"));
        assert!(text.contains("This is latency to 192.0.2.10 (ICMP), not latency to a game server."));
        assert!(text.contains("monitor stopped when this report was generated"));
        assert!(text.contains("No instability visible in these samples."));
    }

    #[test]
    fn no_replies_and_few_samples() {
        let mut i = empty();
        i.ping = Some(PingInput {
            target: "9.9.9.9".into(),
            stats: PingStats { loss_pct: 100.0, count: 8, ..Default::default() },
            running: true,
        });
        let text = build(&i);
        assert_fixed_parts(&text);
        assert!(text.contains("No ICMP replies from 9.9.9.9. The endpoint may block or limit ICMP"));
        assert!(!text.contains("Average"));
        i.ping = Some(PingInput {
            target: "9.9.9.9".into(),
            stats: PingStats { avg: 10.0, min: 9.0, max: 11.0, count: 8, ..Default::default() },
            running: true,
        });
        let text = build(&i);
        assert!(text.contains("Only 8 samples: too few to judge stability."));
    }

    /// An echo without a reply takes up to 1 s, not 0.5 s: 120 of them can cover 120 s.
    #[test]
    fn time_covered_is_a_minimum_when_replies_are_late_or_missing() {
        let text = |loss_pct: f64, max: f64| {
            let stats = PingStats { avg: 12.0, min: 10.0, max, loss_pct, count: 120, ..Default::default() };
            build(&ReportInput { ping: Some(PingInput { target: "1.1.1.1".into(), stats, running: true }), ..empty() })
        };
        let steady = text(0.0, 20.0);
        assert!(steady.contains("one every 0.5 s, covering about the last 60 s"), "{steady}");
        for t in [text(100.0, 0.0), text(5.0, 20.0), text(0.0, 900.0)] {
            assert!(t.contains("one every 0.5 s or slower, covering at least the last 60 s"), "{t}");
        }
    }

    #[test]
    fn running_and_failed_sources_are_not_used() {
        let mut i = empty();
        i.dns = Source::Running;
        i.trace = Source::Failed("could not resolve \"x\"".into());
        i.bloat = Source::Running;
        i.adapters = Source::Failed("PowerShell failed".into());
        let text = build(&i);
        assert_fixed_parts(&text);
        assert!(text.contains("Not included: the DNS benchmark was still running when this report was generated."));
        assert!(text.contains("Not included: the bufferbloat test was still running"));
        assert!(text.contains("Not measured: the traceroute did not produce a result (could not resolve \"x\")."));
        assert!(text.contains("Not checked: network adapters (not read), connection check (no result), traceroute first hop (no traceroute)"));
    }

    #[test]
    fn route_jump_classification() {
        // Isolated: hop 3 slow, later hops fast again.
        let hops = vec![
            hop(1, "192.168.1.1", &[Some(1.0); 3], false),
            hop(2, "a", &[Some(10.0); 3], false),
            hop(3, "b", &[Some(120.0); 3], false),
            hop(4, "c", &[Some(12.0); 3], false),
            hop(5, "d", &[Some(13.0); 3], true),
        ];
        let j = route_jumps(&hops);
        assert_eq!(j.len(), 1);
        assert_eq!((j[0].from_ttl, j[0].to_ttl, j[0].kind), (2, 3, JumpKind::Isolated));
        let text = build(&ReportInput {
            trace: Source::Done(TraceProgress { target: "d".into(), hops, finished: true, ..Default::default() }),
            ..empty()
        });
        assert!(
            text.contains("Hop 3 (b) answered about 110 ms slower than hop 2 (a), but later hops are faster again.")
        );
        assert!(text.contains("No large latency jumps that carry through to later hops."));

        // Unclear: the jump is at the last answering hop and the destination wasn't reached.
        let hops = vec![
            hop(2, "a", &[Some(10.0); 3], false),
            hop(3, "b", &[Some(90.0); 3], false),
            hop(4, "", &[None; 3], false),
        ];
        assert_eq!(route_jumps(&hops)[0].kind, JumpKind::Unclear);

        // Destination itself is the jump: persistent.
        let hops = vec![hop(2, "a", &[Some(10.0); 3], false), hop(3, "b", &[Some(90.0); 3], true)];
        assert_eq!(route_jumps(&hops)[0].kind, JumpKind::Persistent);

        // Hop 1 -> 2 below threshold, and hop 1 never counts as an ISP jump target.
        let hops = vec![hop(1, "r", &[Some(100.0); 3], false), hop(2, "a", &[Some(130.0); 3], false)];
        assert!(route_jumps(&hops).is_empty());
        // Small rises are ignored.
        let hops = vec![hop(2, "a", &[Some(10.0); 3], false), hop(3, "b", &[Some(45.0); 3], true)];
        assert!(route_jumps(&hops).is_empty());
    }

    #[test]
    fn first_hop_and_adapters() {
        let tr = TraceProgress {
            hops: vec![hop(1, "192.168.1.1", &[Some(2.0), None, Some(4.0)], false)],
            ..Default::default()
        };
        let f = first_hop(&tr).unwrap();
        assert_eq!((f.min, f.max, f.avg, f.replies), (2.0, 4.0, 3.0, 2));
        let silent = TraceProgress { hops: vec![hop(1, "", &[None; 3], false)], ..Default::default() };
        assert!(first_hop(&silent).is_none());
        let text = build(&ReportInput { trace: Source::Done(TraceProgress { finished: true, ..silent }), ..empty() });
        assert!(text.contains("The first hop did not answer ICMP in the traceroute. Many routers do this"));

        let wired = AdapterInfo {
            name: "Ethernet".into(),
            status: "Up".into(),
            media: Some("802.3".into()),
            link_speed: Some("10 Mbps".into()),
            duplex: Some("Half".into()),
            ..Default::default()
        };
        assert!(!is_wifi(&wired));
        assert!(is_wifi(&AdapterInfo { media: Some("Native 802.11".into()), ..Default::default() }));
        assert!(is_wifi(&AdapterInfo { name: "WLAN".into(), ..Default::default() }));
        assert_eq!(link_mbps("1 Gbps"), Some(1000.0));
        assert_eq!(link_mbps("2.5 Gbps"), Some(2500.0));
        assert_eq!(link_mbps("100 Mbps"), Some(100.0));
        assert_eq!(link_mbps("fast"), None);
        let text = build(&ReportInput { adapters: Source::Done(vec![wired]), ..empty() });
        assert!(text.contains("Ethernet reports a link speed of 10 Mbps."));
        assert!(text.contains("Ethernet reports half duplex"));
        // Wi-Fi reports half duplex by design: never flagged.
        let wifi = AdapterInfo {
            name: "Wi-Fi".into(),
            status: "Up".into(),
            media: Some("Wi-Fi".into()),
            duplex: Some("Half".into()),
            ..Default::default()
        };
        let text = build(&ReportInput { adapters: Source::Done(vec![wifi]), ..empty() });
        assert!(!text.contains("half duplex"), "{text}");
        let text = build(&ReportInput { adapters: Source::Done(vec![]), ..empty() });
        assert!(text.contains("No active network adapter was identified."));
        assert!(!text.contains("No signs of local-network problems"), "nothing was measured: {text}");
        assert!(text.contains("network adapters (no active one)"));
    }

    /// The sections on the home network and the ISP agree with the connection check.
    #[test]
    fn the_sections_agree_with_the_connection_check() {
        use crate::net_check::{fixture, CheckProgress};
        let parts = |p: CheckProgress| {
            let text = build(&ReportInput { conn: Source::Done(p), ..empty() });
            let s = |h: &str| section(&text, h).to_string();
            (s("## Signs of local-network problems"), s("## Signs of ISP routing problems"))
        };
        let lossy = |ms: f64| (0..120).map(|i| (i % 10 != 0).then_some(ms)).collect::<Vec<_>>();
        // Healthy: checked, no signs.
        let (local, isp) = parts(fixture(120, Some(1.0), 14.0, 0));
        assert!(local.contains("No signs of local-network") && local.contains("Checked: connection check."), "{local}");
        assert!(!isp.contains("Connection check:"), "{isp}");
        // Loss from the router on.
        let mut p = fixture(120, Some(1.0), 14.0, 0);
        (p.router_samples, p.public_samples) = (lossy(1.0), lossy(14.0));
        let (local, isp) = parts(p.clone());
        assert!(local.contains("Connection check: Unsteady at your router: most likely your home network."), "{local}");
        assert!(!local.contains("No signs") && !isp.contains("Connection check:"), "{local} {isp}");
        // Loss only beyond the router.
        p.router_samples = vec![Some(1.0); 120];
        let (local, isp) = parts(p.clone());
        assert!(local.contains("No signs of local-network problems"), "{local}");
        assert!(isp.contains("Connection check: Steady to your router, unsteady beyond it"), "{isp}");
        // Somewhere, but not known where: never "no signs".
        p.home_router = Some(false);
        let (local, _) = parts(p);
        assert!(local.contains("can't tell where") && !local.contains("No signs"), "{local}");
        // A check that can't judge the home network isn't counted as one.
        let (local, _) = parts(fixture(10, Some(1.0), 14.0, 0));
        assert!(local.contains("Not measured:") && local.contains("couldn't judge the home network"), "{local}");
    }

    #[test]
    fn results_without_an_answer_arent_shown_as_fine() {
        let tr = |hops: Vec<Hop>| TraceProgress { target: "d".into(), hops, finished: true, ..Default::default() };
        // One hop answered: nothing to compare it with.
        let i = ReportInput {
            trace: Source::Done(tr(vec![hop(1, "", &[None; 3], false), hop(2, "a", &[Some(9.0); 3], false)])),
            bloat: Source::Done(BloatInput {
                progress: BloatProgress { finished: true, idle: Some(phase(12.0)), ..Default::default() },
                ping_target: "1.1.1.1".into(),
                settings: None,
            }),
            ..empty()
        };
        let text = build(&i);
        assert!(text.contains("Too few hops answered to judge the route."), "{text}");
        assert!(!text.contains("No large latency jumps") && !text.contains("No signs of local-network"), "{text}");
        assert!(
            text.contains("traceroute first hop (no answer), latency under load (the bufferbloat test gave no grade)")
        );
        // Behind a VPN the first hop isn't called the router.
        let mut p = crate::net_check::fixture(120, Some(20.0), 40.0, 0);
        p.home_router = Some(false);
        let hops = vec![hop(1, "10.8.0.1", &[Some(40.0), Some(90.0), Some(41.0)], false)];
        let text = build(&ReportInput { trace: Source::Done(tr(hops)), conn: Source::Done(p), ..empty() });
        assert!(!text.contains("usually your router"), "{text}");
        assert!(text.contains("traceroute first hop (not confirmed as your router)"), "{text}");
    }

    /// Prints the synthetic full and empty reports for review:
    /// `cargo test print_sample_reports -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn print_sample_reports() {
        println!("{}\n----------\n{}", build(&full()), build(&empty()));
    }

    #[test]
    fn outside_text_cannot_break_markdown() {
        assert_eq!(md("a|b\n# c_d"), "a\\|b \\# c\\_d");
        assert_eq!(unescape(&md("x|y*z [w]")), "x|y*z [w]");
        let mut i = empty();
        i.ping = Some(PingInput {
            target: "evil|host\n## Fake heading".into(),
            stats: PingStats { avg: 5.0, min: 5.0, max: 5.0, count: 30, ..Default::default() },
            running: true,
        });
        let text = build(&i);
        assert!(!text.lines().any(|l| l.starts_with("## Fake")));
        assert!(text.contains("latency to evil\\|host \\#\\# Fake heading (ICMP)"));
    }

    #[test]
    fn bloat_combined_phase_p95_and_caveat() {
        let mut i = full();
        if let Source::Done(b) = &mut i.bloat {
            let mut both = phase(300.0);
            both.throughput_mbps = Some(40.0);
            both.upload_mbps = Some(8.5);
            b.progress.both = Some(both);
            b.progress.added_p95_ms = Some(288.0);
            b.progress.may_understate = true;
        }
        let text = build(&i);
        assert!(text.contains("| Download + upload | 300 ms | 305 ms | 2.0 ms | 0% | 40.0 Mbps down, 8.5 Mbps up |"));
        assert!(text.contains("95th percentile ping rose by about 288 ms under load."));
        assert!(text.contains("may understate bufferbloat"));
    }
}
