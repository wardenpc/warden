//! Read-only network adapter inventory (never changes anything).
//!
//! Read in-process: IP Helper for interfaces, addresses, routes, metrics and
//! DNS servers, and one WMI query (MSFT_NetAdapter) for the adapter list,
//! duplex and driver version. No PowerShell is started.

use serde_json::{json, Value};
use std::time::Duration;

#[derive(Clone, Debug, Default)]
pub struct AdapterInfo {
    /// Connection name, e.g. "Ethernet".
    pub name: String,
    /// Hardware description, e.g. "Realtek PCIe 2.5GbE Family Controller".
    pub description: String,
    /// "Up", "Disconnected", ...
    pub status: String,
    /// e.g. "1 Gbps".
    pub link_speed: Option<String>,
    /// "Ethernet", "Wi-Fi", ...
    pub media: Option<String>,
    pub ipv4: Vec<String>,
    pub ipv6: Vec<String>,
    pub gateways: Vec<String>,
    pub dns_servers: Vec<String>,
    pub mac: Option<String>,
    /// "Full" / "Half" when the driver reports it.
    pub duplex: Option<String>,
    pub driver_version: Option<String>,
    /// True for the adapter that carries the default route.
    pub is_primary: bool,
}

const AF_INET: i64 = 2;
const AF_INET6: i64 = 23;

/// In the names of VPN and other virtual adapters.
const TUNNEL_NAMES: [&str; 9] =
    ["vpn", "tap-", "tap ", "tun", "wireguard", "virtual", "tunnel", "zerotier", "tailscale"];

/// Is this a Hyper-V adapter, by its names? A PC with a virtual switch reaches
/// the internet through one, and so does a virtual PC.
fn is_hyper_v(names: &str) -> bool {
    names.contains("hyper-v") || names.contains("vethernet")
}

/// Pure: a VPN or any other virtual adapter, by its names?
pub fn is_virtual(name: &str, description: &str) -> bool {
    let names = format!("{name} {description}").to_ascii_lowercase();
    is_hyper_v(&names) || TUNNEL_NAMES.iter().any(|k| names.contains(k))
}

/// Pure: a VPN, tunnel or dial-up connection, by its interface type (PPP,
/// virtual such as Wintun, tunnel) or its names? Hyper-V adapters aren't.
pub fn is_tunnel(if_type: u32, name: &str, description: &str) -> bool {
    const PPP: u32 = 23;
    const PROP_VIRTUAL: u32 = 53;
    !is_hyper_v(&format!("{name} {description}").to_ascii_lowercase())
        && (matches!(if_type, PPP | PROP_VIRTUAL | IF_TYPE_TUNNEL) || is_virtual(name, description))
}

/// Interface indexes with an IPv4 default route.
pub fn v4_default_route_indexes() -> Vec<u32> {
    sys::default_routes().into_iter().filter(|(_, fam, ..)| *fam == AF_INET).map(|(idx, ..)| idx).collect()
}

/// How long the WMI read (duplex, driver version, which adapters Windows
/// shows) may take before the list is built without it.
const WMI_TIMEOUT: Duration = Duration::from_secs(8);

/// Blocking (well under a second). Adapters that are present; primary first.
pub fn list() -> Result<Vec<AdapterInfo>, String> {
    parse(&collect()?.to_string())
}

/// Read the raw tables in-process and shape them like the JSON that
/// [`parse`] joins (`adapters`, `ips`, `routes`, `ifm`, `dns`).
///
/// - IP Helper `GetIfTable2`: name, description, status, link speed, media,
///   MAC, hardware/filter flags for every interface.
/// - WMI `MSFT_NetAdapter` (root\StandardCimv2, the class behind
///   Get-NetAdapter): which interfaces Windows shows as adapters, plus duplex
///   and driver version, joined on the interface index. If WMI fails or times
///   out, the IP Helper rows are filtered instead and those two fields stay
///   empty.
/// - `GetUnicastIpAddressTable`: addresses. `GetIpForwardTable2`: default
///   routes (prefix length 0) with their metric. `GetAdaptersAddresses`:
///   interface metrics and DNS servers.
fn collect() -> Result<Value, String> {
    let rows = sys::if_rows()?;
    let wmi = crate::wmi::query(
        r"root\StandardCimv2",
        "SELECT InterfaceIndex, Name, InterfaceDescription, InterfaceAdminStatus, FullDuplex, DriverVersionString, Virtual FROM MSFT_NetAdapter",
        WMI_TIMEOUT,
    )
    .ok();
    let adapters = build_adapters(&rows, wmi.as_deref());
    let ips: Vec<Value> =
        sys::unicast_ips().into_iter().map(|(idx, fam, ip)| json!({ "idx": idx, "ip": ip, "fam": fam })).collect();
    let routes: Vec<Value> = sys::default_routes()
        .into_iter()
        .map(|(idx, fam, hop, metric)| json!({ "idx": idx, "hop": hop, "fam": fam, "metric": metric }))
        .collect();
    let mut ifm = Vec::new();
    let mut dns = Vec::new();
    for a in sys::adapter_addresses() {
        for (fam, metric) in [(AF_INET, a.v4_metric), (AF_INET6, a.v6_metric)] {
            if metric != 0 {
                ifm.push(json!({ "idx": a.idx, "fam": fam, "metric": metric }));
            }
        }
        for fam in [AF_INET, AF_INET6] {
            // Get-DnsClientServerAddress lists servers without a zone.
            let servers: Vec<String> = a.dns.iter().filter(|(f, _)| *f == fam).map(|(_, s)| strip_zone(s)).collect();
            if !servers.is_empty() {
                dns.push(json!({ "idx": a.idx, "fam": fam, "servers": servers }));
            }
        }
    }
    Ok(json!({ "adapters": adapters, "ips": ips, "routes": routes, "ifm": ifm, "dns": dns }))
}

