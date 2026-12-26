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
//!
//! 0.9 additions (network research, roadmap items 4 and 5), all in the same
//! user-started run and all read-only:
//! - a short traceroute (8 hops, the existing traceroute code) finds the
//!   ISP's first router, the first public hop after the home network, which
//!   is then pinged once a second. Trouble there that carries through to the
//!   public endpoint points to the ISP; trouble that starts later points to
//!   the route. Trouble only at that router (not carried through) is that
//!   router answering ping at low priority and is not counted.
//! - this PC's own traffic, once a second from the adapter counters
//!   (`net_busy`): unsteady while the PC was busy points to the traffic.
//! - an IPv6 line: ten echoes to Cloudflare's IPv6 resolver. Information
//!   only; it never changes the verdict and Warden never suggests turning
//!   IPv6 off.

use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::net_busy::{summarize, PreCheck, Rate, Sampler, TrafficSummary};
use crate::net_ping::{resolve_v4, send_echo, IcmpHandle};
use crate::net_trace::{Hop, TraceProgress};
use crate::util::{capitalise, lock};

/// The ISP's first router is pinged once a second (lighter on a router's
/// control plane than the 2 per second of the two main targets).
pub const ISP_INTERVAL_MS: u64 = 1000;
/// Hops in the short traceroute that finds the ISP's first router.
pub const SHORT_TRACE_HOPS: u8 = 8;
/// IPv6 reachability target: Cloudflare's IPv6 resolver (the IPv6 twin of 1.1.1.1).
pub const IPV6_TARGET: &str = "2606:4700:4700::1111";
/// IPv6 echoes, one a second at the start of the check.
pub const IPV6_ECHOES: usize = 10;

/// One echo per target every this many milliseconds (as the latency monitor).
pub const INTERVAL_MS: u64 = 500;
/// Lengths offered (s). Five minutes is the research procedure's idle run.
pub const DURATIONS: [u32; 3] = [30, 60, 300];
pub const DEFAULT_SECS: u32 = 60;
pub const DEFAULT_PUBLIC: &str = "1.1.1.1";

/// Fewest echoes per target before anything is judged (30 s).
pub const MIN_JUDGE: usize = 60;
/// Echoes per target in about five minutes, the longest check.
const LONG_CHECK: usize = 580;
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
    /// The same with spikes left out: what the verdict uses, so one slow reply
    /// alone (a mean moves with it) never makes a target unsteady.
    pub calm_jitter_ms: Option<f64>,
    /// Replies above 2 x median + SPIKE_ADD_MS.
    pub spikes: usize,
}

impl TargetStats {
    fn lost(&self) -> usize {
        self.sent - self.replies
    }

    /// Fewer than MIN_JUDGE places on the schedule. A lost echo takes up to
    /// two (it waits 1 s) and is recorded once.
    fn too_short(&self) -> bool {
        self.sent + self.lost() < MIN_JUDGE
    }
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
    let jitter = |v: &[f64]| {
        (v.len() >= 2).then(|| v.windows(2).map(|w| (w[1] - w[0]).abs()).sum::<f64>() / (v.len() - 1) as f64)
    };
    let calm: Vec<f64> = ok.iter().copied().filter(|v| *v <= 2.0 * median + SPIKE_ADD_MS).collect();
    s.jitter_ms = jitter(&ok);
    s.calm_jitter_ms = jitter(&calm);
    s.spikes = ok.len() - calm.len();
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
    /// Nothing unsteady, but the router didn't answer (some don't), so the
    /// home network can't be separated.
    RouterSilent,
    /// Nothing unsteady, but no router on the route (some VPNs), so nothing
    /// before the endpoint was pinged.
    NoRouter,
    /// Unsteady at the router: the home network (Wi-Fi, cable, adapter).
    HomeNetwork,
    /// Steady at the router, unsteady beyond it, and the ISP's first router
    /// wasn't measured well enough to separate the ISP from the route.
    BeyondRouter,
    /// Steady at the router; the ISP's first router and the public endpoint
    /// unsteady together: most likely the ISP.
    Isp,
    /// Steady at the router and the ISP's first router; unsteady further
    /// along: most likely the route (later hops).
    Route,
    /// Unsteady while this PC was downloading or uploading: most likely that traffic.
    Busy,
    /// Unsteady, but the first hop isn't confirmed as the home router (VPN,
    /// unknown adapter), didn't answer or wasn't found.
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
    /// This PC's own traffic during a small part of the check could account
    /// for what was seen, so the verdict isn't sure.
    pub maybe_traffic: bool,
}

/// The kind of trouble a target shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Symptom {
    /// Jitter or spikes.
    Delay,
    /// Echoes without a reply.
    Loss,
}

/// Why a target is unsteady (empty: steady). None of these is judged with
/// fewer than MIN_JUDGE echoes.
pub fn unsteady(s: &TargetStats, jitter_limit: f64) -> Vec<(Symptom, String)> {
    let mut why = Vec::new();
    if let Some(j) = s.calm_jitter_ms.filter(|j| *j > jitter_limit) {
        let without = if s.spikes > 0 { " with spikes left out" } else { "" };
        why.push((Symptom::Delay, format!("jitter {j:.1} ms{without} (above {jitter_limit:.0} ms)")));
    }
    if s.spikes >= UNSTEADY_SPIKES {
        let text = format!("{} spikes (replies above twice the median plus {SPIKE_ADD_MS:.0} ms)", s.spikes);
        why.push((Symptom::Delay, text));
    }
    if s.loss_ci.0 > LOSS_FLOOR_PCT {
        let text =
            format!("{:.1}% without a reply (95% interval {:.1} to {:.1}%)", s.loss_pct, s.loss_ci.0, s.loss_ci.1);
        why.push((Symptom::Loss, text));
    }
    why
}

fn reasons(why: &[(Symptom, String)]) -> String {
    why.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>().join("; ")
}

type Reasons = Vec<(Symptom, String)>;

/// Pure: what makes a router on the way unsteady, split into (carried through
/// to the public endpoint, only in that router's own replies). Everything sent
/// to the endpoint passes the router too, so real trouble there shows up at
/// the endpoint as the same kind of trouble (`public_why`), and as no less loss.
fn split_carried(hop: Reasons, loss_low: f64, public_why: &Reasons, public: &TargetStats) -> (Reasons, Reasons) {
    hop.into_iter().partition(|(kind, _)| {
        public_why.iter().any(|(k, _)| k == kind) && (*kind != Symptom::Loss || public.loss_ci.1 >= loss_low)
    })
}

/// Lost echoes that aren't enough to count as a fault are still named.
fn loss_note(public: &TargetStats) -> Option<String> {
    let lost = public.lost();
    let long = public.sent + lost >= LONG_CHECK;
    (lost > 0).then(|| {
        format!(
            "{lost} of {} echoes to the public endpoint got no reply: too few to tell whether that is a fault. {}",
            public.sent,
            if long { "Run the check again at another time of day." } else { "Run the 5-minute check to find out." }
        )
    })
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

/// Pure: what the two targets together point to (no ISP hop, no traffic
/// readings: the 0.8 check). See [`judge`].
#[cfg(test)]
pub fn interpret(router: Option<&TargetStats>, public: &TargetStats, wifi: Option<bool>, home: bool) -> Reading {
    judge(&Evidence { router, isp: None, isp_label: None, public, wifi, home, traffic: None })
}

/// Everything the verdict is judged from.
#[derive(Clone, Copy, Debug)]
pub struct Evidence<'a> {
    /// The router (None: no router on the route).
    pub router: Option<&'a TargetStats>,
    /// The ISP's first router, pinged once a second (None: not found or not pinged).
    pub isp: Option<&'a TargetStats>,
    /// How to name the ISP's first router ("hop 2 (100.64.0.1)").
    pub isp_label: Option<&'a str>,
    pub public: &'a TargetStats,
    /// The connection to the router is Wi-Fi (None: unknown).
    pub wifi: Option<bool>,
    /// The first hop is confirmed as the home router (a private address on a
    /// physical Ethernet or Wi-Fi adapter); with a VPN or an unknown adapter
    /// it is not, and nothing is put down to the home network.
    pub home: bool,
    /// This PC's own traffic during the check.
    pub traffic: Option<&'a TrafficSummary>,
}

