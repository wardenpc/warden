//! Staged readings for screenshots (test-instance builds only).
//!
//! A simulated hardware file (`WARDEN_TEST_HARDWARE`) may carry a `"stage"`
//! object. With it, the platform details are read from this PC as usual
//! (read-only) and then the listed readings are replaced, so Warden's real
//! rules judge a staged PC: the cards, wording and severities are exactly what
//! a PC with those readings would show. Nothing here writes to the PC, and
//! while simulated hardware is loaded, Diagnostics doesn't run Apply or
//! Re-apply (see `ui::pages::diagnostics`): a staged reading must never lead
//! to a real change.
//!
//! Keys (all optional; an unknown key is reported as a hardware read error):
//! * `"topology"`, `"pcie"`, `"events"`: `"real"` keeps this PC's processor layout,
//!   PCI Express links or event log (dropped otherwise: they describe this PC).
//! * `"winhealth": "real"` keeps this PC's Windows health readings. Otherwise they
//!   start neutral: no pending restart, failing services, update history,
//!   disabled core services or restore events, and the scheduling and timer
//!   values Windows uses by default. The staged keys below then apply on top.
//! * `"microcode": 0x129` (number): the processor's microcode revision.
//! * `"cpu_power": {"max_state", "min_state", "boost_mode", "epp"}`: the
//!   active plan's processor settings (numbers).
//! * `"trim": false`, `"write_cache": false`.
//! * `"system_free_gb": 12.5`: free space on the system drive.
//! * `"pagefile": "none"` or `{"min_mb": 4096, "max_mb": 4096}`.
//! * `"link_mbps": 100`, `"link_adapter": "<name>"`: the primary wired link.
//! * `"monitor_max_hz": 144`: Windows offers no refresh above this.
//! * `"monitor_adapter": "<gpu name>"`: the adapter driving each monitor.
//! * `"pending_restart": true`, `"failed_update": "<title>"`,
//!   `"platform_clock": true`.
//! * `"memory_integrity": true`, `"background_recording": true`.
//! * `"network_throttling": 4294967295`, `"updates_paused_until": "2038-01-01"`,
//!   `"auto_update_policy_off": true`, `"uac": {"enable_lua", "consent_admin",
//!   "secure_desktop"}` (0.9.0 leftover findings).
//! * `"defender_real_time": false` (staged with no other antivirus listed).
//! * `"store_installed": false`; `"gaming_services_disabled": true` (the
//!   Gaming Services package installed with its GamingServices service Disabled).

use serde_json::Value;

use crate::platform::Platform;
use crate::probe::winhealth::HostsBlocks;
use crate::probe::winhealth::UpdateHold;