/// One interface as IP Helper reports it (the fields `list` needs).
#[derive(Clone, Debug, Default)]
struct IfRow {
    idx: u32,
    alias: String,
    description: String,
    oper: i32,
    admin: i32,
    flags: u8,
    if_type: u32,
    ndis_medium: i32,
    physical_medium: i32,
    speed: u64,
    mac: Vec<u8>,
}

const FLAG_HARDWARE: u8 = 0x01;
const FLAG_FILTER: u8 = 0x02;
const FLAG_NOT_AUTHENTICATED: u8 = 0x08;
const FLAG_NOT_MEDIA_CONNECTED: u8 = 0x10;
const FLAG_LOW_POWER: u8 = 0x40;
const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
const IF_TYPE_TUNNEL: u32 = 131;

/// The adapter objects `parse` reads. With WMI rows, exactly the adapters
/// MSFT_NetAdapter lists (Get-NetAdapter's set: no filter or hidden
/// interfaces), in WMI order. Without, every IP Helper interface that is not
/// a filter, loopback or tunnel interface (the noise filter in `parse` drops
/// the WAN miniports and similar).
fn build_adapters(rows: &[IfRow], wmi: Option<&[crate::wmi::Row]>) -> Vec<Value> {
    let Some(wmi) = wmi else {
        return rows
            .iter()
            .filter(|r| {
                r.flags & FLAG_FILTER == 0 && r.if_type != IF_TYPE_SOFTWARE_LOOPBACK && r.if_type != IF_TYPE_TUNNEL
            })
            .map(|r| adapter_json(r, None))
            .collect();
    };
    let mut out = Vec::new();
    for w in wmi {
        let idx = w.get("InterfaceIndex").and_then(Value::as_u64).unwrap_or(0) as u32;
        if idx == 0 {
            continue;
        }
        match rows.iter().find(|r| r.idx == idx) {
            Some(r) => out.push(adapter_json(r, Some(w))),
            None => {
                // Not in the interface table (for example a disabled adapter
                // whose interface is gone): what WMI knows.
                let text = |k: &str| w.get(k).and_then(Value::as_str).unwrap_or("").to_string();
                let disabled = w.get("InterfaceAdminStatus").and_then(Value::as_u64) == Some(2);
                let r = IfRow {
                    idx,
                    alias: text("Name"),
                    description: text("InterfaceDescription"),
                    oper: 6,
                    admin: if disabled { 2 } else { 1 },
                    ndis_medium: -1,
                    physical_medium: -1,
                    ..Default::default()
                };
                let mut a = adapter_json(&r, Some(w));
                a["status"] = json!(if disabled { "Disabled" } else { "Not Present" });
                a["speed"] = json!("");
                a["media"] = json!("");
                a["pmedia"] = json!("");
                out.push(a);
            }
        }
    }
    out
}

fn adapter_json(r: &IfRow, w: Option<&crate::wmi::Row>) -> Value {
    let wv = |k: &str| w.and_then(|w| w.get(k)).cloned().unwrap_or(Value::Null);
    let driver = match wv("DriverVersionString") {
        Value::String(s) => s,
        _ => String::new(),
    };
    json!({
        "name": r.alias,
        "desc": r.description,
        "status": status_text(r.oper, r.admin, r.flags),
        "speed": format_link_speed(r.speed),
        "media": medium_text(r.ndis_medium),
        "pmedia": physical_medium_text(r.physical_medium),
        "mac": format_mac(&r.mac),
        "duplex": match wv("FullDuplex") { Value::Bool(b) => Value::Bool(b), _ => Value::Null },
        "driver": driver,
        "idx": r.idx,
        "virt": wv("Virtual"),
        "hw": r.flags & FLAG_HARDWARE != 0,
    })
}

/// Get-NetAdapter's `Status` (NetAdapter.Types.ps1xml), from the interface's
/// operational and admin status and its status flags.
fn status_text(oper: i32, admin: i32, flags: u8) -> String {
    match oper {
        1 => "Up".into(),
        2 if admin == 2 => "Disabled".into(),
        2 => {
            let parts: Vec<&str> = [
                (FLAG_NOT_AUTHENTICATED, "Not Authenticated"),
                (FLAG_NOT_MEDIA_CONNECTED, "Disconnected"),
                (FLAG_LOW_POWER, "Low Power State"),
            ]
            .iter()
            .filter(|(f, _)| flags & f != 0)
            .map(|(_, t)| *t)
            .collect();
            parts.join(", ")
        }
        3 => "Testing".into(),
        4 => "Unknown".into(),
        5 => "Dormant".into(),
        6 => "Not Present".into(),
        7 => "Lower Layer Down".into(),
        _ => String::new(),
    }
}