/// Fewest echoes to the ISP's first router before it's judged (once a second).
pub const MIN_ISP_JUDGE: usize = 20;

/// The ISP's first router answered often enough to be judged at all. Many
/// routers answer ping at low priority or not at all, so mostly-silent is
/// "can't tell", not a fault.
fn isp_usable(s: &TargetStats) -> bool {
    s.sent >= MIN_ISP_JUDGE && s.replies * 2 >= s.sent
}

/// Pure: one verdict from the router, the ISP's first router, the public
/// endpoint and this PC's own traffic. Order: too short / no replies; busy
/// (this PC's traffic while anything was unsteady); router silent; first hop
/// not the home router (VPN); home network; ISP; route (or "ISP or route"
/// when the ISP's router can't be judged); healthy.
pub fn judge(e: &Evidence) -> Reading {
    let mut r = verdict(e);
    note_short_traffic(&mut r, e);
    r
}

/// Traffic too short to call the whole check busy is still named next to
/// trouble. When there are no more slow or lost echoes than fit in those
/// seconds, it could be all there is to it, so the headline says so.
fn note_short_traffic(r: &mut Reading, e: &Evidence) {
    let Some(t) = e.traffic.filter(|t| t.busy_secs > 0 && !t.busy()) else { return };
    match r.pointer {
        Pointer::HomeNetwork | Pointer::BeyondRouter | Pointer::Isp | Pointer::Route | Pointer::Unclassified => {}
        _ => return,
    }
    let bad = e.public.spikes + e.public.lost();
    // Jitter through the whole check doesn't come from a few busy seconds.
    let jittery = |s: &TargetStats, limit: f64| s.calm_jitter_ms.is_some_and(|j| j > limit);
    let throughout = jittery(e.public, PUBLIC_JITTER_MS)
        || (r.pointer == Pointer::HomeNetwork && e.router.is_some_and(|g| jittery(g, ROUTER_JITTER_MS)));
    r.maybe_traffic = !throughout && bad > 0 && bad <= (t.busy_secs + 1) * (1000 / INTERVAL_MS) as usize;
    let mut text = format!("This PC was downloading or uploading for {} of the {} s.", t.busy_secs, t.secs);
    if r.maybe_traffic {
        text.push_str(" That alone could explain it: pause downloads and run the check again.");
        if r.headline.contains("most likely") {
            r.headline = format!(
                "{}, or this PC's own traffic at the time.",
                r.headline.trim_end_matches('.').replace("most likely", "possibly")
            );
        }
    }
    r.points.push(text);
}

