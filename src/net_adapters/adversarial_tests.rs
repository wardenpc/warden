//! Adversarial tests for the adapter inventory: no adapters, adapters with
//! the same name, a VPN carrying the default route, status text Warden
//! doesn't know, odd JSON shapes and numbers, and PowerShell missing.

use super::*;

fn adapter(name: &str, desc: &str, status: &str, idx: i64) -> String {
    format!(
        r#"{{"name":"{name}","desc":"{desc}","status":"{status}","speed":"1 Gbps","media":"802.3","pmedia":"802.3",
            "mac":"","duplex":true,"driver":"","idx":{idx},"virt":false,"hw":true}}"#
    )
}

fn route(idx: i64, hop: &str, fam: i64, metric: i64) -> String {
    format!(r#"{{"idx":{idx},"hop":"{hop}","fam":{fam},"metric":{metric}}}"#)
}

fn doc(adapters: &[String], ips: &str, routes: &[String], ifm: &str) -> String {
    format!(
        r#"{{"adapters":[{}],"ips":{ips},"routes":[{}],"ifm":{ifm},"dns":[]}}"#,
        adapters.join(","),
        routes.join(",")
    )
}

fn primaries(list: &[AdapterInfo]) -> Vec<&str> {
    list.iter().filter(|a| a.is_primary).map(|a| a.name.as_str()).collect()
}

#[test]
fn no_adapters_at_all_is_an_empty_list_not_an_error() {
    for json in [
        r#"{"adapters":[],"ips":[],"routes":[],"ifm":[],"dns":[]}"#,
        r#"{"adapters":null,"ips":null,"routes":null,"ifm":null,"dns":null}"#,
        "{}",
        "null",
        "\u{FEFF}{}",
    ] {
        assert!(parse(json).unwrap().is_empty(), "{json}");
    }
    // PowerShell printed nothing (missing, blocked, or crashed): an error.
    assert!(parse("").is_err());
    assert!(parse("  \r\n").is_err());
}

/// A VPN that carries the default route with the lowest metric is the
/// primary adapter: that's where traffic goes. One that only routes IPv6,
/// or is disconnected, never is.
#[test]
fn a_vpn_carrying_the_default_route_is_primary_and_only_one_adapter_is() {
    let eth = adapter("Ethernet", "Intel(R) Ethernet Controller I226-V", "Up", 7);
    let vpn = adapter("NordLynx", "NordLynx Tunnel", "Up", 30);
    let v6 = adapter("WireGuard v6", "WireGuard Tunnel", "Up", 31);
    let ifm = r#"[{"idx":7,"fam":2,"metric":25},{"idx":30,"fam":2,"metric":5},{"idx":31,"fam":23,"metric":1}]"#;
    let routes = [route(7, "192.168.1.1", 2, 0), route(30, "10.5.0.1", 2, 0), route(31, "fd00::1", 23, 0)];
    let list = parse(&doc(&[eth.clone(), vpn.clone(), v6], "[]", &routes, ifm)).unwrap();
    assert_eq!(primaries(&list), ["NordLynx"]);
    assert_eq!(list[0].name, "NordLynx", "primary first");
    // The VPN disconnects: Ethernet takes over, still exactly one.
    let vpn_down = adapter("NordLynx", "NordLynx Tunnel", "Disconnected", 30);
    let list = parse(&doc(&[eth, vpn_down], "[]", &routes, ifm)).unwrap();
    assert_eq!(primaries(&list), ["Ethernet"]);
}

/// Two adapters with the same name (a renamed duplicate, or a driver left
/// over after a reinstall): both are listed, and each keeps its own
/// addresses (joined by interface index, never by name).
#[test]
fn adapters_with_the_same_name_keep_their_own_addresses() {
    let a = adapter("Ethernet", "Realtek PCIe 2.5GbE", "Up", 7);
    let b = adapter("Ethernet", "Intel(R) I226-V", "Up", 8);
    let ips = r#"[{"idx":7,"ip":"192.168.1.20","fam":2},{"idx":8,"ip":"10.0.0.8","fam":2}]"#;
    let list = parse(&doc(&[a, b], ips, &[route(8, "10.0.0.1", 2, 0)], "[]")).unwrap();
    assert_eq!(list.len(), 2);
    let realtek = list.iter().find(|x| x.description.contains("Realtek")).unwrap();
    let intel = list.iter().find(|x| x.description.contains("Intel")).unwrap();
    assert_eq!(realtek.ipv4, ["192.168.1.20"]);
    assert_eq!(intel.ipv4, ["10.0.0.8"]);
    assert!(intel.is_primary && !realtek.is_primary);
}

/// A status text Warden doesn't know (another language, or a new state):
/// that adapter is never claimed as the primary one.
#[test]
fn an_unknown_status_text_is_never_taken_as_connected() {
    let a = adapter("Ethernet", "Realtek", "Verbunden", 7);
    let list = parse(&doc(&[a], "[]", &[route(7, "192.168.1.1", 2, 0)], "[]")).unwrap();
    assert!(primaries(&list).is_empty());
    assert_eq!(list[0].status, "Verbunden", "shown as reported");
}

/// Odd shapes and numbers: single objects instead of lists, numbers as
/// text, extreme metrics. No panic (an overflow in the metric sum used to
/// panic in debug builds), and the lowest metric still wins.
#[test]
fn odd_json_shapes_and_extreme_numbers() {
    let a = adapter("Ethernet", "Realtek", "Up", 7);
    let b = adapter("Wi-Fi", "Intel Wi-Fi 6", "Up", 12);
    let ifm = r#"[{"idx":7,"fam":2,"metric":9223372036854775807},{"idx":12,"fam":2,"metric":"35"}]"#;
    let routes = [route(7, "192.168.1.1", 2, i64::MAX), route(12, "192.168.1.1", 2, 0)];
    let list = parse(&doc(&[a, b], r#"{"idx":"7","ip":"192.168.1.20","fam":"2"}"#, &routes, ifm)).unwrap();
    assert_eq!(primaries(&list), ["Wi-Fi"]);
    assert_eq!(list.iter().find(|x| x.name == "Ethernet").unwrap().ipv4, ["192.168.1.20"]);
    // An adapters value that is a single object, and DNS servers as a number.
    let one =
        format!(r#"{{"adapters":{},"dns":[{{"idx":7,"fam":2,"servers":5}}]}}"#, adapter("Ethernet", "x", "Up", 7));
    assert_eq!(parse(&one).unwrap().len(), 1);
    // Deep nesting and non-JSON are errors, not crashes.
    assert!(parse(&format!("{}{}", "[".repeat(100_000), "]".repeat(100_000))).is_err());
    assert!(parse("Get-NetAdapter : Der Begriff wurde nicht erkannt").is_err());
}

/// PowerShell (or any tool) missing from System32: an error naming it,
/// never a panic and never a tool from another folder.
#[test]
fn a_missing_windows_tool_is_an_error() {
    let missing = "warden-adversarial-no-such-tool";
    let e = crate::util::run_hidden(missing, &[]).unwrap_err();
    assert!(e.contains(missing), "{e}");
    let e = crate::util::run_hidden_timeout(missing, &[], std::time::Duration::from_secs(5)).unwrap_err();
    assert!(e.contains(missing), "{e}");
    let p = crate::util::tool_path(missing);
    assert!(p.starts_with(crate::util::system_dir()), "{}", p.display());
}