/// Replace the staged readings in `p`. Returns problems with the stage itself.
pub fn apply(p: &mut Platform, stage: &Value) -> Vec<String> {
    let mut errors = Vec::new();
    let Some(map) = stage.as_object() else {
        return vec!["Staged readings: \"stage\" must be an object.".into()];
    };
    if map.get("topology").and_then(Value::as_str) != Some("real") {
        p.topology = Err("not staged".into());
    }
    if map.get("events").and_then(Value::as_str) != Some("real") {
        p.events = Err("not staged".into());
    }
    if map.get("pcie").and_then(Value::as_str) != Some("real") {
        p.pcie = Err("not staged".into());
    }
    if map.get("winhealth").and_then(Value::as_str) != Some("real") {
        neutral_winhealth(p);
    }
    for (key, v) in map {
        let ok = match key.as_str() {
            "topology" | "pcie" | "events" | "winhealth" => v.as_str() == Some("real"),
            "microcode" => num(v).map(|n| p.microcode = Ok(n as u32)).is_some(),
            "cpu_power" => cpu_power(p, v),
            "trim" => v.as_bool().map(|b| p.trim = Ok(b)).is_some(),
            "write_cache" => v.as_bool().map(|b| p.write_caches.iter_mut().for_each(|w| w.enabled = b)).is_some(),
            "system_free_gb" => num(v).map(|gb| system_free(p, gb)).is_some(),
            "pagefile" => pagefile(p, v),
            "link_mbps" => num(v).map(|m| primary_link(p, |l| l.speed_bps = (m * 1e6) as u64)).is_some(),
            "link_adapter" => v.as_str().map(|s| primary_link(p, |l| l.description = s.to_string())).is_some(),
            "monitor_max_hz" => num(v).map(|hz| monitor_max(p, hz)).is_some(),
            "monitor_adapter" => {
                v.as_str().map(|s| p.monitors.iter_mut().for_each(|m| m.adapter = Some(s.to_string()))).is_some()
            }
            "pending_restart" => v.as_bool().map(|b| pending_restart(p, b)).is_some(),
            "failed_update" => v.as_str().map(|t| failed_update(p, t)).is_some(),
            "platform_clock" => v.as_bool().map(|b| platform_clock(p, b)).is_some(),
            "memory_integrity" => v.as_bool().map(|b| gaming(p, |g| g.ps.memory_integrity = Ok(b))).is_some(),
            "network_throttling" => num(v)
                .map(|n| {
                    winhealth(p, |w| {
                        w.network_throttling = Ok(Some(n as u32));
                        w.network_throttling_by_warden = false;
                    })
                })
                .is_some(),
            "updates_paused_until" => v
                .as_str()
                .map(|d| winhealth(p, |w| w.update_hold = Ok(UpdateHold { pause_until: Some(d.into()), ..hold(w) })))
                .is_some(),
            "auto_update_policy_off" => v
                .as_bool()
                .map(|b| winhealth(p, |w| w.update_hold = Ok(UpdateHold { no_auto_update: b.then_some(1), ..hold(w) })))
                .is_some(),
            "uac" => uac(p, v),
            "ipv6_disabled_components" => {
                num(v).map(|n| winhealth(p, |w| w.ipv6_disabled = Ok(Some(n as u32)))).is_some()
            }
            "system_path" => v.as_str().map(|s| winhealth(p, |w| w.system_path = Ok(Some(s.into())))).is_some(),
            "hosts_blocks_microsoft" => v
                .as_array()
                .map(|a| {
                    let names: Vec<String> = a.iter().filter_map(Value::as_str).map(str::to_string).collect();
                    winhealth(p, |w| w.hosts = Ok(HostsBlocks { total: names.len(), microsoft: names }))
                })
                .is_some(),
            "windows_build" => v
                .as_str()
                .and_then(|s| s.split_once('.'))
                .and_then(|(b, u)| Some((b.parse().ok()?, u.parse().ok()?)))
                .map(|b| winhealth(p, |w| w.os_build = Some(b)))
                .is_some(),
            "defender_real_time" => v
                .as_bool()
                .map(|b| {
                    gaming(p, |g| {
                        if let Ok(d) = g.ps.defender.as_mut() {
                            d.real_time = Some(b);
                            d.other_antivirus = Some(Vec::new());
                        }
                    })
                })
                .is_some(),
            "store_installed" => v.as_bool().map(|b| gaming(p, |g| g.ps.store_package = Ok(b))).is_some(),
            "gaming_services_disabled" => v
                .as_bool()
                .map(|b| {
                    gaming(p, |g| {
                        let start = if b { "Disabled" } else { "Automatic" };
                        g.ps.gaming_services_package = Ok(true);
                        g.ps.gaming_services = Ok(crate::probe::gaming::GAMING_SERVICES
                            .iter()
                            .map(|n| (*n, Some(if *n == "GamingServices" { start } else { "Automatic" }.into())))
                            .collect());
                    })
                })
                .is_some(),
            "background_recording" => {
                v.as_bool().map(|b| gaming(p, |g| g.historical_capture = Ok(Some(u32::from(b))))).is_some()
            }
            _ => {
                errors.push(format!("Staged readings: unknown key \"{key}\"."));
                continue;
            }
        };
        if !ok {
            errors.push(format!("Staged readings: \"{key}\" has a value of the wrong kind."));
        }
    }
    errors
}

fn num(v: &Value) -> Option<f64> {
    v.as_f64().filter(|n| n.is_finite() && *n >= 0.0)
}