fn verdict(e: &Evidence) -> Reading {
    let (router, public, wifi, home) = (e.router, e.public, e.wifi, e.home);
    let hop = if home { "your router" } else { "the first hop" };
    let mut r = Reading {
        pointer: Pointer::Steady,
        headline: String::new(),
        points: Vec::new(),
        next: Vec::new(),
        maybe_traffic: false,
    };
    let short = public.too_short() || router.is_some_and(|g| g.too_short());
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
        r.headline = match router {
            Some(_) => "Neither the router nor the public endpoint answered.".into(),
            None => "The public endpoint didn't answer, and no router was found on the route.".into(),
        };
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
    if public.replies == 0 {
        r.pointer = Pointer::NoReplies;
        r.headline = format!("The public endpoint never answered, so only the way to {hop} was checked.");
        let router_why = router_ok.map(|g| unsteady(g, ROUTER_JITTER_MS)).unwrap_or_default();
        r.points.push(if router_why.is_empty() {
            format!("{} answered steadily.", capitalise(hop))
        } else {
            format!("{}: {}.", capitalise(hop), reasons(&router_why))
        });
        r.next.push(
            "It may block ping, or the internet connection was down. Try another public endpoint, such as 1.1.1.1 or \
             8.8.8.8."
                .into(),
        );
        return r;
    }
    // For what came from the router, the endpoint is held to the router's tighter limit.
    let seen = unsteady(public, ROUTER_JITTER_MS);
    let (router_why, router_only) =
        router_ok.map(|g| split_carried(unsteady(g, ROUTER_JITTER_MS), g.loss_ci.0, &seen, public)).unwrap_or_default();
    let busy = e.traffic.filter(|t| t.busy());
    if let Some(t) = busy.filter(|_| !(router_why.is_empty() && public_why.is_empty())) {
        r.pointer = Pointer::Busy;
        r.headline = "Unsteady while this PC was downloading or uploading: most likely that traffic.".into();
        r.points.push(format!("This PC's own traffic: {}.", t.text()));
        if !router_why.is_empty() {
            r.points.push(format!("{}: {}.", capitalise(hop), reasons(&router_why)));
        }
        if !public_why.is_empty() {
            r.points.push(format!("Public endpoint: {}.", reasons(&public_why)));
        }
        r.points.push(
            "A download or upload fills the queue in your router (or on Wi-Fi), so every ping waits behind it \
             (bufferbloat). That is expected while the line is busy, and says little about the connection when it's \
             quiet."
                .into(),
        );
        r.next.push(
            "Pause downloads, updates and streams on this PC, then run the check again to test the connection itself."
                .into(),
        );
        r.next.push(
            "To see how much a busy line slows your connection, run the bufferbloat test. Smart queue management \
             (SQM) on the router, if it has it, is the setting that addresses this."
                .into(),
        );
        return r;
    }
    if router_ok.is_none() {
        r.pointer = if router.is_some() { Pointer::RouterSilent } else { Pointer::NoRouter };
        let what = match router {
            Some(_) => format!("{hop} didn't answer ping"),
            None => "no router was found on the route".into(),
        };
        r.points.push(match router {
            Some(_) => "Some routers don't reply to ping. That is normal and not a fault. Without the router's \
                        replies, Warden can only judge the whole path."
                .into(),
            None => "That is normal with some VPNs. Only the whole path to the public endpoint was measured.".into(),
        });
        if public_why.is_empty() {
            r.headline = format!(
                "The connection was steady. {}, so your home network can't be judged on its own.",
                capitalise(&what)
            );
            r.points.push("The whole path was steady during the check.".into());
            r.points.extend(loss_note(public));
            return r;
        }
        r.pointer = Pointer::Unclassified;
        r.headline = format!("Unsteady, but {what}, so Warden can't tell where.");
        r.points.push(format!("Public endpoint: {}.", reasons(&public_why)));
        r.next.push(match (home, wifi) {
            (false, _) => VPN_OFF.into(),
            (true, Some(true)) => "Run the check again over an Ethernet cable. If it is steady then, the trouble is \
                                   on your Wi-Fi."
                .into(),
            (true, _) => KEEP_REPORTS.into(),
        });
        return r;
    }
    if !home && !(router_why.is_empty() && public_why.is_empty()) {
        r.pointer = Pointer::Unclassified;
        r.headline = "Unsteady during the check, but Warden can't tell where.".into();
        if !router_why.is_empty() {
            r.points.push(format!("First hop: {}.", reasons(&router_why)));
        }
        if !public_why.is_empty() {
            r.points.push(format!("Public endpoint: {}.", reasons(&public_why)));
        }
        r.points.push(
            "The first hop could not be confirmed as your home router (a VPN or a second router can come first), so \
             the home network can't be told apart from the rest."
                .into(),
        );
        r.next.push(VPN_OFF.into());
        return r;
    }
    if !router_why.is_empty() {
        r.pointer = Pointer::HomeNetwork;
        r.headline = "Unsteady at your router: most likely your home network.".into();
        r.points.push(format!("Router: {}.", reasons(&router_why)));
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
    let isp = e.isp.filter(|s| isp_usable(s));
    let (isp_why, isp_only) =
        isp.map(|s| split_carried(unsteady(s, PUBLIC_JITTER_MS), s.loss_ci.0, &public_why, public)).unwrap_or_default();
    let isp_name = outside_router(home);
    let isp_name = e.isp_label.map(|l| format!("{isp_name} ({l})")).unwrap_or(isp_name.into());
    let own_replies: Vec<String> = [(hop, &router_only), (isp_name.as_str(), &isp_only)]
        .into_iter()
        .filter(|(_, why)| !why.is_empty())
        .map(|(name, why)| {
            format!(
                "{} answered unsteadily ({}), but that didn't carry through to the public endpoint: routers often \
                 answer ping at low priority, so this isn't a fault.",
                capitalise(name),
                reasons(why)
            )
        })
        .collect();
    if !public_why.is_empty() {
        r.points.push(format!("Public endpoint: {}.", reasons(&public_why)));
        match isp {
            Some(_) if !isp_why.is_empty() => {
                r.pointer = Pointer::Isp;
                r.headline = if router_only.is_empty() {
                    "Steady to your router, unsteady from your ISP's first router on: most likely your ISP.".into()
                } else {
                    "Unsteady from your ISP's first router on: most likely your ISP.".into()
                };
                r.points.push(format!("{}: {}.", capitalise(&isp_name), reasons(&isp_why)));
                r.points.push(
                    "The trouble starts at the first router outside your home and carries through to the public \
                     endpoint, so it isn't just one router answering ping slowly. Your home network looked fine."
                        .into(),
                );
                r.next.push(KEEP_REPORTS.into());
                r.next.push(
                    "Restarting your modem or router is a harmless first step. If it keeps happening, contact your \
                     ISP with the saved reports."
                        .into(),
                );
            }
            Some(_) => {
                r.pointer = Pointer::Route;
                r.headline = if own_replies.is_empty() {
                    format!(
                        "Steady to your router and {isp_name}, unsteady further along: most likely the route beyond it."
                    )
                } else {
                    format!("Unsteady beyond {isp_name}: most likely the route after it.")
                };
                r.points.push(
                    "Further along are your ISP's wider network, the links between networks and the endpoint itself. \
                     Busy evening links are common there, and no PC setting changes them. Public endpoints can also \
                     deprioritise ping."
                        .into(),
                );
                r.next.push(
                    "Try another public endpoint (for example 8.8.8.8 or 9.9.9.9). If only one endpoint is unsteady, \
                     the trouble is on the way to it, not on your connection."
                        .into(),
                );
                r.next.push(KEEP_REPORTS.into());
            }
            None => {
                r.pointer = Pointer::BeyondRouter;
                r.headline = if router_only.is_empty() {
                    "Steady to your router, unsteady beyond it: most likely your ISP or the route.".into()
                } else {
                    "Unsteady beyond your router: most likely your ISP or the route.".into()
                };
                r.points.push(
                    "Your home network looked fine during the check. Public endpoints can also deprioritise ping, so \
                     try another endpoint before concluding."
                        .into(),
                );
                if e.isp.is_some() {
                    r.points.push(
                        "Your ISP's first router didn't answer often enough to tell your ISP apart from the rest of \
                         the route (many routers answer ping at low priority; that is not a fault)."
                            .into(),
                    );
                }
                r.next.push(KEEP_REPORTS.into());
            }
        }
        r.points.extend(own_replies);
        return r;
    }
    r.pointer = Pointer::Steady;
    r.headline = format!("Looks healthy: steady to {hop} and beyond it during the check.");
    r.points.extend(loss_note(public));
    r.points.extend(own_replies);
    if let Some(t) = busy {
        r.points.push(format!(
            "This PC was busy during part of the check ({}) and the connection stayed steady.",
            t.text()
        ));
    }
    r.next.push(
        "If games still lag, check the connection under load with the bufferbloat test, and compare with the game's \
         own network graph: game servers are not measured by Warden."
            .into(),
    );
    r
}

const VPN_OFF: &str = "If you use a VPN, turn it off and run the check again to test your own connection.";
const KEEP_REPORTS: &str = "Run the check again at another time of day and keep each report (Generate report, then \
                            Keep in history). If it persists, the saved reports are evidence for your ISP.";

/// What to call the first router outside the local network. Behind a VPN it
/// is the VPN provider's, so it is your ISP's only after the home router.
pub fn outside_router(home: bool) -> &'static str {
    if home {
        "your ISP's first router"
    } else {
        "the first router outside the local network"
    }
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
// The ISP's first router and IPv6 (pure parts)
// ---------------------------------------------------------------------------

/// Addresses that belong to a home network (and so are not the ISP's):
/// private, link-local, loopback, unspecified. Carrier-grade NAT
/// (100.64.0.0/10) is the ISP's own network and counts as the ISP.
fn home_side(ip: Ipv4Addr) -> bool {
    ip.is_private() || ip.is_link_local() || ip.is_loopback() || ip.is_unspecified()
}

/// Pure: the ISP's first router in a traceroute: the first hop after hop 1
/// that answered from an address outside the home network. None when the
/// public endpoint itself comes first (nothing in between to separate), or
/// no such hop answered.
pub fn isp_hop(hops: &[Hop], router: Option<&str>) -> Option<(u8, Ipv4Addr)> {
    for h in hops.iter().filter(|h| h.ttl >= 2) {
        let Some(ip) = h.addr.as_deref().and_then(|a| a.parse::<Ipv4Addr>().ok()) else { continue };
        if h.reached {
            return None;
        }
        if home_side(ip) || router == Some(h.addr.as_deref().unwrap_or_default()) {
            continue;
        }
        return Some((h.ttl, ip));
    }
    None
}

/// What the IPv6 echoes found.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Ipv6State {
    #[default]
    NotChecked,
    Running,
    /// Windows has no IPv6 route to the internet on this connection.
    NoRoute,
    /// A route exists but nothing answered.
    NoReply {
        sent: usize,
    },
    Works {
        sent: usize,
        replies: usize,
        median_ms: f64,
    },
}

/// One IPv6 echo's outcome.
#[derive(Clone, Copy, Debug, PartialEq)]
enum V6Echo {
    Reply(f64),
    Timeout,
    NoRoute,
}

/// IP_REQ_TIMED_OUT (IP_STATUS_BASE + 10).
const IP_REQ_TIMED_OUT: u32 = 11010;

/// Pure: an Icmp6SendEcho2 result. Replies with status 0 count; a time-out
/// means a route that nobody answered on; every other failure (no route,
/// network unreachable, no IPv6 address) means no IPv6 route.
fn v6_outcome(n: u32, last_err: u32, status: u32, rtt_ms: f64) -> V6Echo {
    if n > 0 && status == 0 {
        V6Echo::Reply(rtt_ms)
    } else if (n > 0 && status == IP_REQ_TIMED_OUT) || (n == 0 && last_err == IP_REQ_TIMED_OUT) {
        V6Echo::Timeout
    } else {
        V6Echo::NoRoute
    }
}

/// Pure: echoes so far into a state. All "no route": NoRoute.
fn v6_state(echoes: &[V6Echo]) -> Ipv6State {
    let ok: Vec<f64> = echoes.iter().filter_map(|e| if let V6Echo::Reply(v) = e { Some(*v) } else { None }).collect();
    if !ok.is_empty() {
        let mut sorted = ok.clone();
        sorted.sort_by(f64::total_cmp);
        return Ipv6State::Works { sent: echoes.len(), replies: ok.len(), median_ms: pct(&sorted, 50.0) };
    }
    if echoes.iter().all(|e| *e == V6Echo::NoRoute) {
        Ipv6State::NoRoute
    } else {
        Ipv6State::NoReply { sent: echoes.len() }
    }
}

