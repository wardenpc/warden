//! Read-only network adapter inventory (one PowerShell call; never changes anything).

use serde_json::Value;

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

/// Constant, read-only script. Emits raw tables; joining happens in Rust (testable).
const SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'SilentlyContinue'
$ad = @(Get-NetAdapter | ForEach-Object { [pscustomobject]@{
  name = [string]$_.Name; desc = [string]$_.InterfaceDescription; status = [string]$_.Status
  speed = [string]$_.LinkSpeed; media = [string]$_.MediaType; pmedia = [string]$_.PhysicalMediaType
  mac = [string]$_.MacAddress; duplex = $_.FullDuplex; driver = [string]$_.DriverVersion
  idx = [int]$_.ifIndex; virt = $_.Virtual; hw = $_.HardwareInterface } })
$ip = @(Get-NetIPAddress | ForEach-Object { [pscustomobject]@{
  idx = [int]$_.InterfaceIndex; ip = [string]$_.IPAddress; fam = [int]$_.AddressFamily } })
$rt = @(Get-NetRoute -DestinationPrefix '0.0.0.0/0','::/0' | ForEach-Object { [pscustomobject]@{
  idx = [int]$_.InterfaceIndex; hop = [string]$_.NextHop; fam = [int]$_.AddressFamily; metric = [int]$_.RouteMetric } })
$im = @(Get-NetIPInterface | ForEach-Object { [pscustomobject]@{
  idx = [int]$_.InterfaceIndex; fam = [int]$_.AddressFamily; metric = [int]$_.InterfaceMetric } })
$dns = @(Get-DnsClientServerAddress | ForEach-Object { [pscustomobject]@{
  idx = [int]$_.InterfaceIndex; fam = [int]$_.AddressFamily; servers = @($_.ServerAddresses) } })
[pscustomobject]@{ adapters = $ad; ips = $ip; routes = $rt; ifm = $im; dns = $dns } | ConvertTo-Json -Depth 5 -Compress
"#;

const AF_INET: i64 = 2;
const AF_INET6: i64 = 23;

/// Blocking (≈1 s). Physical/virtual adapters that are present; primary first.
pub fn list() -> Result<Vec<AdapterInfo>, String> {
    let out = crate::util::powershell(SCRIPT)?;
    parse(&out)
}

/// Normalise PowerShell JSON: array → items, single object → one item, null → none.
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
    let r = if p.contains("802.11") || p.contains("wireless") || m.contains("802.11") {
        "Wi-Fi"
    } else if p == "802.3" || ((p.is_empty() || p == "unspecified") && m == "802.3") {
        "Ethernet"
    } else if p.contains("bluetooth") {
        "Bluetooth"
    } else if p.contains("wireless wan") || p.contains("wwan") || m.contains("wireless wan") {
        "Mobile broadband"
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