fn cpu_power(p: &mut Platform, v: &Value) -> bool {
    let Some(map) = v.as_object() else { return false };
    let mut power = p.power.clone().unwrap_or_default();
    for (k, n) in map {
        let Some(n) = num(n).map(|n| n as u32) else { return false };
        match k.as_str() {
            "max_state" => power.max_state = Some(n),
            "min_state" => power.min_state = Some(n),
            "boost_mode" => power.boost_mode = Some(n),
            "epp" => power.epp = Some(n),
            _ => return false,
        }
    }
    p.power = Ok(power);
    true
}

fn system_free(p: &mut Platform, gb: f64) {
    for v in p.volumes.iter_mut().filter(|v| v.system) {
        v.free_bytes = ((gb * (1u64 << 30) as f64) as u64).min(v.total_bytes);
    }
}

fn pagefile(p: &mut Platform, v: &Value) -> bool {
    use crate::probe::pagefile::{Entry, Size};
    let mut pf = p.pagefile.clone().unwrap_or_default();
    match v {
        Value::String(s) if s == "none" => pf.entries.clear(),
        Value::Object(m) => {
            let (Some(min), Some(max)) = (m.get("min_mb").and_then(num), m.get("max_mb").and_then(num)) else {
                return false;
            };
            pf.entries =
                vec![Entry { drive: "C:".into(), size: Size::Custom { min_mb: min as u64, max_mb: max as u64 } }];
        }
        _ => return false,
    }
    p.pagefile = Ok(pf);
    true
}

fn primary_link(p: &mut Platform, f: impl Fn(&mut crate::probe::net::NetLink)) {
    if let Ok(links) = p.net.as_mut() {
        for l in links.iter_mut().filter(|l| l.primary) {
            l.wireless = false;
            l.wifi = None;
            f(l);
        }
    }
}

fn monitor_max(p: &mut Platform, hz: f64) {
    for m in &mut p.monitors {
        m.offered.retain(|r| *r <= hz + 0.5);
        if m.offered.is_empty() {
            m.offered.push(hz);
        }
        m.refresh_hz = m.refresh_hz.map(|r| r.min(hz));
    }
}

/// The current update hold (to change one field of it), neutral if unread.
fn hold(w: &crate::probe::winhealth::WinHealth) -> UpdateHold {
    w.update_hold.clone().unwrap_or_default()
}

/// `"uac": {"enable_lua", "consent_admin", "secure_desktop"}` (numbers; a
/// missing one keeps Windows' default).
fn uac(p: &mut Platform, v: &Value) -> bool {
    let Some(m) = v.as_object() else { return false };
    let get = |k: &str, default: u32| m.get(k).and_then(Value::as_u64).map_or(default, |n| n as u32);
    let u = crate::probe::winhealth::Uac {
        enable_lua: Some(get("enable_lua", 1)),
        consent_admin: Some(get("consent_admin", 5)),
        secure_desktop: Some(get("secure_desktop", 1)),
    };
    winhealth(p, |w| w.uac = Ok(u));
    true
}

fn winhealth(p: &mut Platform, f: impl FnOnce(&mut crate::probe::winhealth::WinHealth)) {
    if let Some(w) = p.winhealth.as_mut() {
        f(w);
    }
}

/// This PC's Windows health readings describe this PC: a staged PC starts from a
/// clean Windows instead, so real cards (a failing service, a changed
/// scheduling value) never appear on a staged screen.
fn neutral_winhealth(p: &mut Platform) {
    winhealth(p, |w| {
        w.pending_restart = Ok(crate::probe::winhealth::PendingRestart {
            component_servicing: false,
            windows_update: false,
            file_renames: false,
        });
        w.service_failures = Ok(Vec::new());
        w.updates = Ok(Vec::new());
        w.disabled_services = Ok(Vec::new());
        w.restore_events = Ok(Vec::new());
        w.priority_separation = Ok(None);
        w.system_responsiveness = Ok(None);
        w.global_timer_resolution = Ok(None);
        w.fast_send_datagram = Ok(None);
        w.network_throttling = Ok(None);
        w.network_throttling_by_warden = false;
        w.update_hold = Ok(Default::default());
        w.uac = Ok(Default::default());
        w.ipv6_disabled = Ok(None);
        w.system_path = Ok(Some(crate::probe::winhealth::DEFAULT_SYSTEM_PATH.into()));
        w.hosts = Ok(Default::default());
    });
}