/// Pure: the IPv6 line. `v4_ms`: the IPv4 typical round trip to the same
/// provider, when there is one. Information only: no advice to change IPv6.
pub fn ipv6_line(s: &Ipv6State, v4_ms: Option<f64>) -> Option<String> {
    match s {
        Ipv6State::NotChecked => None,
        Ipv6State::Running => Some("IPv6: checking…".into()),
        Ipv6State::NoRoute => Some(
            "IPv6: not set up on this connection. That is common and not a fault: games and Windows use IPv4.".into(),
        ),
        Ipv6State::NoReply { sent } => Some(format!(
            "IPv6: set up, but none of {sent} echoes to {IPV6_TARGET} came back. Apps fall back to IPv4 when IPv6 \
             doesn't answer; if websites or game launchers are slow to start connecting, mention this to your ISP."
        )),
        Ipv6State::Works { sent, replies, median_ms } => {
            let cmp = v4_ms.map(|v4| format!(" (IPv4 to the same provider: {})", fmt_ms(v4))).unwrap_or_default();
            Some(format!(
                "IPv6: works, {replies} of {sent} echoes answered, typical {}{cmp}. IPv4 and IPv6 can take \
                 different routes, so a game may see either.",
                fmt_ms(*median_ms)
            ))
        }
    }
}

/// One IPv6 echo (Icmp6SendEcho2, 32-byte payload, 1 s timeout).
fn echo_v6(handle: windows_sys::Win32::Foundation::HANDLE, dest: Ipv6Addr) -> V6Echo {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::NetworkManagement::IpHelper::{Icmp6SendEcho2, ICMPV6_ECHO_REPLY_LH};
    use windows_sys::Win32::Networking::WinSock::{AF_INET6, SOCKADDR_IN6};
    // SAFETY: zeroed SOCKADDR_IN6 is a valid "unspecified" address.
    let mut src: SOCKADDR_IN6 = unsafe { std::mem::zeroed() };
    src.sin6_family = AF_INET6;
    let mut dst: SOCKADDR_IN6 = unsafe { std::mem::zeroed() };
    dst.sin6_family = AF_INET6;
    dst.sin6_addr.u.Byte = dest.octets();
    let payload = [0x61u8; 32];
    // Reply header + payload + room for an ICMPv6 error; u64 for alignment.
    let mut reply = vec![0u64; (std::mem::size_of::<ICMPV6_ECHO_REPLY_LH>() + payload.len() + 8 + 256).div_ceil(8)];
    let t0 = Instant::now();
    // SAFETY: synchronous call (no event, no APC); every pointer outlives it
    // and `reply`'s length is passed in bytes.
    let n = unsafe {
        Icmp6SendEcho2(
            handle,
            std::ptr::null_mut(),
            None,
            std::ptr::null(),
            &src,
            &dst,
            payload.as_ptr() as *const _,
            payload.len() as u16,
            std::ptr::null(),
            reply.as_mut_ptr() as *mut _,
            (reply.len() * 8) as u32,
            1000,
        )
    };
    let rtt = t0.elapsed().as_secs_f64() * 1000.0;
    let last_err = if n == 0 { unsafe { GetLastError() } } else { 0 };
    // SAFETY: the buffer is at least one reply header long.
    let hdr: ICMPV6_ECHO_REPLY_LH = unsafe { std::ptr::read_unaligned(reply.as_ptr() as *const ICMPV6_ECHO_REPLY_LH) };
    v6_outcome(n, last_err, hdr.Status, rtt)
}

/// IPV6_ECHOES echoes, one a second, into `slot.ipv6`. Stops on cancel.
fn run_ipv6(slot: &Arc<Mutex<CheckProgress>>, cancel: &AtomicBool, repaint: &Arc<dyn Fn() + Send + Sync>) {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::NetworkManagement::IpHelper::{Icmp6CreateFile, IcmpCloseHandle};
    let Ok(dest) = IPV6_TARGET.parse::<Ipv6Addr>() else { return };
    // SAFETY: plain handle creation; closed below.
    let h = unsafe { Icmp6CreateFile() };
    if h.is_null() || h == INVALID_HANDLE_VALUE {
        lock(slot).ipv6 = Ipv6State::NoRoute;
        repaint();
        return;
    }
    lock(slot).ipv6 = Ipv6State::Running;
    let t0 = Instant::now();
    let mut echoes = Vec::new();
    for k in 0..IPV6_ECHOES {
        let due = t0 + Duration::from_secs(k as u64);
        if !sleep_until(due, cancel) {
            break;
        }
        echoes.push(echo_v6(h, dest));
        // An immediate "no route" won't change: stop after three.
        if echoes.len() >= 3 && echoes.iter().all(|e| *e == V6Echo::NoRoute) {
            break;
        }
    }
    // SAFETY: the handle from Icmp6CreateFile above.
    unsafe { IcmpCloseHandle(h) };
    if !echoes.is_empty() {
        lock(slot).ipv6 = v6_state(&echoes);
    } else {
        lock(slot).ipv6 = Ipv6State::NotChecked;
    }
    repaint();
}

/// Sleep until `due` in short steps; false when cancelled.
fn sleep_until(due: Instant, cancel: &AtomicBool) -> bool {
    loop {
        if cancel.load(Ordering::SeqCst) {
            return false;
        }
        let now = Instant::now();
        if now >= due {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20).min(due - now));
    }
}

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
    /// The short traceroute toward the public endpoint (0.9), as far as it got.
    pub route: Vec<Hop>,
    pub route_done: bool,
    pub route_error: Option<String>,
    /// The ISP's first router found by the short traceroute: (hop number, address).
    pub isp_hop: Option<(u8, String)>,
    /// Echoes to the ISP's first router, once a second.
    pub isp_samples: Vec<Option<f64>>,
    pub ipv6: Ipv6State,
    /// This PC's traffic, one reading a second.
    pub traffic: Vec<Rate>,
    /// The busy pre-check run just before (None: not run, as in 0.8 reports).
    pub pre: Option<PreCheck>,
}

impl CheckProgress {
    pub fn router_stats(&self) -> Option<TargetStats> {
        self.router.as_ref().map(|_| stats(&self.router_samples))
    }

    pub fn public_stats(&self) -> TargetStats {
        stats(&self.public_samples)
    }

    /// None until the ISP's first router is found.
    pub fn isp_stats(&self) -> Option<TargetStats> {
        self.isp_hop.as_ref().map(|_| stats(&self.isp_samples))
    }

    /// What to call the router in `isp_hop`.
    pub fn outside_router(&self) -> &'static str {
        outside_router(self.home_router == Some(true))
    }

    /// "hop 2, 100.64.0.1": hop number and address only. This reaches the
    /// verdict, the shareable report and saved history, so it never carries
    /// the router's reverse-DNS name (it can name the ISP, the town or the
    /// line); see [`Self::isp_label_on_screen`].
    pub fn isp_label(&self) -> Option<String> {
        let (ttl, addr) = self.isp_hop.as_ref()?;
        Some(format!("hop {ttl}, {addr}"))
    }

    /// [`Self::isp_label`] plus the reverse-DNS name when the traceroute found
    /// one. For the screen only: never put it in a report or history.
    pub fn isp_label_on_screen(&self) -> Option<String> {
        let label = self.isp_label()?;
        let ttl = self.isp_hop.as_ref()?.0;
        Some(match self.route.iter().find(|h| h.ttl == ttl).and_then(|h| h.hostname.as_deref()) {
            Some(n) => format!("{label}, {n}"),
            None => label,
        })
    }

    pub fn traffic_summary(&self) -> Option<TrafficSummary> {
        summarize(&self.traffic)
    }

    pub fn reading(&self) -> Reading {
        let router = self.router_stats();
        let isp = self.isp_stats();
        let label = self.isp_label();
        let traffic = self.traffic_summary();
        judge(&Evidence {
            router: router.as_ref(),
            isp: isp.as_ref(),
            isp_label: label.as_deref(),
            public: &self.public_stats(),
            wifi: self.wifi,
            home: self.home_router == Some(true),
            traffic: traffic.as_ref(),
        })
    }

    /// The IPv6 line, compared with IPv4 only when the IPv4 endpoint is Cloudflare's too.
    pub fn ipv6_line(&self) -> Option<String> {
        let v4 = (self.public_ip.as_deref() == Some(DEFAULT_PUBLIC)).then(|| self.public_stats().median_ms).flatten();
        ipv6_line(&self.ipv6, v4)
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
    let virt = crate::net_adapters::is_virtual(name, description);
    // net_adapters reports "Ethernet" and "Wi-Fi"; raw media types are accepted too.
    let wifi = media == "wi-fi" || media.contains("802.11") || media.contains("wireless");
    let wired = media == "ethernet" || media.contains("802.3");
    (wifi, (wifi || wired) && !virt)
}