/// Get-NetAdapter's `MediaType` (NdisMedium).
fn medium_text(m: i32) -> &'static str {
    match m {
        0 => "802.3",
        3 => "WAN",
        9 => "Wireless WAN",
        12 => "Connection Oriented WAN",
        15 => "Tunnel",
        16 => "Native 802.11",
        17 => "Loopback",
        18 => "WiMAX",
        19 => "IP",
        _ => "Unknown",
    }
}

/// Get-NetAdapter's `PhysicalMediaType` (NdisPhysicalMedium).
fn physical_medium_text(m: i32) -> &'static str {
    match m {
        0 => "Unspecified",
        1 => "Wireless LAN",
        2 => "Cable Modem",
        8 => "Wireless WAN",
        9 => "Native 802.11",
        10 => "BlueTooth",
        11 => "Infiniband",
        12 => "WiMAX",
        13 => "UWB",
        14 => "802.3",
        16 => "IRDA",
        17 => "Wired WAN",
        18 => "Wired Connection Oriented WAN",
        19 => "Other",
        _ => "Unknown",
    }
}

/// Get-NetAdapter's `LinkSpeed` (Format-LinkSpeed): divide by 1000 while
/// ≥ 1000 (up to T), round to one decimal (decimal, half to even). An exact
/// whole number prints without a decimal ("1 Gbps"); anything with a
/// fraction keeps one digit ("866.7 Mbps", "1.0 Gbps" for 1.04 Gbps).
fn format_link_speed(bps: u64) -> String {
    // Windows reports u64::MAX ("unknown") for a disconnected adapter; the old
    // Get-NetAdapter read gave "0 bps", which parse() drops.
    let bps = if bps == u64::MAX { 0 } else { bps };
    const UNITS: [&str; 5] = ["", "K", "M", "G", "T"];
    let mut div: u128 = 1;
    let mut i = 0;
    while u128::from(bps) / div >= 1000 && i < UNITS.len() - 1 {
        div *= 1000;
        i += 1;
    }
    let v = u128::from(bps);
    let unit = UNITS[i];
    if v % div == 0 {
        return format!("{} {unit}bps", v / div);
    }
    let mut tenths = v * 10 / div;
    let rem = v * 10 % div;
    if rem * 2 > div || (rem * 2 == div && tenths % 2 == 1) {
        tenths += 1;
    }
    format!("{}.{} {unit}bps", tenths / 10, tenths % 10)
}

/// "AA-BB-CC-DD-EE-FF" (Get-NetAdapter's MacAddress); empty when none.
fn format_mac(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02X}")).collect::<Vec<_>>().join("-")
}

/// Raw IP Helper reads. Every call is a synchronous, local kernel query
/// (no network, no service round trip), so none can block indefinitely.
mod sys {
    use super::IfRow;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use windows_sys::Win32::NetworkManagement::IpHelper::{
        FreeMibTable, GetAdaptersAddresses, GetIfTable2, GetIpForwardTable2, GetUnicastIpAddressTable,
        GAA_FLAG_INCLUDE_ALL_INTERFACES, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
        MIB_IF_ROW2, MIB_IF_TABLE2, MIB_IPFORWARD_ROW2, MIB_IPFORWARD_TABLE2, MIB_UNICASTIPADDRESS_ROW,
        MIB_UNICASTIPADDRESS_TABLE,
    };
    use windows_sys::Win32::Networking::WinSock::{
        AF_INET, AF_INET6, AF_UNSPEC, SOCKADDR, SOCKADDR_IN, SOCKADDR_IN6, SOCKADDR_INET,
    };

    const ERROR_BUFFER_OVERFLOW: u32 = 111;

    fn wide(s: &[u16]) -> String {
        let end = s.iter().position(|&c| c == 0).unwrap_or(s.len());
        String::from_utf16_lossy(&s[..end])
    }

    /// Address text and family (2 / 23), the way Windows prints it
    /// (IPv6 compressed; the zone, if any, appended as "%n").
    fn inet_text(a: &SOCKADDR_INET) -> Option<(i64, String)> {
        // SAFETY: si_family is the shared first field of every variant.
        let fam = unsafe { a.si_family };
        if fam == AF_INET {
            // SAFETY: the family says this is the IPv4 variant.
            let v4 = unsafe { a.Ipv4 };
            // SAFETY: S_addr is the plain 32-bit view of the address.
            let raw = unsafe { v4.sin_addr.S_un.S_addr };
            Some((super::AF_INET, Ipv4Addr::from(u32::from_be(raw)).to_string()))
        } else if fam == AF_INET6 {
            // SAFETY: the family says this is the IPv6 variant.
            let v6 = unsafe { a.Ipv6 };
            // SAFETY: Byte is the plain 16-byte view of the address.
            let ip = Ipv6Addr::from(unsafe { v6.sin6_addr.u.Byte });
            // SAFETY: sin6_scope_id is the plain view of the scope union.
            let scope = unsafe { v6.Anonymous.sin6_scope_id };
            let text = if scope != 0 { format!("{ip}%{scope}") } else { ip.to_string() };
            Some((super::AF_INET6, text))
        } else {
            None
        }
    }