fn pending_restart(p: &mut Platform, on: bool) {
    winhealth(p, |w| {
        w.pending_restart = Ok(crate::probe::winhealth::PendingRestart {
            component_servicing: on,
            windows_update: on,
            file_renames: false,
        })
    });
}

fn failed_update(p: &mut Platform, title: &str) {
    let now = chrono_like_now();
    winhealth(p, |w| {
        let mut list = w.updates.clone().unwrap_or_default();
        for n in 0..3 {
            list.push(crate::probe::winhealth::UpdateResult {
                title: title.to_string(),
                installed: false,
                error: Some("0x80070643".into()),
                time: now.clone().replace("T00", &format!("T0{n}")),
            });
        }
        w.updates = Ok(list);
    });
}

fn platform_clock(p: &mut Platform, on: bool) {
    winhealth(p, |w| {
        let mut b = w.boot_options.clone().unwrap_or_default();
        b.use_platform_clock = Some(on);
        w.boot_options = Ok(b);
    });
}

fn gaming(p: &mut Platform, f: impl FnOnce(&mut crate::probe::gaming::GamingReadings)) {
    if let Some(g) = p.gaming.as_mut() {
        f(g);
    }
}

/// Today at midnight UTC, ISO 8601 ("2026-12-18T00:00:00Z").
fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let days = (secs / 86_400) as i64;
    // Civil from days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T00:00:00Z")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn staged_readings_replace_only_what_is_listed() {
        let mut p = Platform { trim: Ok(true), ..Default::default() };
        let stage = serde_json::json!({ "microcode": 0x129, "trim": false, "cpu_power": { "boost_mode": 0 } });
        assert!(apply(&mut p, &stage).is_empty());
        assert_eq!(p.microcode, Ok(0x129));
        assert_eq!(p.trim, Ok(false));
        assert_eq!(p.power.as_ref().unwrap().boost_mode, Some(0));
        assert!(p.topology.is_err() && p.pcie.is_err() && p.events.is_err());
    }

    fn with_real_winhealth() -> Platform {
        use crate::probe::winhealth::{PendingRestart, WinHealth};
        Platform {
            winhealth: Some(WinHealth {
                pending_restart: Ok(PendingRestart { component_servicing: true, ..Default::default() }),
                service_failures: Ok(Vec::new()),
                updates: Ok(Vec::new()),
                system_protection: Ok(Default::default()),
                priority_separation: Ok(Some(38)),
                system_responsiveness: Ok(Some(10)),
                global_timer_resolution: Ok(Some(1)),
                fast_send_datagram: Ok(Some(1500)),
                network_throttling: Ok(Some(0xFFFF_FFFF)),
                network_throttling_by_warden: false,
                disabled_services: Ok(vec!["SysMain"]),
                restore_events: Ok(Vec::new()),
                restore_points: Err("needs admin".into()),
                checks: Default::default(),
                read_at: 0,
                boot_options: Err("needs admin".into()),
                update_hold: Ok(Default::default()),
                uac: Ok(Default::default()),
                os_build: None,
                ipv6_disabled: Ok(None),
                system_path: Ok(None),
                hosts: Ok(Default::default()),
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_staged_pc_starts_from_neutral_windows_health() {
        let mut p = with_real_winhealth();
        assert!(apply(&mut p, &serde_json::json!({ "failed_update": "2026-12 Cumulative Update" })).is_empty());
        let w = p.winhealth.as_ref().unwrap();
        assert!(!w.pending_restart.as_ref().unwrap().any());
        assert_eq!(w.system_responsiveness, Ok(None));
        assert_eq!(w.priority_separation, Ok(None));
        assert_eq!(w.global_timer_resolution, Ok(None));
        assert_eq!(w.fast_send_datagram, Ok(None));
        assert_eq!(w.disabled_services, Ok(Vec::new()));
        // Staged keys still apply on top of the neutral start.
        assert_eq!(w.updates.as_ref().unwrap().len(), 3);
    }

    #[test]
    fn leftover_findings_can_be_staged() {
        let mut p = with_real_winhealth();
        assert_eq!(p.winhealth.as_ref().unwrap().network_throttling, Ok(Some(0xFFFF_FFFF)));
        let e = apply(
            &mut p,
            &serde_json::json!({
                "network_throttling": 4294967295u64,
                "updates_paused_until": "2038-01-01",
                "auto_update_policy_off": true,
                "uac": { "consent_admin": 0 },
            }),
        );
        assert!(e.is_empty(), "{e:?}");
        let w = p.winhealth.as_ref().unwrap();
        let keys: Vec<String> = crate::findings::windows::evaluate(w).into_iter().map(|f| f.key).collect();
        for k in ["win:network_throttling", "win:updates_paused", "win:auto_update_off", "win:uac_never_asks"] {
            assert!(keys.iter().any(|x| x == k), "{k} missing from {keys:?}");
        }
        assert_eq!(w.uac.as_ref().unwrap().enable_lua, Some(1), "unlisted UAC values keep Windows' default");
        assert!(!apply(&mut p, &serde_json::json!({ "uac": 5 })).is_empty(), "wrong kind reported");
    }

    #[test]
    fn path_hosts_and_ipv6_can_be_staged() {
        let mut p = with_real_winhealth();
        let e = apply(
            &mut p,
            &serde_json::json!({
                "network_throttling": 4294967295u64,
                "ipv6_disabled_components": 255,
                "hosts_blocks_microsoft": ["download.windowsupdate.com", "login.live.com"],
                "system_path": r"%SystemRoot%\System32\Wbem;C:\Python",
            }),
        );
        assert!(e.is_empty(), "{e:?}");
        let w = p.winhealth.as_ref().unwrap();
        let keys: Vec<String> = crate::findings::windows::evaluate(w).into_iter().map(|f| f.key).collect();
        for k in ["win:network_throttling", "win:ipv6_disabled", "win:hosts_microsoft", "win:system_path"] {
            assert!(keys.iter().any(|x| x == k), "{k} missing from {keys:?}");
        }
    }

    #[test]
    fn store_and_gaming_services_can_be_staged() {
        let mut p = Platform { gaming: Some(crate::probe::gaming::all_failed("x")), ..Default::default() };
        let e = apply(&mut p, &serde_json::json!({ "store_installed": false, "gaming_services_disabled": true }));
        assert!(e.is_empty(), "{e:?}");
        let g = &p.gaming.as_ref().unwrap().ps;
        assert_eq!(g.store_package, Ok(false));
        assert_eq!(g.gaming_services_package, Ok(true));
        assert_eq!(
            g.gaming_services,
            Ok(vec![("GamingServices", Some("Disabled".into())), ("GamingServicesNet", Some("Automatic".into()))])
        );
        assert!(!apply(&mut p, &serde_json::json!({ "store_installed": "no" })).is_empty(), "wrong kind reported");
    }

    #[test]
    fn winhealth_real_keeps_this_pcs_readings() {
        let mut p = with_real_winhealth();
        assert!(apply(&mut p, &serde_json::json!({ "winhealth": "real" })).is_empty());
        let w = p.winhealth.as_ref().unwrap();
        assert_eq!(w.system_responsiveness, Ok(Some(10)));
        assert_eq!(w.disabled_services, Ok(vec!["SysMain"]));
        assert!(w.pending_restart.as_ref().unwrap().any());
    }

    #[test]
    fn unknown_keys_and_wrong_kinds_are_reported() {
        let mut p = Platform::default();
        let e = apply(&mut p, &serde_json::json!({ "trim": "off", "nonsense": 1 }));
        assert_eq!(e.len(), 2, "{e:?}");
        assert_eq!(apply(&mut p, &serde_json::json!([1])).len(), 1);
    }

    #[test]
    fn the_date_is_iso() {
        let d = chrono_like_now();
        assert_eq!(d.len(), 20, "{d}");
        assert!(d.starts_with("20") && d.ends_with("T00:00:00Z"), "{d}");
    }
}