/// Start a check on background threads. Progress goes to `slot`. `pre`: the
/// busy pre-check just run, kept with the result for the report.
pub fn start(
    secs: u32,
    public: &str,
    pre: Option<PreCheck>,
    slot: Arc<Mutex<CheckProgress>>,
    repaint: impl Fn() + Send + Sync + 'static,
) -> CheckHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let planned = (secs as u64 * 1000 / INTERVAL_MS) as usize;
    *lock(&slot) = CheckProgress { running: true, secs, public: public.trim().to_string(), pre, ..Default::default() };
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

pub const INTERRUPTED: &str = "The check was interrupted: the PC slept or stopped responding for several seconds. \
                           Run it again.";

/// Pure: how many places on the schedule echo `k` takes. `waited`: since it
/// was due, or since the echo before it ended if that was later (replies
/// slower than the schedule, as on satellite lines, put every echo behind it).
/// An answered echo takes one. A lost one also takes those that passed while
/// waiting for it: they aren't sent late in a burst once the connection is
/// back, which would make an outage look shorter than it was. None: far longer
/// than an echo can take (the PC slept), so the rest can't be measured.
fn slots_taken(k: usize, planned: usize, answered: bool, waited: Duration) -> Option<usize> {
    if waited > Duration::from_secs(5) {
        return None;
    }
    if answered {
        return Some(1);
    }
    let passed = (waited.as_millis() as u64 / INTERVAL_MS).max(1) as usize;
    Some(passed.min(planned - k))
}

/// Pure: how many lost echoes to record for one that took `slots` places on
/// the schedule. The places that passed while waiting count as lost only when
/// the next echo is lost too (an outage). After a single lost echo nothing was
/// sent in them, so they aren't counted at all. `held` carries them over.
fn lost_echoes(held: &mut usize, slots: usize) -> usize {
    1 + std::mem::replace(held, slots - 1)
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
    let end = t0 + Duration::from_millis(planned as u64 * INTERVAL_MS);
    let mut workers = Vec::new();
    let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| std::thread::Builder::new().name(name.into()).spawn(f).ok();
    // This PC's traffic, once a second.
    {
        let (s, c, rp) = (Arc::clone(slot), Arc::clone(cancel), Arc::clone(repaint));
        workers.extend(spawn(
            "warden-conncheck-traffic",
            Box::new(move || {
                let mut sampler = Sampler::default();
                sampler.tick();
                let mut k = 1u64;
                while t0 + Duration::from_secs(k) <= end && sleep_until(t0 + Duration::from_secs(k), &c) {
                    if let Some(r) = sampler.tick() {
                        lock(&s).traffic.push(r);
                    }
                    rp();
                    k += 1;
                }
            }),
        ));
    }
    // IPv6 reachability (information only).
    {
        let (s, c, rp) = (Arc::clone(slot), Arc::clone(cancel), Arc::clone(repaint));
        workers.extend(spawn("warden-conncheck-ipv6", Box::new(move || run_ipv6(&s, &c, &rp))));
    }
    // Short traceroute, then the ISP's first router once a second.
    {
        let (s, c, rp) = (Arc::clone(slot), Arc::clone(cancel), Arc::clone(repaint));
        let router_text = router.map(|r| r.to_string());
        workers
            .extend(spawn("warden-conncheck-route", Box::new(move || run_route(dest, router_text, end, &s, &c, &rp))));
    }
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
            let push = |rtt: Option<f64>| {
                let mut p = lock(&s);
                if is_router {
                    p.router_samples.push(rtt);
                } else {
                    p.public_samples.push(rtt);
                }
            };
            let mut k = 0;
            let mut held = 0;
            let mut ended = t0;
            while k < planned {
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
                let now = Instant::now();
                let Some(slots) = slots_taken(k, planned, rtt.is_some(), now - due.max(ended)) else {
                    lock(&s).error = Some(INTERRUPTED.into());
                    // The other target and the traffic reading stop too.
                    c.store(true, Ordering::SeqCst);
                    return;
                };
                if rtt.is_some() {
                    held = 0;
                    push(rtt);
                } else {
                    for _ in 0..lost_echoes(&mut held, slots) {
                        push(None);
                    }
                }
                k += slots;
                ended = now;
                rp();
            }
        }));
    }
    for w in workers {
        let _ = w.join();
    }
}