    /// A SOCKET_ADDRESS from GetAdaptersAddresses as address text.
    fn sockaddr_text(p: *const SOCKADDR, len: i32) -> Option<(i64, String)> {
        if p.is_null() {
            return None;
        }
        let mut a: SOCKADDR_INET = unsafe { std::mem::zeroed() };
        // SAFETY: p points to a SOCKADDR of `len` bytes owned by the
        // GetAdaptersAddresses buffer; family read first, then only the
        // matching struct (bounded by len) is copied.
        unsafe {
            let fam = (*p).sa_family;
            if fam == AF_INET && len as usize >= std::mem::size_of::<SOCKADDR_IN>() {
                a.Ipv4 = *(p as *const SOCKADDR_IN);
            } else if fam == AF_INET6 && len as usize >= std::mem::size_of::<SOCKADDR_IN6>() {
                a.Ipv6 = *(p as *const SOCKADDR_IN6);
            } else {
                return None;
            }
        }
        inet_text(&a)
    }

    /// Every interface from GetIfTable2.
    pub(super) fn if_rows() -> Result<Vec<IfRow>, String> {
        let mut table: *mut MIB_IF_TABLE2 = std::ptr::null_mut();
        // SAFETY: out pointer; freed with FreeMibTable below.
        let r = unsafe { GetIfTable2(&mut table) };
        if r != 0 || table.is_null() {
            return Err(format!("Couldn't read the network adapters (error {r})"));
        }
        // SAFETY: the table holds NumEntries rows.
        let n = unsafe { (*table).NumEntries } as usize;
        let rows = unsafe { (*table).Table.as_ptr() };
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            // SAFETY: i < n.
            let row: &MIB_IF_ROW2 = unsafe { &*rows.add(i) };
            let mac_len = (row.PhysicalAddressLength as usize).min(row.PhysicalAddress.len());
            out.push(IfRow {
                idx: row.InterfaceIndex,
                alias: wide(&row.Alias),
                description: wide(&row.Description),
                oper: row.OperStatus,
                admin: row.AdminStatus,
                flags: row.InterfaceAndOperStatusFlags._bitfield,
                if_type: row.Type,
                ndis_medium: row.MediaType,
                physical_medium: row.PhysicalMediumType,
                speed: row.TransmitLinkSpeed,
                mac: row.PhysicalAddress[..mac_len].to_vec(),
            });
        }
        // SAFETY: table from GetIfTable2.
        unsafe { FreeMibTable(table as *const _) };
        Ok(out)
    }

    /// (interface index, family, address) for every unicast address.
    pub(super) fn unicast_ips() -> Vec<(u32, i64, String)> {
        let mut table: *mut MIB_UNICASTIPADDRESS_TABLE = std::ptr::null_mut();
        // SAFETY: out pointer; freed with FreeMibTable below.
        if unsafe { GetUnicastIpAddressTable(AF_UNSPEC, &mut table) } != 0 || table.is_null() {
            return Vec::new();
        }
        // SAFETY: the table holds NumEntries rows.
        let n = unsafe { (*table).NumEntries } as usize;
        let rows = unsafe { (*table).Table.as_ptr() };
        let mut out = Vec::with_capacity(n);
        for i in 0..n {
            // SAFETY: i < n.
            let row: &MIB_UNICASTIPADDRESS_ROW = unsafe { &*rows.add(i) };
            if let Some((fam, ip)) = inet_text(&row.Address) {
                out.push((row.InterfaceIndex, fam, ip));
            }
        }
        // SAFETY: table from GetUnicastIpAddressTable.
        unsafe { FreeMibTable(table as *const _) };
        out
    }

    /// (interface index, family, next hop, route metric) for every default
    /// route (0.0.0.0/0 and ::/0).
    pub(super) fn default_routes() -> Vec<(u32, i64, String, u32)> {
        let mut table: *mut MIB_IPFORWARD_TABLE2 = std::ptr::null_mut();
        // SAFETY: out pointer; freed with FreeMibTable below.
        if unsafe { GetIpForwardTable2(AF_UNSPEC, &mut table) } != 0 || table.is_null() {
            return Vec::new();
        }
        // SAFETY: the table holds NumEntries rows.
        let n = unsafe { (*table).NumEntries } as usize;
        let rows = unsafe { (*table).Table.as_ptr() };
        let mut out = Vec::new();
        for i in 0..n {
            // SAFETY: i < n.
            let row: &MIB_IPFORWARD_ROW2 = unsafe { &*rows.add(i) };
            if row.DestinationPrefix.PrefixLength != 0 {
                continue;
            }
            if let Some((fam, hop)) = inet_text(&row.NextHop) {
                out.push((row.InterfaceIndex, fam, hop, row.Metric));
            }
        }
        // SAFETY: table from GetIpForwardTable2.
        unsafe { FreeMibTable(table as *const _) };
        out
    }

    pub(super) struct AdapterAddrs {
        pub idx: u32,
        pub v4_metric: u32,
        pub v6_metric: u32,
        /// (family, server) in the order Windows lists them.
        pub dns: Vec<(i64, String)>,
    }

    /// Interface metrics and DNS servers from GetAdaptersAddresses.
    pub(super) fn adapter_addresses() -> Vec<AdapterAddrs> {
        let flags = GAA_FLAG_INCLUDE_ALL_INTERFACES | GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST;
        // u64 elements keep the buffer 8-byte aligned for the structs.
        let mut buf: Vec<u64> = vec![0; 2048];
        let mut ret = 0;
        for _ in 0..4 {
            let mut size = (buf.len() * 8) as u32;
            // SAFETY: buf is writable for `size` bytes and 8-byte aligned.
            ret = unsafe {
                GetAdaptersAddresses(
                    AF_UNSPEC as u32,
                    flags,
                    std::ptr::null(),
                    buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH,
                    &mut size,
                )
            };
            if ret == ERROR_BUFFER_OVERFLOW {
                buf = vec![0; (size as usize).div_ceil(8) + 64];
                continue;
            }
            break;
        }
        if ret != 0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut p = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !p.is_null() {
            // SAFETY: p walks the linked list inside buf, which outlives it.
            let a = unsafe { &*p };
            // SAFETY: IfIndex is the plain view of the leading union.
            let v4_idx = unsafe { a.Anonymous1.Anonymous.IfIndex };
            let idx = if v4_idx != 0 { v4_idx } else { a.Ipv6IfIndex };
            let mut dns = Vec::new();
            let mut d = a.FirstDnsServerAddress;
            while !d.is_null() {
                // SAFETY: node of the list inside buf.
                let node = unsafe { &*d };
                if let Some(x) = sockaddr_text(node.Address.lpSockaddr, node.Address.iSockaddrLength) {
                    dns.push(x);
                }
                d = node.Next;
            }
            out.push(AdapterAddrs { idx, v4_metric: a.Ipv4Metric, v6_metric: a.Ipv6Metric, dns });
            p = a.Next;
        }
        out
    }
}

