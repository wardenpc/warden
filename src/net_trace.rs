//! ICMP traceroute (IcmpSendEcho with increasing TTL). User-mode only.
//!
//! Uses the documented IP Helper ICMP API (no raw sockets, no drivers). The small
//! [`Icmp`] wrapper and [`resolve_v4`] are shared with `net_bloat`.

use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use windows_sys::Win32::Foundation::{GetLastError, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    IcmpCloseHandle, IcmpCreateFile, IcmpSendEcho, ICMP_ECHO_REPLY, IP_OPTION_INFORMATION, IP_TTL_EXPIRED_TRANSIT,
};

#[derive(Clone, Debug, Default)]
pub struct Hop {
    pub ttl: u8,
    /// Responding router address; None = every probe timed out.
    pub addr: Option<String>,
    /// Reverse-DNS name when available.
    pub hostname: Option<String>,
    /// One entry per probe (3); None = timeout.
    pub rtts: Vec<Option<f64>>,
    /// True if this hop is the destination.
    pub reached: bool,
}

#[derive(Clone, Debug, Default)]
pub struct TraceProgress {
    pub target: String,
    pub resolved: Option<String>,
    pub hops: Vec<Hop>,
    pub running: bool,
    pub finished: bool,
    pub cancelled: bool,
    pub error: Option<String>,
}

pub struct TraceHandle {
    cancel: Arc<AtomicBool>,
}

impl TraceHandle {
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }
}

const PROBES_PER_HOP: usize = 3;
const PROBE_TIMEOUT_MS: u32 = 1000;
pub(crate) const PAYLOAD_LEN: usize = 32;
const IP_SUCCESS: u32 = 0;