/// The short traceroute (the shared traceroute code, SHORT_TRACE_HOPS hops)
/// copied into `slot.route` as it goes; once the ISP's first router appears,
/// it is pinged once a second until `end`. Stops on cancel.
fn run_route(
    dest: Ipv4Addr,
    router: Option<String>,
    end: Instant,
    slot: &Arc<Mutex<CheckProgress>>,
    cancel: &AtomicBool,
    repaint: &Arc<dyn Fn() + Send + Sync>,
) {
    let trace = Arc::new(Mutex::new(TraceProgress::default()));
    let rp = Arc::clone(repaint);
    let handle = crate::net_trace::start_trace(&dest.to_string(), SHORT_TRACE_HOPS, Arc::clone(&trace), move || rp());
    let copy = |slot: &Arc<Mutex<CheckProgress>>| -> (bool, Option<(u8, Ipv4Addr)>) {
        let t = trace.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let hop = isp_hop(&t.hops, router.as_deref());
        let mut p = lock(slot);
        p.route = t.hops;
        p.route_done = t.finished;
        p.route_error = t.error;
        if p.isp_hop.is_none() {
            p.isp_hop = hop.map(|(ttl, ip)| (ttl, ip.to_string()));
        }
        (t.finished, hop)
    };
    // Wait for the ISP's first router (or the end of the traceroute).
    let mut isp = None;
    while Instant::now() < end && !cancel.load(Ordering::SeqCst) {
        let (done, hop) = copy(slot);
        if hop.is_some() || done {
            isp = hop;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    repaint();
    if let Some((_, ip)) = isp {
        if let Ok(icmp) = IcmpHandle::open() {
            let mut reply = IcmpHandle::reply_buffer();
            let t0 = Instant::now();
            let mut k = 0u64;
            loop {
                let due = t0 + Duration::from_millis(k * ISP_INTERVAL_MS);
                if due >= end || !sleep_until(due, cancel) {
                    break;
                }
                let rtt = send_echo(&icmp, ip, &mut reply);
                lock(slot).isp_samples.push(rtt);
                // Keep the route (reverse-DNS names arrive late) up to date too.
                copy(slot);
                repaint();
                k += 1;
            }
        }
    }
    // Let the traceroute finish its last hop, then stop it.
    while !trace.lock().unwrap_or_else(|p| p.into_inner()).finished && Instant::now() < end {
        if !sleep_until(Instant::now() + Duration::from_millis(100), cancel) {
            break;
        }
    }
    handle.cancel();
    copy(slot);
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

    /// A lost echo waits 1 s, two places on the schedule: a 10 s outage counts
    /// as 10 s of loss, and a check the PC slept through ends.
    #[test]
    fn a_lost_echo_takes_the_time_it_waited() {
        let ms = Duration::from_millis;
        assert_eq!(slots_taken(4, 120, true, ms(20)), Some(1));
        assert_eq!(slots_taken(4, 120, true, ms(950)), Some(1), "a slow reply isn't sleep");
        assert_eq!(slots_taken(4, 120, false, ms(3)), Some(1), "failed at once");
        assert_eq!(slots_taken(4, 120, false, ms(1010)), Some(2));
        assert_eq!(slots_taken(119, 120, false, ms(1010)), Some(1), "never past the end");
        assert_eq!(slots_taken(4, 120, false, ms(600_000)), None);
        assert_eq!(slots_taken(4, 120, true, ms(600_000)), None);
    }

    /// Replies slower than the schedule put every echo further behind it: a
    /// satellite line isn't a PC that slept.
    #[test]
    fn a_line_slower_than_the_schedule_is_measured_to_the_end() {
        let (mut now, mut ended) = (0u64, 0u64);
        for k in 0..120 {
            let due = k as u64 * INTERVAL_MS;
            now = now.max(due) + 700;
            let waited = Duration::from_millis(now - due.max(ended));
            assert_eq!(slots_taken(k, 120, true, waited), Some(1), "echo {k}");
            ended = now;
        }
        assert!(now > 120 * INTERVAL_MS + 5000, "far behind the schedule by then");
    }

    #[test]
    fn one_lost_echo_counts_once_and_an_outage_in_full() {
        let count = |answers: &[bool]| {
            let (mut held, mut lost) = (0, 0);
            for ok in answers {
                if *ok {
                    held = 0;
                } else {
                    lost += lost_echoes(&mut held, 2);
                }
            }
            lost
        };
        assert_eq!(count(&[true, false, true, true, false, true]), 2, "two single losses");
        assert_eq!(count(&[true, false, false, false, false, false, true]), 9, "5 s of outage, a place each 0.5 s");
    }

    #[test]
    fn a_router_that_only_answers_ping_poorly_isnt_blamed() {
        let g = stats(&series(120, 2.0, 0, 4, 80.0));
        let p = stats(&series(120, 14.0, 0, 0, 0.0));
        for home in [true, false] {
            let r = interpret(Some(&g), &p, Some(true), home);
            assert_eq!(r.pointer, Pointer::Steady, "{r:?}");
            assert!(r.points.iter().any(|x| x.contains("didn't carry through")), "{r:?}");
        }
        // Jitter that the public endpoint shows too, though under its own limit.
        let shaky =
            |base: f64| stats(&(0..120).map(|i| Some(base + if i % 2 == 0 { 0.0 } else { 4.0 })).collect::<Vec<_>>());
        assert_eq!(interpret(Some(&shaky(2.0)), &shaky(14.0), Some(true), true).pointer, Pointer::HomeNetwork);
    }

    #[test]
    fn an_endpoint_that_never_answers_isnt_the_isps_fault() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let r = interpret(Some(&g), &stats(&vec![None; 120]), Some(false), true);
        assert_eq!(r.pointer, Pointer::NoReplies);
        assert!(r.headline.contains("never answered") && r.next[0].contains("may block ping"), "{r:?}");
        assert!(!format!("{r:?}").contains("ISP"), "{r:?}");
    }

    /// A router that answers ping late but loses nothing isn't why echoes are
    /// lost further on, and the same goes for the ISP's first router.
    #[test]
    fn a_different_kind_of_trouble_didnt_come_from_the_hop_before() {
        let slow_router = stats(&series(120, 2.0, 0, 4, 80.0));
        let lossy = stats(&series(120, 14.0, 12, 0, 0.0));
        let r = interpret(Some(&slow_router), &lossy, Some(true), true);
        assert_eq!(r.pointer, Pointer::BeyondRouter, "{r:?}");
        assert_eq!(r.headline, "Unsteady beyond your router: most likely your ISP or the route.");
        assert!(r.points.iter().any(|x| x.starts_with("Your router answered unsteadily")), "{r:?}");
        // Heavy loss in the router's own replies, a little at the endpoint.
        let limited = stats(&series(120, 2.0, 60, 0, 0.0));
        assert_eq!(interpret(Some(&limited), &lossy, None, true).pointer, Pointer::BeyondRouter);
        // Router jitter that reaches the endpoint (4 ms there: under its own
        // limit) stays the home network's when the endpoint also loses pings.
        let wavy = |ms: f64, lost: usize| -> Vec<Option<f64>> {
            (0..240).map(|i| (lost == 0 || i % (240 / lost) != 0).then_some(ms + (i % 2) as f64 * 4.0)).collect()
        };
        let r = interpret(Some(&stats(&wavy(2.0, 0))), &stats(&wavy(14.0, 24)), Some(true), true);
        assert_eq!(r.pointer, Pointer::HomeNetwork, "{r:?}");
        // The same loss at both is the home network's.
        let same = stats(&series(120, 2.0, 12, 0, 0.0));
        assert_eq!(interpret(Some(&same), &lossy, None, true).pointer, Pointer::HomeNetwork);
        // An ISP router that skips pings, and spikes further on.
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let skips = stats(&series(60, 9.0, 24, 0, 0.0));
        let spiky = stats(&series(120, 14.0, 0, 4, 120.0));
        let r = judge(&ev(&g, Some(&skips), &spiky, None));
        assert_eq!(r.pointer, Pointer::Route, "{r:?}");
        assert!(r.points.iter().any(|x| x.contains("didn't carry through")), "{r:?}");
        assert_calm(&r);
    }

    /// What a run of `planned` echoes records when those in `lost` time out.
    fn recorded(planned: usize, lost: impl Fn(usize) -> bool, ms: f64) -> Vec<Option<f64>> {
        let (mut k, mut held, mut out) = (0, 0, Vec::new());
        while k < planned {
            if lost(k) {
                let slots = slots_taken(k, planned, false, Duration::from_millis(1005)).unwrap();
                out.extend(vec![None; lost_echoes(&mut held, slots)]);
                k += slots;
            } else {
                held = 0;
                out.push(Some(ms + (k % 3) as f64 * 0.1));
                k += 1;
            }
        }
        out
    }

    #[test]
    fn a_full_30_s_check_is_judged_even_with_lost_echoes() {
        let planned = (DURATIONS[0] as u64 * 1000 / INTERVAL_MS) as usize;
        let g = stats(&recorded(planned, |_| false, 1.0));
        let one = stats(&recorded(planned, |k| k == 20, 14.0));
        assert_eq!(one.sent, planned - 1);
        assert_eq!(interpret(Some(&g), &one, None, true).pointer, Pointer::Steady);
        let silent = stats(&recorded(planned, |_| true, 1.0));
        assert_eq!(interpret(Some(&silent), &one, None, true).pointer, Pointer::RouterSilent);
        // Stopped halfway is still too short.
        let half = stats(&recorded(planned / 2, |k| k == 20, 14.0));
        assert_eq!(interpret(Some(&g), &half, None, true).pointer, Pointer::TooShort);
    }

    #[test]
    fn one_slow_reply_alone_isnt_unsteady() {
        let blip = |base: f64| stats(&series(60, base, 0, 1, base + 95.0));
        let (g, p) = (blip(2.0), blip(14.0));
        assert!(g.jitter_ms.unwrap() > ROUTER_JITTER_MS && g.spikes == 1, "the shown jitter keeps it: {g:?}");
        let r = interpret(Some(&g), &p, Some(true), true);
        assert_eq!(r.pointer, Pointer::Steady, "{r:?}");
    }

    #[test]
    fn a_few_lost_echoes_are_named_next_to_healthy() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let r = interpret(Some(&g), &stats(&series(120, 14.0, 3, 0, 0.0)), None, true);
        assert_eq!(r.pointer, Pointer::Steady);
        let want = "3 of 120 echoes to the public endpoint got no reply: too few to tell whether that is a fault. \
                    Run the 5-minute check to find out.";
        assert!(r.points.iter().any(|x| x == want), "{r:?}");
        let r = interpret(Some(&g), &stats(&series(590, 14.0, 5, 0, 0.0)), None, true);
        assert!(r.points.iter().any(|x| x.contains("5 of 590") && x.contains("another time of day")), "{r:?}");
        let none = interpret(Some(&g), &stats(&series(120, 14.0, 0, 0, 0.0)), None, true);
        assert!(!none.points.iter().any(|x| x.contains("got no reply")));
    }

    /// A short download during a long check: the spikes that fit in it aren't
    /// put down to the router or the ISP alone.
    #[test]
    fn a_short_burst_of_own_traffic_softens_the_verdict() {
        let g = stats(&series(600, 1.0, 0, 0, 0.0));
        let i = stats(&series(300, 9.0, 0, 16, 90.0));
        let p = stats(&series(600, 14.0, 0, 30, 120.0));
        let burst = traffic(16, 300);
        assert!(!burst.busy());
        let r = judge(&ev(&g, Some(&i), &p, Some(&burst)));
        assert_eq!((r.pointer, r.maybe_traffic), (Pointer::Isp, true), "{r:?}");
        assert_eq!(
            r.headline,
            "Steady to your router, unsteady from your ISP's first router on: possibly your ISP, or this PC's own \
             traffic at the time."
        );
        assert!(r.points.iter().any(|x| x.starts_with("This PC was downloading or uploading for 16 of the 300 s.")));
        assert_calm(&r);
        // Far more trouble than fits in the busy seconds: named, not blamed.
        let r = judge(&ev(&g, Some(&i), &p, Some(&traffic(2, 300))));
        assert!(!r.maybe_traffic && r.headline.contains("most likely your ISP"), "{r:?}");
        assert!(r.points.iter().any(|x| x.contains("for 2 of the 300 s.")), "{r:?}");
        // Jitter through the whole check, one stray spike and one busy second.
        let wavy =
            |ms: f64, by: f64| -> Vec<Option<f64>> { (0..600).map(|i| Some(ms + (i % 2) as f64 * by)).collect() };
        let (g2, mut far) = (stats(&wavy(2.0, 8.0)), wavy(14.0, 8.0));
        far[100] = Some(300.0);
        let r = judge(&ev(&g2, None, &stats(&far), Some(&traffic(1, 300))));
        assert_eq!((r.pointer, r.maybe_traffic), (Pointer::HomeNetwork, false), "{r:?}");
        assert!(r.headline.contains("most likely your home network"), "{r:?}");
        // A quiet PC adds nothing.
        let r = judge(&ev(&g, Some(&i), &p, Some(&traffic(0, 300))));
        assert!(!r.points.iter().any(|x| x.contains("downloading or uploading for")), "{r:?}");
    }

    #[test]
    fn no_router_on_the_route_isnt_a_silent_router() {
        let steady = stats(&series(120, 14.0, 0, 0, 0.0));
        let r = interpret(None, &steady, None, false);
        assert_eq!(r.pointer, Pointer::NoRouter);
        assert!(r.headline.contains("No router was found on the route"), "{r:?}");
        let lossy = stats(&series(120, 14.0, 12, 0, 0.0));
        let r = interpret(None, &lossy, None, false);
        assert!(r.headline.starts_with("Unsteady, but no router was found") && r.next[0].contains("VPN"), "{r:?}");
        assert!(!format!("{r:?}").contains("didn't answer"), "{r:?}");
        // A silent router with trouble further on says so first.
        let silent = stats(&vec![None; 120]);
        let r = interpret(Some(&silent), &lossy, Some(true), true);
        assert_eq!(r.pointer, Pointer::Unclassified);
        assert_eq!(r.headline, "Unsteady, but your router didn't answer ping, so Warden can't tell where.");
        assert!(r.next[0].contains("Ethernet cable"), "{r:?}");
        // Neither answered, and none was pinged.
        assert!(interpret(None, &silent, None, false).headline.contains("no router was found"));
    }

    /// Behind a VPN the first public hop is the VPN provider's router.
    #[test]
    fn the_outside_router_is_the_isps_only_after_the_home_router() {
        let mut p = fixture(120, Some(20.0), 40.0, 0);
        p.isp_hop = Some((2, "185.0.0.1".into()));
        p.isp_samples = series(60, 30.0, 0, 6, 300.0);
        assert_eq!(p.outside_router(), "your ISP's first router");
        p.home_router = Some(false);
        assert_eq!(p.outside_router(), "the first router outside the local network");
        assert!(!format!("{:?}", p.reading()).contains("ISP"), "{:?}", p.reading());
    }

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
        assert_eq!(interpret(None, &p, None, true).pointer, Pointer::NoRouter);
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
        prog.public_samples = series(120, 40.0, 0, 4, 200.0);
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
    // -- 0.9 verdict: router, ISP's first router, public endpoint, traffic --

    fn traffic(busy_secs: usize, secs: usize) -> TrafficSummary {
        let mut v = vec![Rate { down_mbps: 0.1, up_mbps: 0.05 }; secs - busy_secs];
        v.extend(vec![Rate { down_mbps: 60.0, up_mbps: 2.0 }; busy_secs]);
        summarize(&v).unwrap()
    }

    fn ev<'a>(
        router: &'a TargetStats,
        isp: Option<&'a TargetStats>,
        public: &'a TargetStats,
        traffic: Option<&'a TrafficSummary>,
    ) -> Evidence<'a> {
        Evidence {
            router: Some(router),
            isp,
            isp_label: Some("hop 2, 100.64.0.1"),
            public,
            wifi: Some(false),
            home: true,
            traffic,
        }
    }

    /// Wording rules for every verdict: calm, no ping-gain promises, no
    /// network myths (DNS, MTU, IPv6 off, TCP tweaks).
    fn assert_calm(r: &Reading) {
        let all = std::iter::once(&r.headline).chain(&r.points).chain(&r.next).cloned().collect::<Vec<_>>().join(" ");
        let lower = all.to_ascii_lowercase();
        for banned in [
            "dns",
            "mtu",
            "disable ipv6",
            "turn off ipv6",
            "ipv6 off",
            "lower your ping",
            "reduce ping",
            "guarantee",
            "nagle",
            "tcp",
            "registry",
        ] {
            assert!(!lower.contains(banned), "{banned:?} in {all}");
        }
    }

    #[test]
    fn verdict_home_network() {
        let g = stats(&series(120, 2.0, 0, 4, 80.0));
        let i = stats(&series(60, 9.0, 0, 4, 90.0));
        let p = stats(&series(120, 14.0, 0, 4, 120.0));
        let r = judge(&ev(&g, Some(&i), &p, None));
        assert_eq!(r.pointer, Pointer::HomeNetwork);
        assert!(r.headline.contains("most likely your home network"));
        assert_calm(&r);
    }

    #[test]
    fn verdict_busy_connection() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let p = stats(&series(120, 14.0, 0, 6, 150.0));
        let busy = traffic(40, 60);
        let r = judge(&ev(&g, None, &p, Some(&busy)));
        assert_eq!(r.pointer, Pointer::Busy);
        assert!(r.headline.contains("most likely that traffic"));
        assert!(r.points[1].contains("40 of 60 s"), "{:?}", r.points);
        assert!(r.next.iter().any(|x| x.contains("bufferbloat test")));
        assert_calm(&r);
        // Busy beats home network: a saturated Wi-Fi also makes the router unsteady.
        let g2 = stats(&series(120, 2.0, 0, 4, 80.0));
        assert_eq!(judge(&ev(&g2, None, &p, Some(&busy))).pointer, Pointer::Busy);
        // Busy but steady: healthy, with a note.
        let steady = stats(&series(120, 14.0, 0, 0, 0.0));
        let r2 = judge(&ev(&g, None, &steady, Some(&busy)));
        assert_eq!(r2.pointer, Pointer::Steady);
        assert!(r2.points.iter().any(|x| x.contains("stayed steady")));
        // A short burst isn't a busy check: falls through to the other verdicts.
        assert_eq!(judge(&ev(&g, None, &p, Some(&traffic(5, 60)))).pointer, Pointer::BeyondRouter);
    }

    #[test]
    fn verdict_isp() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let i = stats(&series(60, 9.0, 0, 4, 90.0));
        let p = stats(&series(120, 14.0, 0, 4, 120.0));
        let r = judge(&ev(&g, Some(&i), &p, None));
        assert_eq!(r.pointer, Pointer::Isp, "{r:?}");
        assert!(r.headline.contains("most likely your ISP"));
        assert!(r.points.iter().any(|x| x.contains("hop 2, 100.64.0.1")));
        assert_calm(&r);
        // Loss at the ISP's router that carries through counts too.
        let il = stats(&series(60, 9.0, 8, 0, 0.0));
        let pl = stats(&series(120, 14.0, 12, 0, 0.0));
        assert_eq!(judge(&ev(&g, Some(&il), &pl, None)).pointer, Pointer::Isp);
    }

    #[test]
    fn verdict_route() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let i = stats(&series(60, 9.0, 0, 0, 0.0));
        let p = stats(&series(120, 30.0, 0, 5, 160.0));
        let r = judge(&ev(&g, Some(&i), &p, None));
        assert_eq!(r.pointer, Pointer::Route, "{r:?}");
        assert!(r.headline.contains("most likely the route"));
        assert!(r.next[0].contains("another public endpoint"));
        assert_calm(&r);
    }

    #[test]
    fn verdict_healthy() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let i = stats(&series(60, 9.0, 0, 0, 0.0));
        let p = stats(&series(120, 14.0, 0, 0, 0.0));
        let r = judge(&ev(&g, Some(&i), &p, Some(&traffic(0, 60))));
        assert_eq!(r.pointer, Pointer::Steady);
        assert!(r.headline.starts_with("Looks healthy"));
        assert_calm(&r);
        // An unsteady ISP router that doesn't carry through is not a fault.
        let ji = stats(&series(60, 9.0, 0, 6, 200.0));
        let r2 = judge(&ev(&g, Some(&ji), &p, None));
        assert_eq!(r2.pointer, Pointer::Steady);
        assert!(r2.points.iter().any(|x| x.contains("didn't carry through")));
    }

    #[test]
    fn isp_router_too_quiet_or_too_short_is_not_judged() {
        let g = stats(&series(120, 1.0, 0, 0, 0.0));
        let p = stats(&series(120, 14.0, 0, 4, 120.0));
        // Mostly ignoring ping: can't separate ISP from route.
        let quiet = stats(&series(60, 9.0, 40, 0, 0.0));
        let r = judge(&ev(&g, Some(&quiet), &p, None));
        assert_eq!(r.pointer, Pointer::BeyondRouter);
        assert!(r.points.iter().any(|x| x.contains("didn't answer often enough")));
        // Too few echoes (found late).
        let short = stats(&series(10, 9.0, 0, 3, 90.0));
        assert_eq!(judge(&ev(&g, Some(&short), &p, None)).pointer, Pointer::BeyondRouter);
        // Not found at all.
        assert_eq!(judge(&ev(&g, None, &p, None)).pointer, Pointer::BeyondRouter);
    }

    #[test]
    fn vpn_first_hop_still_not_home_network_with_new_evidence() {
        let g = stats(&series(120, 20.0, 0, 4, 120.0));
        let p = stats(&series(120, 40.0, 0, 4, 200.0));
        let mut e = ev(&g, None, &p, None);
        e.home = false;
        assert_eq!(judge(&e).pointer, Pointer::Unclassified);
    }

    fn hop(ttl: u8, addr: Option<&str>, reached: bool) -> Hop {
        Hop { ttl, addr: addr.map(str::to_string), hostname: None, rtts: vec![Some(5.0)], reached }
    }

    #[test]
    fn isp_hop_is_first_public_hop() {
        let r = Some("192.168.1.1");
        let hops = [
            hop(1, Some("192.168.1.1"), false),
            hop(2, Some("100.64.0.1"), false),
            hop(3, Some("62.1.2.3"), false),
            hop(4, Some("1.1.1.1"), true),
        ];
        assert_eq!(isp_hop(&hops, r), Some((2, Ipv4Addr::new(100, 64, 0, 1))), "carrier NAT is the ISP");
        // Double NAT: a second private router is still home.
        let dbl =
            [hop(1, Some("192.168.1.1"), false), hop(2, Some("192.168.0.1"), false), hop(3, Some("81.2.3.4"), false)];
        assert_eq!(isp_hop(&dbl, r), Some((3, Ipv4Addr::new(81, 2, 3, 4))));
        // Silent hop 2: the next answering one.
        let silent = [hop(1, Some("192.168.1.1"), false), hop(2, None, false), hop(3, Some("81.2.3.4"), false)];
        assert_eq!(isp_hop(&silent, r).map(|x| x.0), Some(3));
        // The endpoint right after the router: nothing in between.
        let direct = [hop(1, Some("192.168.1.1"), false), hop(2, Some("1.1.1.1"), true)];
        assert_eq!(isp_hop(&direct, r), None);
        assert_eq!(isp_hop(&[], r), None);
        // Hop 1 is never the ISP's router, even when public.
        assert_eq!(isp_hop(&[hop(1, Some("81.2.3.4"), false)], None), None);
    }

    #[test]
    fn ipv6_outcomes_and_line() {
        assert_eq!(v6_outcome(1, 0, 0, 12.0), V6Echo::Reply(12.0));
        assert_eq!(v6_outcome(0, IP_REQ_TIMED_OUT, 0, 1000.0), V6Echo::Timeout);
        assert_eq!(v6_outcome(0, 1231, 0, 0.1), V6Echo::NoRoute);
        assert_eq!(v6_outcome(0, 11023, 0, 0.1), V6Echo::NoRoute);
        assert_eq!(v6_state(&[V6Echo::NoRoute; 3]), Ipv6State::NoRoute);
        assert_eq!(v6_state(&[V6Echo::Timeout, V6Echo::NoRoute]), Ipv6State::NoReply { sent: 2 });
        assert_eq!(
            v6_state(&[V6Echo::Reply(10.0), V6Echo::Timeout, V6Echo::Reply(12.0)]),
            Ipv6State::Works { sent: 3, replies: 2, median_ms: 10.0 }
        );
        assert_eq!(ipv6_line(&Ipv6State::NotChecked, None), None);
        let none = ipv6_line(&Ipv6State::NoRoute, None).unwrap();
        assert!(none.contains("not a fault"));
        let works = ipv6_line(&Ipv6State::Works { sent: 10, replies: 10, median_ms: 11.0 }, Some(10.2)).unwrap();
        assert!(works.contains("typical 11 ms") && works.contains("IPv4 to the same provider: 10 ms"), "{works}");
        // Information only: never advice to switch IPv6 off.
        for s in [
            Ipv6State::NoRoute,
            Ipv6State::NoReply { sent: 10 },
            Ipv6State::Works { sent: 1, replies: 1, median_ms: 1.0 },
        ] {
            let l = ipv6_line(&s, None).unwrap().to_ascii_lowercase();
            assert!(!l.contains("disable") && !l.contains("turn off") && !l.contains("switch off"), "{l}");
        }
    }

    #[test]
    fn progress_reading_uses_isp_and_traffic() {
        let mut p = fixture(120, Some(1.0), 14.0, 0);
        p.public_samples = series(120, 14.0, 0, 4, 120.0);
        p.isp_hop = Some((2, "100.64.0.1".into()));
        p.isp_samples = series(60, 9.0, 0, 4, 90.0);
        assert_eq!(p.reading().pointer, Pointer::Isp);
        assert_eq!(p.isp_label().as_deref(), Some("hop 2, 100.64.0.1"));
        p.route = vec![Hop { hostname: Some("cpe-1.town.isp.example".into()), ..hop(2, Some("100.64.0.1"), false) }];
        assert_eq!(p.isp_label().as_deref(), Some("hop 2, 100.64.0.1"), "no name outside the screen");
        assert_eq!(p.isp_label_on_screen().as_deref(), Some("hop 2, 100.64.0.1, cpe-1.town.isp.example"));
        assert!(p.reading().points.iter().all(|x| !x.contains("isp.example")));
        p.traffic = vec![Rate { down_mbps: 50.0, up_mbps: 0.5 }; 60];
        assert_eq!(p.reading().pointer, Pointer::Busy);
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
        let _h = start(30, DEFAULT_PUBLIC, None, Arc::clone(&slot), || {});
        while !lock(&slot).finished {
            std::thread::sleep(Duration::from_millis(200));
        }
        let p = lock(&slot).clone();
        println!("router {:?} wifi {:?} adapter {:?}", p.router, p.wifi, p.adapter);
        println!("router {:?}", p.router_stats());
        println!("public {:?}", p.public_stats());
        println!("isp {:?} {:?}", p.isp_label(), p.isp_stats());
        println!("traffic {:?}", p.traffic_summary());
        println!("{:?}", p.ipv6_line());
        for h in &p.route {
            println!("  {} {:?} {:?} {:?}", h.ttl, h.addr, h.hostname, h.rtts);
        }
        println!("{:#?}", p.reading());
        assert!(p.error.is_none(), "{:?}", p.error);
    }
}