/// Normalise JSON values: array → items, single object → one item, null → none.
fn items(v: Option<&Value>) -> Vec<&Value> {
    match v {
        Some(Value::Array(a)) => a.iter().collect(),
        Some(Value::Null) | None => Vec::new(),
        Some(other) => vec![other],
    }
}

fn s(v: &Value, k: &str) -> String {
    match v.get(k) {
        Some(Value::String(x)) => x.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

fn opt(x: String) -> Option<String> {
    if x.is_empty() {
        None
    } else {
        Some(x)
    }
}

fn int(v: &Value, k: &str) -> i64 {
    match v.get(k) {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(0),
        Some(Value::String(x)) => x.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn friendly_media(pmedia: &str, media: &str) -> Option<String> {
    let p = pmedia.to_ascii_lowercase();
    let m = media.to_ascii_lowercase();
    // Before Wi-Fi: "Wireless WAN" also contains "wireless".
    let r = if p.contains("wireless wan") || p.contains("wwan") || m.contains("wireless wan") {
        "Mobile broadband"
    } else if p.contains("802.11") || p.contains("wireless") || m.contains("802.11") {
        "Wi-Fi"
    } else if p == "802.3" || ((p.is_empty() || p == "unspecified") && m == "802.3") {
        "Ethernet"
    } else if p.contains("bluetooth") {
        "Bluetooth"
    } else if !pmedia.is_empty() && p != "unspecified" {
        return Some(pmedia.to_string());
    } else if !media.is_empty() {
        return Some(media.to_string());
    } else {
        return None;
    };
    Some(r.to_string())
}

fn is_noise_adapter(name: &str, desc: &str) -> bool {
    let d = desc.to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    ["wan miniport", "loopback", "kernel debug", "isatap", "teredo", "6to4", "ip-https"]
        .iter()
        .any(|k| d.contains(k) || n.contains(k))
}

fn strip_zone(ip: &str) -> String {
    ip.split('%').next().unwrap_or(ip).to_string()
}

fn push_unique(v: &mut Vec<String>, x: String) {
    if !x.is_empty() && !v.contains(&x) {
        v.push(x);
    }
}

fn parse(json: &str) -> Result<Vec<AdapterInfo>, String> {
    let json = json.trim().trim_start_matches('\u{feff}');
    if json.is_empty() {
        return Err("Adapter query returned no data".into());
    }
    let root: Value = serde_json::from_str(json).map_err(|e| format!("Could not parse adapter data: {e}"))?;
    let ips = items(root.get("ips"));
    let routes = items(root.get("routes"));
    let ifm = items(root.get("ifm"));
    let dns = items(root.get("dns"));

    // (adapter, best IPv4 default-route metric)
    let mut out: Vec<(AdapterInfo, Option<i64>)> = Vec::new();
    for a in items(root.get("adapters")) {
        let name = s(a, "name");
        let desc = s(a, "desc");
        if name.is_empty() || is_noise_adapter(&name, &desc) {
            continue;
        }
        let idx = int(a, "idx");
        let mut info = AdapterInfo {
            name,
            description: desc,
            status: s(a, "status"),
            link_speed: opt(s(a, "speed")).filter(|x| x != "0 bps"),
            media: friendly_media(&s(a, "pmedia"), &s(a, "media")),
            mac: opt(s(a, "mac")),
            duplex: match a.get("duplex") {
                Some(Value::Bool(true)) => Some("Full".into()),
                Some(Value::Bool(false)) => Some("Half".into()),
                _ => None,
            },
            driver_version: opt(s(a, "driver")),
            ..Default::default()
        };

        let mut v6_link_local = Vec::new();
        for ip in ips.iter().filter(|x| int(x, "idx") == idx) {
            let addr = strip_zone(&s(ip, "ip"));
            match int(ip, "fam") {
                AF_INET => push_unique(&mut info.ipv4, addr),
                AF_INET6 if addr.to_ascii_lowercase().starts_with("fe80") => push_unique(&mut v6_link_local, addr),
                AF_INET6 => push_unique(&mut info.ipv6, addr),
                _ => {}
            }
        }
        // Link-local IPv6 kept, but listed after routable addresses.
        for a in v6_link_local {
            push_unique(&mut info.ipv6, a);
        }

        let if_metric = |fam: i64| {
            ifm.iter().find(|m| int(m, "idx") == idx && int(m, "fam") == fam).map(|m| int(m, "metric")).unwrap_or(0)
        };
        let mut gws: Vec<(i64, i64, String)> = routes
            .iter()
            .filter(|r| int(r, "idx") == idx)
            .map(|r| {
                let fam = int(r, "fam");
                (fam, int(r, "metric").saturating_add(if_metric(fam)), s(r, "hop"))
            })
            .filter(|(_, _, hop)| !hop.is_empty() && hop != "0.0.0.0" && hop != "::")
            .collect();
        gws.sort_by_key(|(fam, metric, _)| (if *fam == AF_INET { 0 } else { 1 }, *metric));
        let best_v4 = gws.iter().filter(|g| g.0 == AF_INET).map(|g| g.1).min();
        for (_, _, hop) in gws {
            push_unique(&mut info.gateways, strip_zone(&hop));
        }

        let mut d: Vec<&&Value> = dns.iter().filter(|x| int(x, "idx") == idx).collect();
        d.sort_by_key(|x| if int(x, "fam") == AF_INET { 0 } else { 1 });
        for entry in d {
            for srv in items(entry.get("servers")) {
                if let Value::String(x) = srv {
                    push_unique(&mut info.dns_servers, x.trim().to_string());
                }
            }
        }

        let up = info.status.eq_ignore_ascii_case("up");
        out.push((info, if up { best_v4 } else { None }));
    }

    // Exactly one primary: Up with an IPv4 default gateway, lowest total metric.
    if let Some(best) =
        out.iter().enumerate().filter_map(|(i, (_, m))| m.map(|m| (i, m))).min_by_key(|&(_, m)| m).map(|(i, _)| i)
    {
        out[best].0.is_primary = true;
    }

    let mut list: Vec<AdapterInfo> = out.into_iter().map(|(a, _)| a).collect();
    list.sort_by(|a, b| {
        let key = |x: &AdapterInfo| (!x.is_primary, !x.status.eq_ignore_ascii_case("up"));
        key(a).cmp(&key(b)).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tunnels_are_told_from_hyper_v_switches() {
        const ETHERNET: u32 = 6;
        assert!(is_tunnel(53, "NordLynx", "NordLynx Adapter"), "by type (Wintun)");
        assert!(is_tunnel(23, "Work", "WAN Miniport (L2TP)"));
        assert!(is_tunnel(ETHERNET, "Ethernet 2", "TAP-Windows Adapter V9"));
        assert!(is_tunnel(ETHERNET, "Ethernet 3", "PANGP Virtual Ethernet Adapter"));
        assert!(!is_tunnel(ETHERNET, "Ethernet", "Realtek Gaming 2.5GbE Family Controller"));
        assert!(!is_tunnel(71, "Wi-Fi", "Intel(R) Wi-Fi 6 AX201"));
        // A virtual switch, and the network adapter of a virtual PC, carry the internet.
        assert!(!is_tunnel(ETHERNET, "vEthernet (External)", "Hyper-V Virtual Ethernet Adapter"));
        assert!(!is_tunnel(ETHERNET, "Ethernet", "Microsoft Hyper-V Network Adapter"));
        assert!(is_virtual("vEthernet (External)", "Hyper-V Virtual Ethernet Adapter"));
    }

    #[test]
    fn mobile_broadband_isnt_wifi() {
        assert_eq!(friendly_media("Wireless WAN", "Wireless WAN").as_deref(), Some("Mobile broadband"));
        assert_eq!(friendly_media("Native 802.11", "Native 802.11").as_deref(), Some("Wi-Fi"));
    }

    const SAMPLE: &str = r#"{"adapters":[
        {"name":"Wi-Fi","desc":"Intel(R) Wi-Fi 6 AX201 160MHz","status":"Up","speed":"866.7 Mbps","media":"Native 802.11","pmedia":"Native 802.11","mac":"AA-BB-CC-DD-EE-01","duplex":null,"driver":"22.250.1.2","idx":12,"virt":false,"hw":true},
        {"name":"Ethernet","desc":"Realtek PCIe 2.5GbE Family Controller","status":"Up","speed":"1 Gbps","media":"802.3","pmedia":"802.3","mac":"AA-BB-CC-DD-EE-02","duplex":true,"driver":"10.68.815.2023","idx":7,"virt":false,"hw":true},
        {"name":"Ethernet 2","desc":"VirtualBox Host-Only Ethernet Adapter","status":"Disconnected","speed":"0 bps","media":"802.3","pmedia":"Unspecified","mac":"","duplex":false,"driver":"","idx":20,"virt":false,"hw":true},
        {"name":"Bluetooth Network Connection","desc":"Bluetooth Device (Personal Area Network)","status":"Disconnected","speed":"3 Mbps","media":"802.3","pmedia":"BlueTooth","mac":"AA-BB-CC-DD-EE-03","duplex":"x","driver":"","idx":9,"virt":false,"hw":true},
        {"name":"WAN","desc":"WAN Miniport (IP)","status":"Up","speed":"","media":"","pmedia":"","mac":"","duplex":null,"driver":"","idx":3,"virt":true,"hw":false}
      ],
      "ips":[
        {"idx":7,"ip":"192.168.1.20","fam":2},
        {"idx":7,"ip":"fe80::1234%7","fam":23},
        {"idx":7,"ip":"2001:db8::20","fam":23},
        {"idx":12,"ip":"192.168.1.21","fam":2},
        {"idx":1,"ip":"127.0.0.1","fam":2}
      ],
      "routes":[
        {"idx":12,"hop":"192.168.1.1","fam":2,"metric":0},
        {"idx":7,"hop":"192.168.1.1","fam":2,"metric":0},
        {"idx":7,"hop":"192.168.1.1","fam":2,"metric":0},
        {"idx":7,"hop":"fe80::1","fam":23,"metric":0}
      ],
      "ifm":[{"idx":12,"fam":2,"metric":35},{"idx":7,"fam":2,"metric":25},{"idx":7,"fam":23,"metric":25}],
      "dns":[
        {"idx":7,"fam":23,"servers":["2606:4700:4700::1111"]},
        {"idx":7,"fam":2,"servers":["1.1.1.1","1.0.0.1"]},
        {"idx":12,"fam":2,"servers":"192.168.1.1"}
      ]}"#;

    #[test]
    fn parses_and_sorts() {
        let l = parse(SAMPLE).unwrap();
        let names: Vec<&str> = l.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["Ethernet", "Wi-Fi", "Bluetooth Network Connection", "Ethernet 2"]);
        let e = &l[0];
        assert!(e.is_primary);
        assert_eq!(l.iter().filter(|a| a.is_primary).count(), 1);
        assert_eq!(e.media.as_deref(), Some("Ethernet"));
        assert_eq!(e.duplex.as_deref(), Some("Full"));
        assert_eq!(e.ipv4, ["192.168.1.20"]);
        assert_eq!(e.ipv6, ["2001:db8::20", "fe80::1234"]);
        assert_eq!(e.gateways, ["192.168.1.1", "fe80::1"]);
        assert_eq!(e.dns_servers, ["1.1.1.1", "1.0.0.1", "2606:4700:4700::1111"]);
        assert_eq!(e.link_speed.as_deref(), Some("1 Gbps"));
        let w = &l[1];
        assert_eq!(w.media.as_deref(), Some("Wi-Fi"));
        assert_eq!(w.duplex, None);
        assert_eq!(w.dns_servers, ["192.168.1.1"]); // single string tolerated
        let bt = &l[2];
        assert_eq!(bt.media.as_deref(), Some("Bluetooth"));
        assert_eq!(bt.duplex, None); // not a real bool
        let v = &l[3];
        assert_eq!(v.link_speed, None);
        assert_eq!(v.mac, None);
        assert_eq!(v.duplex.as_deref(), Some("Half"));
        assert!(!l.iter().any(|a| a.description.contains("WAN Miniport")));
    }

    #[test]
    fn tolerates_single_objects_and_nulls() {
        let j = r#"{"adapters":{"name":"Ethernet","desc":"NIC","status":"Up","speed":"1 Gbps","media":"802.3","pmedia":"802.3","mac":"00-11-22-33-44-55","duplex":true,"driver":"1.0","idx":4},
                    "ips":{"idx":4,"ip":"10.0.0.5","fam":2},"routes":{"idx":4,"hop":"10.0.0.1","fam":2,"metric":0},
                    "ifm":null,"dns":{"idx":4,"fam":2,"servers":["10.0.0.1"]}}"#;
        let l = parse(j).unwrap();
        assert_eq!(l.len(), 1);
        assert!(l[0].is_primary);
        assert_eq!(l[0].gateways, ["10.0.0.1"]);
        assert!(parse("").is_err());
        assert!(parse("not json").is_err());
        assert!(parse(r#"{"adapters":[]}"#).unwrap().is_empty());
    }

    #[test]
    fn link_speed_text_matches_get_netadapter() {
        assert_eq!(format_link_speed(0), "0 bps");
        assert_eq!(format_link_speed(1_000_000_000), "1 Gbps");
        assert_eq!(format_link_speed(2_500_000_000), "2.5 Gbps");
        assert_eq!(format_link_speed(866_700_000), "866.7 Mbps");
        assert_eq!(format_link_speed(1_201_000_000), "1.2 Gbps");
        assert_eq!(format_link_speed(1_040_000_000), "1.0 Gbps");
        assert_eq!(format_link_speed(1_050_000_000), "1.0 Gbps"); // half to even
        assert_eq!(format_link_speed(1_150_000_000), "1.2 Gbps");
        assert_eq!(format_link_speed(3_000_000), "3 Mbps");
        assert_eq!(format_link_speed(999), "999 bps");
        assert_eq!(format_link_speed(u64::MAX), "0 bps"); // disconnected: Windows reports "unknown"
    }

    #[test]
    fn status_mac_and_media_text() {
        assert_eq!(status_text(1, 1, 0), "Up");
        assert_eq!(status_text(2, 2, FLAG_NOT_MEDIA_CONNECTED), "Disabled");
        assert_eq!(status_text(2, 1, FLAG_NOT_MEDIA_CONNECTED), "Disconnected");
        assert_eq!(
            status_text(2, 1, FLAG_NOT_AUTHENTICATED | FLAG_NOT_MEDIA_CONNECTED),
            "Not Authenticated, Disconnected"
        );
        assert_eq!(status_text(6, 1, 0), "Not Present");
        assert_eq!(format_mac(&[0xc8, 0xa3, 0x0e]), "C8-A3-0E");
        assert_eq!(format_mac(&[]), "");
        assert_eq!(medium_text(16), "Native 802.11");
        assert_eq!(physical_medium_text(14), "802.3");
        assert_eq!(physical_medium_text(99), "Unknown");
    }

    fn row(idx: u32, alias: &str, flags: u8, if_type: u32) -> IfRow {
        IfRow {
            idx,
            alias: alias.into(),
            description: format!("{alias} desc"),
            oper: 1,
            admin: 1,
            flags,
            if_type,
            speed: 1_000_000_000,
            mac: vec![1, 2, 3, 4, 5, 6],
            ..Default::default()
        }
    }

    #[test]
    fn adapters_follow_wmi_and_fall_back_without_it() {
        let rows = [
            row(7, "Ethernet", FLAG_HARDWARE, 6),
            row(8, "Ethernet-WFP Native MAC Layer LightWeight Filter-0000", FLAG_HARDWARE | FLAG_FILTER, 6),
            row(1, "Loopback Pseudo-Interface 1", 0, IF_TYPE_SOFTWARE_LOOPBACK),
            row(12, "Local Area Connection* 1", 0, 71),
        ];
        let w: Vec<crate::wmi::Row> = vec![
            serde_json::from_str(r#"{"InterfaceIndex":7,"FullDuplex":true,"DriverVersionString":"1.2","Virtual":false}"#)
                .unwrap(),
            serde_json::from_str(
                r#"{"InterfaceIndex":30,"Name":"Ethernet 3","InterfaceDescription":"Old NIC","InterfaceAdminStatus":2}"#,
            )
            .unwrap(),
        ];
        let a = build_adapters(&rows, Some(&w));
        assert_eq!(a.len(), 2);
        assert_eq!(a[0]["name"], "Ethernet");
        assert_eq!(a[0]["duplex"], true);
        assert_eq!(a[0]["driver"], "1.2");
        assert_eq!(a[0]["speed"], "1 Gbps");
        assert_eq!(a[0]["mac"], "01-02-03-04-05-06");
        assert_eq!(a[1]["name"], "Ethernet 3");
        assert_eq!(a[1]["status"], "Disabled");
        // Without WMI: no filter or loopback rows, no duplex or driver.
        let a = build_adapters(&rows, None);
        let names: Vec<&str> = a.iter().map(|x| x["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Ethernet", "Local Area Connection* 1"]);
        assert!(a[0]["duplex"].is_null());
        assert_eq!(a[0]["driver"], "");
        // And the built shape goes through parse.
        let doc = json!({ "adapters": a, "ips": [], "routes": [], "ifm": [], "dns": [] });
        assert_eq!(parse(&doc.to_string()).unwrap().len(), 2);
    }

    /// `cargo test live_adapters -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_adapters() {
        let t0 = std::time::Instant::now();
        let l = list().unwrap();
        println!("{} adapters in {:?}", l.len(), t0.elapsed());
        for a in &l {
            println!("{a:#?}");
        }
    }
}

#[cfg(test)]
mod adversarial_tests;