/// Spawn a traceroute (max_hops clamped to 1..=30, 3 probes per hop, 1 s timeout).
pub fn start_trace(
    target: &str,
    max_hops: u8,
    progress: Arc<Mutex<TraceProgress>>,
    on_update: impl Fn() + Send + Sync + 'static,
) -> TraceHandle {
    let cancel = Arc::new(AtomicBool::new(false));
    let target = target.trim().to_string();
    let max_hops = max_hops.clamp(1, 30);
    let on_update: Arc<dyn Fn() + Send + Sync> = Arc::new(on_update);
    {
        let mut p = lock(&progress);
        *p = TraceProgress { target: target.clone(), running: true, ..Default::default() };
    }
    on_update();

    let c = Arc::clone(&cancel);
    let prog = Arc::clone(&progress);
    let upd = Arc::clone(&on_update);
    let spawned = std::thread::Builder::new().name("warden-trace".into()).spawn(move || {
        let res = crate::crash::guarded(|| trace_worker(&target, max_hops, &prog, &c, &upd));
        let mut p = lock(&prog);
        if let Err(e) = res {
            p.error = Some(e);
        }
        p.cancelled = c.load(Ordering::SeqCst);
        p.running = false;
        p.finished = true;
        drop(p);
        upd();
    });
    if let Err(e) = spawned {
        let mut p = lock(&progress);
        p.error = Some(format!("Could not start traceroute thread: {e}"));
        p.running = false;
        p.finished = true;
        drop(p);
        on_update();
    }
    TraceHandle { cancel }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn trace_worker(
    target: &str,
    max_hops: u8,
    progress: &Arc<Mutex<TraceProgress>>,
    cancel: &AtomicBool,
    on_update: &Arc<dyn Fn() + Send + Sync>,
) -> Result<(), String> {
    let dest = resolve_v4(target).map_err(|e| {
        if e.starts_with("IPv6") {
            "IPv6 traceroute not supported".to_string()
        } else {
            e
        }
    })?;
    lock(progress).resolved = Some(dest.to_string());
    on_update();

    let mut icmp = Icmp::open()?;
    for ttl in 1..=max_hops {
        if cancel.load(Ordering::SeqCst) {
            return Ok(());
        }
        let idx = {
            let mut p = lock(progress);
            p.hops.push(Hop { ttl, ..Default::default() });
            p.hops.len() - 1
        };
        on_update();
        let mut reached = false;
        for _ in 0..PROBES_PER_HOP {
            if cancel.load(Ordering::SeqCst) {
                return Ok(());
            }
            let outcome = icmp.echo(dest, Some(ttl), PROBE_TIMEOUT_MS);
            {
                let mut p = lock(progress);
                let hop = &mut p.hops[idx];
                match outcome {
                    EchoOutcome::Reached { from, rtt_ms } => {
                        hop.rtts.push(Some(rtt_ms));
                        if hop.addr.is_none() {
                            hop.addr = Some(from.to_string());
                        }
                        hop.reached = true;
                        reached = true;
                    }
                    EchoOutcome::TtlExpired { from, rtt_ms } => {
                        hop.rtts.push(Some(rtt_ms));
                        if hop.addr.is_none() {
                            hop.addr = Some(from.to_string());
                        }
                    }
                    EchoOutcome::Timeout => hop.rtts.push(None),
                }
            }
            on_update();
        }
        // Best-effort reverse DNS on its own thread; never blocks the probe loop.
        let addr = lock(progress).hops[idx].addr.clone();
        if let Some(addr) = addr {
            if let Ok(ip) = addr.parse::<Ipv4Addr>() {
                spawn_rdns(ip, idx, Arc::clone(progress), Arc::clone(on_update));
            }
        }
        if reached {
            break;
        }
    }
    Ok(())
}

fn spawn_rdns(ip: Ipv4Addr, idx: usize, progress: Arc<Mutex<TraceProgress>>, on_update: Arc<dyn Fn() + Send + Sync>) {
    let _ = std::thread::Builder::new().name("warden-rdns".into()).spawn(move || {
        if let Some(name) = reverse_dns(ip) {
            let mut p = lock(&progress);
            let ip_s = ip.to_string();
            if let Some(h) = p.hops.get_mut(idx) {
                if h.addr.as_deref() == Some(ip_s.as_str()) {
                    h.hostname = Some(name);
                    drop(p);
                    on_update();
                }
            }
        }
    });
}

/// PTR lookup via GetNameInfoW(NI_NAMEREQD). None when there is no name.
fn reverse_dns(ip: Ipv4Addr) -> Option<String> {
    use windows_sys::Win32::Networking::WinSock::{
        GetNameInfoW, WSACleanup, WSAStartup, AF_INET, IN_ADDR, IN_ADDR_0, NI_NAMEREQD, SOCKADDR, SOCKADDR_IN, WSADATA,
    };
    unsafe {
        let mut wsa: WSADATA = std::mem::zeroed();
        if WSAStartup(0x0202, &mut wsa) != 0 {
            return None;
        }
        let sa = SOCKADDR_IN {
            sin_family: AF_INET,
            sin_port: 0,
            sin_addr: IN_ADDR { S_un: IN_ADDR_0 { S_addr: ipv4_to_net(ip) } },
            sin_zero: [0; 8],
        };
        let mut host = [0u16; 1025];
        let rc = GetNameInfoW(
            &sa as *const SOCKADDR_IN as *const SOCKADDR,
            std::mem::size_of::<SOCKADDR_IN>() as i32,
            host.as_mut_ptr(),
            host.len() as u32,
            std::ptr::null_mut(),
            0,
            NI_NAMEREQD as i32,
        );
        WSACleanup();
        if rc != 0 {
            return None;
        }
        let len = host.iter().position(|&c| c == 0).unwrap_or(host.len());
        let name = String::from_utf16_lossy(&host[..len]);
        if name.is_empty() || name == ip.to_string() {
            None
        } else {
            Some(name)
        }
    }
}

// ---------------------------------------------------------------------------
// Shared helpers (also used by net_bloat)
// ---------------------------------------------------------------------------

/// Resolve a host (IPv4 literal or hostname) to its first IPv4 address.
/// IPv6 literals produce an error starting with "IPv6".
pub(crate) fn resolve_v4(host: &str) -> Result<Ipv4Addr, String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("No target set".into());
    }
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => Ok(v4),
            IpAddr::V6(_) => Err("IPv6 targets are not supported".into()),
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

/// IPAddr (network byte order, as laid out in memory) -> Ipv4Addr.
pub(crate) fn ipv4_from_net(addr: u32) -> Ipv4Addr {
    Ipv4Addr::from(addr.to_ne_bytes())
}

/// Ipv4Addr -> IPAddr (network byte order, as laid out in memory).
pub(crate) fn ipv4_to_net(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum EchoOutcome {
    /// Echo reply from the destination.
    Reached { from: Ipv4Addr, rtt_ms: f64 },
    /// A router answered "TTL expired in transit".
    TtlExpired { from: Ipv4Addr, rtt_ms: f64 },
    /// Timeout or any other ICMP error.
    Timeout,
}

/// Owned ICMP handle (IcmpCreateFile / IcmpCloseHandle).
pub(crate) struct Icmp {
    handle: HANDLE,
    reply: Vec<u64>, // u64 for alignment; viewed as bytes
}

// The handle is only used from the thread that owns the struct.
unsafe impl Send for Icmp {}

impl Icmp {
    pub(crate) fn open() -> Result<Icmp, String> {
        let h = unsafe { IcmpCreateFile() };
        if h == INVALID_HANDLE_VALUE || h.is_null() {
            return Err("Could not open ICMP handle (IcmpCreateFile failed)".into());
        }
        // Header + payload + room for an ICMP error carrying the original IP header.
        let bytes = std::mem::size_of::<ICMP_ECHO_REPLY>() + PAYLOAD_LEN + 8 + 256;
        Ok(Icmp { handle: h, reply: vec![0u64; bytes.div_ceil(8)] })
    }

    /// One synchronous echo (32-byte payload). `ttl` None = system default TTL.
    pub(crate) fn echo(&mut self, dest: Ipv4Addr, ttl: Option<u8>, timeout_ms: u32) -> EchoOutcome {
        let payload = [0x61u8; PAYLOAD_LEN];
        let opts = IP_OPTION_INFORMATION {
            Ttl: ttl.unwrap_or(128),
            Tos: 0,
            Flags: 0,
            OptionsSize: 0,
            OptionsData: std::ptr::null_mut(),
        };
        let opts_ptr: *const IP_OPTION_INFORMATION = if ttl.is_some() { &opts } else { std::ptr::null() };
        self.reply.iter_mut().for_each(|w| *w = 0);
        let reply_len = (self.reply.len() * 8) as u32;
        let t0 = Instant::now();
        let n = unsafe {
            IcmpSendEcho(
                self.handle,
                ipv4_to_net(dest),
                payload.as_ptr() as *const _,
                PAYLOAD_LEN as u16,
                opts_ptr,
                self.reply.as_mut_ptr() as *mut _,
                reply_len,
                timeout_ms,
            )
        };
        let rtt_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let last_err = if n == 0 { unsafe { GetLastError() } } else { 0 };
        let hdr: ICMP_ECHO_REPLY = unsafe { std::ptr::read_unaligned(self.reply.as_ptr() as *const ICMP_ECHO_REPLY) };
        classify(n, last_err, hdr.Status, hdr.Address, rtt_ms)
    }
}

impl Drop for Icmp {
    fn drop(&mut self) {
        unsafe {
            IcmpCloseHandle(self.handle);
        }
    }
}

/// Map an IcmpSendEcho result to an outcome. Some Windows builds return 0 replies
/// for "TTL expired" but still fill the reply header, so both paths are accepted.
fn classify(n: u32, last_err: u32, status: u32, address: u32, rtt_ms: f64) -> EchoOutcome {
    let from = ipv4_from_net(address);
    if n > 0 && status == IP_SUCCESS {
        return EchoOutcome::Reached { from, rtt_ms };
    }
    let ttl_expired = status == IP_TTL_EXPIRED_TRANSIT || (n == 0 && last_err == IP_TTL_EXPIRED_TRANSIT);
    if ttl_expired && address != 0 {
        return EchoOutcome::TtlExpired { from, rtt_ms };
    }
    EchoOutcome::Timeout
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn byte_order_roundtrip() {
        let ip = Ipv4Addr::new(192, 168, 1, 254);
        let raw = ipv4_to_net(ip);
        // In memory the first byte must be the first octet (network order).
        assert_eq!(raw.to_ne_bytes(), [192, 168, 1, 254]);
        assert_eq!(ipv4_from_net(raw), ip);
        assert_eq!(ipv4_from_net(u32::from_ne_bytes([1, 1, 1, 1])), Ipv4Addr::new(1, 1, 1, 1));
    }

    #[test]
    fn classify_outcomes() {
        let a = ipv4_to_net(Ipv4Addr::new(10, 0, 0, 1));
        assert_eq!(classify(1, 0, 0, a, 5.0), EchoOutcome::Reached { from: Ipv4Addr::new(10, 0, 0, 1), rtt_ms: 5.0 });
        assert!(matches!(classify(1, 0, IP_TTL_EXPIRED_TRANSIT, a, 3.0), EchoOutcome::TtlExpired { .. }));
        assert!(matches!(classify(0, IP_TTL_EXPIRED_TRANSIT, 0, a, 3.0), EchoOutcome::TtlExpired { .. }));
        assert_eq!(classify(0, 11010, 11010, 0, 1000.0), EchoOutcome::Timeout);
        assert_eq!(classify(0, 0, 0, 0, 1000.0), EchoOutcome::Timeout);
    }

    #[test]
    fn resolve_rules() {
        assert_eq!(resolve_v4(" 8.8.4.4 ").unwrap(), Ipv4Addr::new(8, 8, 4, 4));
        assert!(resolve_v4("::1").unwrap_err().starts_with("IPv6"));
        assert!(resolve_v4("[2606:4700::1111]").unwrap_err().starts_with("IPv6"));
        assert!(resolve_v4("").is_err());
    }

    #[test]
    fn ipv6_trace_errors() {
        let p = Arc::new(Mutex::new(TraceProgress::default()));
        let _h = start_trace("2606:4700:4700::1111", 5, Arc::clone(&p), || {});
        for _ in 0..100 {
            if lock(&p).finished {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let p = lock(&p);
        assert!(p.finished && !p.running);
        assert_eq!(p.error.as_deref(), Some("IPv6 traceroute not supported"));
    }

    /// `cargo test live_trace -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_trace() {
        let p = Arc::new(Mutex::new(TraceProgress::default()));
        let _h = start_trace("1.1.1.1", 30, Arc::clone(&p), || {});
        let t0 = Instant::now();
        while !lock(&p).finished && t0.elapsed().as_secs() < 120 {
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        // Give reverse DNS a moment.
        std::thread::sleep(std::time::Duration::from_secs(3));
        let p = lock(&p);
        println!("target={} resolved={:?} err={:?} cancelled={}", p.target, p.resolved, p.error, p.cancelled);
        for h in &p.hops {
            let rtts: Vec<String> =
                h.rtts.iter().map(|r| r.map(|v| format!("{v:.1}ms")).unwrap_or_else(|| "*".into())).collect();
            println!(
                "{:>2}  {:<16} {:<45} {}{}",
                h.ttl,
                h.addr.clone().unwrap_or_else(|| "*".into()),
                h.hostname.clone().unwrap_or_default(),
                rtts.join(" "),
                if h.reached { "  <- destination" } else { "" }
            );
        }
        assert!(p.error.is_none());
        assert!(p.finished && !p.running);
    }
}
