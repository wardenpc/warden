//! Driver version history and rollback availability (v0.6, phase 5).
//!
//! History: each time Warden reads drivers it notes the version of every
//! graphics, network, audio and chipset driver in `driver-history.json`
//! (local only). A new version gets a new entry, so Warden can say which
//! version came before and when it changed.
//!
//! Rollback: `pnputil /enum-drivers /class <class> /format xml` (read-only,
//! no admin; XML tags don't depend on the display language) lists driver
//! packages still in the driver store. An older package from the same
//! provider means Device Manager may be able to roll back. Warden never
//! rolls back or removes packages itself. Older Windows builds without
//! `/format xml` simply give no rollback information.

use serde::{Deserialize, Serialize};

use crate::drivers::{Assessment, Component};

const KEEP_PER_DEVICE: usize = 20;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    /// Component and device name ("Gpu|AMD Radeon RX 9070 XT").
    pub device: String,
    pub version: String,
    #[serde(default)]
    pub provider: Option<String>,
    /// Unix seconds when Warden first saw this version.
    pub first_seen: u64,
    /// Unix seconds when Warden last saw this version (0 in files from before this field).
    #[serde(default)]
    pub last_seen: u64,
    /// The most devices of this name seen with this version set (0 in files
    /// from before this field).
    #[serde(default)]
    pub devices: usize,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct History {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub entries: Vec<Seen>,
}

/// A version change Warden noticed.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    pub device: String,
    pub from: String,
    pub to: String,
}

pub fn device_key(c: Component, device: &str) -> String {
    format!("{c:?}|{device}")
}

fn tracked(c: Component) -> bool {
    matches!(c, Component::Gpu | Component::Network | Component::Audio | Component::Chipset)
}

/// Several devices can share one name (two "AMD GPIO Controller"s on
/// different driver versions). Their versions are kept as one set, joined in
/// version order, so seeing both on every read is not a change.
pub fn joined(versions: &[String]) -> String {
    let mut v: Vec<&String> = versions.iter().collect();
    v.sort_by(|a, b| cmp_version(a, b));
    v.dedup();
    v.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" + ")
}

/// Pure: every version of the joined set `a` is also in the joined set `b`.
fn within(a: &str, b: &str) -> bool {
    a.split(" + ").all(|x| b.split(" + ").any(|y| x == y))
}

/// Pure: repair files written before same-name devices were joined. Entries of
/// one device written in the same read become one set; consecutive equal sets
/// become one entry (they were never real changes).
pub fn normalize(h: &mut History) {
    let mut out: Vec<Seen> = Vec::with_capacity(h.entries.len());
    let mut raw: Vec<Vec<String>> = Vec::with_capacity(h.entries.len());
    for e in std::mem::take(&mut h.entries) {
        // Same device, same read: part of one set.
        if let Some(i) = out.iter().rposition(|o| o.device == e.device) {
            if out[i].first_seen == e.first_seen {
                raw[i].push(e.version.clone());
                out[i].version = joined(&raw[i]);
                out[i].last_seen = out[i].last_seen.max(e.last_seen);
                continue;
            }
        }
        raw.push(vec![e.version.clone()]);
        out.push(e);
    }
    let mut kept: Vec<Seen> = Vec::with_capacity(out.len());
    for e in out {
        if let Some(i) = kept.iter().rposition(|k| k.device == e.device) {
            if kept[i].version == e.version {
                kept[i].last_seen = kept[i].last_seen.max(e.last_seen).max(e.first_seen);
                continue;
            }
        }
        kept.push(e);
    }
    h.entries = kept;
}

/// Pure: add today's versions; returns the changes since the last read.
pub fn merge(h: &mut History, items: &[Assessment], now: u64) -> Vec<Change> {
    // One version set per device name, in first-seen order.
    let mut today: Vec<(String, String, Vec<String>, Option<String>)> = Vec::new();
    for a in items.iter().filter(|a| tracked(a.component)) {
        let Some(v) = a.installed_version.clone() else { continue };
        let key = device_key(a.component, &a.device);
        match today.iter_mut().find(|t| t.0 == key) {
            Some(t) => t.2.push(v),
            None => today.push((key, a.device.clone(), vec![v], a.provider.clone())),
        }
    }
    let mut changes = Vec::new();
    for (key, device, versions, provider) in today {
        let v = joined(&versions);
        let n = versions.len();
        let last = h.entries.iter().rev().find(|e| e.device == key).cloned();
        match last {
            // The same, or one of several same-name devices is unplugged: not a change.
            Some(l) if l.version == v || (n < l.devices && within(&v, &l.version)) => {
                if let Some(e) = h.entries.iter_mut().rev().find(|e| e.device == key) {
                    e.last_seen = now;
                    e.devices = e.devices.max(n);
                }
            }
            // Another device of this name was plugged in: not a change either.
            Some(l) if l.devices > 0 && n > l.devices && within(&l.version, &v) => {
                if let Some(e) = h.entries.iter_mut().rev().find(|e| e.device == key) {
                    e.version = v;
                    e.last_seen = now;
                    e.devices = n;
                }
            }
            other => {
                if let Some(l) = other {
                    changes.push(Change { device: device.clone(), from: l.version, to: v.clone() });
                }
                h.entries.push(Seen {
                    device: key.clone(),
                    version: v,
                    provider,
                    first_seen: now,
                    last_seen: now,
                    devices: n,
                });
                let kept = h.entries.iter().filter(|e| e.device == key).count();
                if kept > KEEP_PER_DEVICE {
                    if let Some(i) = h.entries.iter().position(|e| e.device == key) {
                        h.entries.remove(i);
                    }
                }
            }
        }
    }
    changes
}

/// Pure: the version before the current one, with when the current one was first seen.
pub fn previous<'a>(h: &'a History, key: &str) -> Option<(&'a Seen, &'a Seen)> {
    let mine: Vec<&Seen> = h.entries.iter().filter(|e| e.device == key).collect();
    let n = mine.len();
    (n >= 2).then(|| (mine[n - 2], mine[n - 1]))
}

/// A recorded version change with the window it happened in: after Warden last
/// saw the old version and no later than it first saw the new one.
#[derive(Clone, Debug, PartialEq)]
pub struct Recorded {
    /// "Graphics driver: AMD Radeon RX 9070 XT".
    pub label: String,
    pub from: String,
    pub to: String,
    pub after: u64,
    pub by: u64,
}

/// Pure: every version change in the history, oldest first.
pub fn recorded_changes(h: &History) -> Vec<Recorded> {
    let mut out = Vec::new();
    let mut last: std::collections::HashMap<&str, &Seen> = Default::default();
    for e in &h.entries {
        if let Some(prev) = last.insert(&e.device, e) {
            let (kind, name) = e.device.split_once('|').unwrap_or(("", &e.device));
            let what = match kind {
                "Gpu" => "Graphics driver",
                "Network" => "Network driver",
                "Audio" => "Audio driver",
                "Chipset" => "Chipset driver",
                _ => "Driver",
            };
            out.push(Recorded {
                label: format!("{what}: {name}"),
                from: prev.version.clone(),
                to: e.version.clone(),
                // Older files have no last_seen: the change is then only known
                // to be after the old version was first seen.
                after: prev.last_seen.max(prev.first_seen),
                by: e.first_seen,
            });
        }
    }
    out
}

/// Pure: the latest version of each device of one component ("Gpu"), as
/// "name: version". Only the devices of its newest read: a graphics card that
/// was taken out isn't part of the PC any more.
pub fn latest(h: &History, component: &str) -> Vec<String> {
    let prefix = format!("{component}|");
    let mut seen: Vec<(&str, &str)> = Vec::new();
    // Older files have no last_seen: 0 then, so every device counts.
    let newest = h.entries.iter().filter(|e| e.device.starts_with(&prefix)).map(|e| e.last_seen).max().unwrap_or(0);
    for e in h.entries.iter().rev().filter(|e| e.last_seen == newest) {
        if let Some(name) = e.device.strip_prefix(&prefix) {
            if !seen.iter().any(|(n, _)| *n == name) {
                seen.push((name, &e.version));
            }
        }
    }
    seen.sort();
    seen.into_iter().map(|(n, v)| format!("{n}: {v}")).collect()
}

fn path() -> std::path::PathBuf {
    crate::util::data_dir().join("driver-history.json")
}

pub fn load() -> History {
    load_state().0
}

/// The history, and whether it may be saved over. A damaged file loads as
/// empty after a copy of it was kept (`driver-history.corrupt-*.json`). A
/// file that exists but couldn't be read (locked, access denied, too large)
/// also loads as empty, but must never be replaced: it holds the versions
/// seen so far.
fn load_state() -> (History, bool) {
    use crate::backup::Lenient;
    let (mut h, writable) = match crate::backup::read_lenient::<History>(&path()) {
        Lenient::Parsed(h) => (h, true),
        Lenient::Missing | Lenient::Damaged { .. } => (History::default(), true),
        Lenient::Unreadable => (History::default(), false),
    };
    normalize(&mut h);
    (h, writable)
}

/// Refused, leaving the file as it is, when it exists but couldn't be read,
/// or is damaged and no copy of it could be kept.
fn save(h: &History) -> Result<(), String> {
    let p = path();
    crate::backup::may_replace_lenient::<History>(&p, "driver history")?;
    let json = serde_json::to_string_pretty(h).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(&p, json.as_bytes()).map_err(|e| e.to_string())
}

/// Note today's versions in the history and save it (when it may be saved).
fn record_versions(items: &[Assessment], now: u64) -> History {
    let (mut h, writable) = load_state();
    merge(&mut h, items, now);
    if writable {
        let _ = save(&h);
    }
    h
}

// ---------------------------------------------------------------------------
// Driver store
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct Package {
    pub published: String,
    pub provider: String,
    pub date: String,
    pub version: String,
}

fn tag<'a>(block: &'a str, name: &str) -> Option<&'a str> {
    let open = format!("<{name}>");
    let start = block.find(&open)? + open.len();
    let end = block[start..].find(&format!("</{name}>"))? + start;
    Some(block[start..end].trim())
}

/// Pure: packages from `pnputil /enum-drivers /format xml`.
pub fn parse_store(xml: &str) -> Vec<Package> {
    xml.split("<Driver DriverName=\"")
        .skip(1)
        .filter_map(|block| {
            let published = block.split('"').next()?.to_string();
            let provider = crate::probe::events::unescape(tag(block, "ProviderName")?);
            let dv = tag(block, "DriverVersion")?;
            let (date, version) = dv.split_once(' ').unwrap_or(("", dv));
            Some(Package { published, provider, date: date.to_string(), version: version.trim().to_string() })
        })
        .collect()
}

/// Pure: compare dotted versions numerically ("32.0.31035.1003").
pub fn cmp_version(a: &str, b: &str) -> std::cmp::Ordering {
    let p = |s: &str| s.split('.').map(|x| x.trim().parse::<u64>().unwrap_or(0)).collect::<Vec<_>>();
    p(a).cmp(&p(b))
}

/// Pure: the newest package from the same provider that is older than what's installed.
pub fn rollback_target<'a>(store: &'a [Package], provider: &str, installed: &str) -> Option<&'a Package> {
    store
        .iter()
        .filter(|p| p.provider.eq_ignore_ascii_case(provider.trim()))
        .filter(|p| cmp_version(&p.version, installed) == std::cmp::Ordering::Less)
        .max_by(|a, b| cmp_version(&a.version, &b.version))
}

/// Pure: the rollback line for `items[i]`. None when another device of its
/// class has a driver from the same provider: an older package could be that
/// device's (Wi-Fi and Ethernet both from Intel).
fn rollback_note(items: &[Assessment], i: usize, store: &[Package]) -> Option<String> {
    let a = &items[i];
    let provider = a.provider.as_deref()?.trim();
    let same = |b: &&Assessment| {
        b.component == a.component && b.provider.as_deref().is_some_and(|p| p.trim().eq_ignore_ascii_case(provider))
    };
    if items.iter().filter(same).count() > 1 {
        return None;
    }
    let p = rollback_target(store, provider, a.installed_version.as_deref()?)?;
    Some(format!(
        "An older package ({}, {}) is still in the driver store, so Device Manager's Roll Back Driver may \
         be available. Warden never rolls back drivers itself.",
        p.version, p.date
    ))
}

fn store_class(c: Component) -> Option<&'static str> {
    match c {
        Component::Gpu => Some("Display"),
        Component::Network => Some("Net"),
        Component::Audio => Some("Media"),
        _ => None,
    }
}

fn read_store(class: &str) -> Option<Vec<Package>> {
    let out = crate::util::run_hidden("pnputil", &["/enum-drivers", "/class", class, "/format", "xml"]).ok()?;
    out.contains("<PnpUtil").then(|| parse_store(&out))
}

/// Record today's versions and add history and rollback lines to the
/// assessments (worker thread). Never fails: missing information is simply
/// not mentioned.
pub fn annotate(items: &mut [Assessment]) {
    let now = crate::util::now();
    let h = record_versions(items, now);
    let mut stores: std::collections::HashMap<&'static str, Option<Vec<Package>>> = Default::default();
    for i in 0..items.len() {
        let a = &mut items[i];
        if let Some((prev, cur)) = previous(&h, &device_key(a.component, &a.device)) {
            a.reasoning.push(format!(
                "Before {} (first seen {}), Warden saw version {}.",
                cur.version,
                crate::civil::local_stamp(cur.first_seen),
                prev.version
            ));
        }
        let (Some(class), Some(_), Some(_)) = (store_class(a.component), &a.installed_version, &a.provider) else {
            continue;
        };
        let store = stores.entry(class).or_insert_with(|| read_store(class));
        if let Some(note) = store.as_ref().and_then(|s| rollback_note(items, i, s)) {
            items[i].reasoning.push(note);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::DriverStatus;

    fn a(c: Component, device: &str, v: &str) -> Assessment {
        Assessment {
            key: format!("k|{device}|{v}"),
            component: c,
            device: device.into(),
            status: DriverStatus::NoActionNeeded,
            installed_version: Some(v.into()),
            provider: Some("Advanced Micro Devices, Inc.".into()),
            reasoning: vec![],
            source: None,
            advice: None,
            disabled: false,
        }
    }

    #[test]
    fn history_notes_changes_only() {
        let mut h = History::default();
        assert!(merge(&mut h, &[a(Component::Gpu, "RX 9070 XT", "32.0.1")], 100).is_empty(), "first read");
        assert!(merge(&mut h, &[a(Component::Gpu, "RX 9070 XT", "32.0.1")], 200).is_empty(), "unchanged");
        let c = merge(&mut h, &[a(Component::Gpu, "RX 9070 XT", "32.0.2"), a(Component::Other, "x", "1")], 300);
        assert_eq!(c, vec![Change { device: "RX 9070 XT".into(), from: "32.0.1".into(), to: "32.0.2".into() }]);
        assert_eq!(h.entries.len(), 2, "Other devices aren't tracked");
        let (prev, cur) = previous(&h, &device_key(Component::Gpu, "RX 9070 XT")).unwrap();
        assert_eq!((prev.version.as_str(), cur.version.as_str(), cur.first_seen), ("32.0.1", "32.0.2", 300));
        assert_eq!(prev.last_seen, 200, "unchanged reads move last_seen");
        assert_eq!(latest(&h, "Gpu"), vec!["RX 9070 XT: 32.0.2".to_string()]);
        // A card that was taken out is no longer listed.
        let mut swapped = h.clone();
        let old = Seen { device: "Gpu|RTX 3080".into(), last_seen: 1, ..swapped.entries[0].clone() };
        swapped.entries.insert(0, old);
        assert_eq!(latest(&swapped, "Gpu"), vec!["RX 9070 XT: 32.0.2".to_string()]);
        assert!(latest(&h, "Audio").is_empty());
        assert_eq!(
            recorded_changes(&h),
            vec![Recorded {
                label: "Graphics driver: RX 9070 XT".into(),
                from: "32.0.1".into(),
                to: "32.0.2".into(),
                after: 200,
                by: 300,
            }]
        );
        for i in 0..30 {
            merge(&mut h, &[a(Component::Gpu, "RX 9070 XT", &format!("33.0.{i}"))], 400 + i);
        }
        assert_eq!(h.entries.len(), KEEP_PER_DEVICE);
    }

    #[test]
    fn same_name_devices_are_one_set_not_a_change() {
        let gpio = |v: &str| a(Component::Chipset, "AMD GPIO Controller", v);
        let mut h = History::default();
        for t in [100, 200, 300] {
            assert!(merge(&mut h, &[gpio("3.0.3.0"), gpio("2.2.0.136")], t).is_empty(), "read at {t}");
        }
        assert_eq!(h.entries.len(), 1);
        assert_eq!(h.entries[0].version, "2.2.0.136 + 3.0.3.0");
        assert!(recorded_changes(&h).is_empty());
        // One of them really updated.
        let c = merge(&mut h, &[gpio("3.0.4.0"), gpio("2.2.0.136")], 400);
        assert_eq!(c[0].from, "2.2.0.136 + 3.0.3.0");
        assert_eq!(c[0].to, "2.2.0.136 + 3.0.4.0");
    }

    #[test]
    fn unplugging_one_of_two_same_name_devices_is_not_a_change() {
        let dac = |v: &str| a(Component::Audio, "USB Audio Device", v);
        let mut h = History::default();
        merge(&mut h, &[dac("1.0")], 100);
        // A second one plugged in, unplugged, and back.
        for (t, items) in
            [(200, vec![dac("1.0"), dac("2.0")]), (300, vec![dac("2.0")]), (400, vec![dac("1.0"), dac("2.0")])]
        {
            assert!(merge(&mut h, &items, t).is_empty(), "read at {t}");
        }
        assert!(recorded_changes(&h).is_empty(), "{:?}", h.entries);
        assert_eq!((h.entries[0].version.as_str(), h.entries[0].last_seen), ("1.0 + 2.0", 400));
        // Real updates still count, also when the new set holds or lies within the old one.
        assert_eq!(merge(&mut h, &[dac("2.0"), dac("2.0")], 500).len(), 1, "the 1.0 one updated to 2.0");
        assert_eq!(merge(&mut h, &[dac("2.0"), dac("3.0")], 600).len(), 1, "one of two updated");
        assert_eq!(merge(&mut h, &[dac("4.0")], 700).len(), 1, "one unplugged, the other updated");
        // A file from before the device count still loads.
        let old = r#"{"device":"Audio|x","version":"1","first_seen":1,"last_seen":2}"#;
        assert_eq!(serde_json::from_str::<Seen>(old).unwrap().devices, 0);
    }

    #[test]
    fn old_files_with_alternating_entries_are_repaired() {
        let s = |v: &str, t: u64| Seen {
            device: "Chipset|AMD GPIO Controller".into(),
            version: v.into(),
            provider: None,
            first_seen: t,
            last_seen: t,
            devices: 0,
        };
        let gpu = |v: &str, t: u64, l: u64| Seen {
            device: "Gpu|RX".into(),
            version: v.into(),
            provider: None,
            first_seen: t,
            last_seen: l,
            devices: 0,
        };
        let mut h = History {
            version: 0,
            entries: vec![
                gpu("32.0.1", 50, 90),
                s("3.0.3.0", 100),
                s("2.2.0.136", 100),
                s("3.0.3.0", 200),
                s("2.2.0.136", 200),
                gpu("32.0.2", 250, 300),
                s("3.0.3.0", 300),
                s("2.2.0.136", 300),
            ],
        };
        normalize(&mut h);
        let gpio: Vec<&Seen> = h.entries.iter().filter(|e| e.device.starts_with("Chipset")).collect();
        assert_eq!(gpio.len(), 1);
        assert_eq!(
            (gpio[0].version.as_str(), gpio[0].first_seen, gpio[0].last_seen),
            ("2.2.0.136 + 3.0.3.0", 100, 300)
        );
        let r = recorded_changes(&h);
        assert_eq!(r.len(), 1, "only the real graphics driver change: {r:?}");
        assert_eq!((r[0].from.as_str(), r[0].to.as_str()), ("32.0.1", "32.0.2"));
        // Idempotent.
        let before = h.entries.clone();
        normalize(&mut h);
        assert_eq!(h.entries, before);
    }

    const XML: &str = r#"<?xml version="1.0" encoding="utf-8"?>
<PnpUtil Version="10.0.26200" Command="/enum-drivers /class Display /format xml">
    <Driver DriverName="oem7.inf">
        <OriginalName>u0202643.inf</OriginalName>
        <ProviderName>Advanced Micro Devices, Inc.</ProviderName>
        <DriverVersion>07/24/2026 32.0.31035.1003</DriverVersion>
    </Driver>
    <Driver DriverName="oem3.inf">
        <ProviderName>Advanced Micro Devices, Inc.</ProviderName>
        <DriverVersion>03/02/2026 32.0.21001.9</DriverVersion>
    </Driver>
    <Driver DriverName="oem9.inf">
        <ProviderName>Intel Corporation</ProviderName>
        <DriverVersion>01/01/2025 31.0.1.1</DriverVersion>
    </Driver>
</PnpUtil>"#;

    #[test]
    fn store_parse_and_rollback() {
        let s = parse_store(XML);
        assert_eq!(s.len(), 3);
        assert_eq!(
            s[0],
            Package {
                published: "oem7.inf".into(),
                provider: "Advanced Micro Devices, Inc.".into(),
                date: "07/24/2026".into(),
                version: "32.0.31035.1003".into(),
            }
        );
        let r = rollback_target(&s, "Advanced Micro Devices, Inc.", "32.0.31035.1003").unwrap();
        assert_eq!(r.published, "oem3.inf");
        assert!(rollback_target(&s, "Advanced Micro Devices, Inc.", "32.0.21001.9").is_none(), "nothing older");
        assert!(rollback_target(&s, "NVIDIA", "1.0").is_none(), "other providers don't count");
        assert_eq!(cmp_version("32.0.9.1", "32.0.10.0"), std::cmp::Ordering::Less, "numeric, not text");
    }

    /// A provider name is decoded once: "&amp;lt;" is the text "&lt;", not "<".
    #[test]
    fn provider_names_are_decoded_once() {
        let name = |xml: &str| parse_store(&XML.replacen("Advanced Micro Devices, Inc.", xml, 1))[0].provider.clone();
        assert_eq!(name("Smith &amp; Sons"), "Smith & Sons");
        assert_eq!(name("A &lt;B&gt;"), "A <B>");
        assert_eq!(name("A &amp;lt;B"), "A &lt;B");
    }

    /// Wi-Fi and Ethernet from one maker: the older package may be the other
    /// one's driver, so nothing is said.
    #[test]
    fn no_rollback_line_when_two_devices_share_a_provider() {
        let net = |device: &str, v: &str, provider: &str| Assessment {
            provider: Some(provider.into()),
            ..a(Component::Network, device, v)
        };
        let store = [Package {
            published: "oem5.inf".into(),
            provider: "Intel".into(),
            date: "01/02/2025".into(),
            version: "2.1.4.3".into(),
        }];
        let wifi = net("Intel Wi-Fi 7", "23.60.1.2", "Intel");
        let two = [wifi.clone(), net("Intel Ethernet I226-V", "2.1.4.3", "intel ")];
        assert_eq!(rollback_note(&two, 0, &store), None);
        let other = [wifi, net("Realtek Gaming GbE", "10.68.1.1", "Realtek")];
        assert!(rollback_note(&other, 0, &store).unwrap().contains("(2.1.4.3, 01/02/2025)"));
        assert_eq!(rollback_note(&other, 1, &store), None);
    }

    #[test]
    fn reads_this_pcs_store() {
        // Read-only listing.
        let s = read_store("Display");
        println!("{s:?}");
    }

    fn corrupt_copies(dir: &std::path::Path) -> Vec<Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("driver-history.corrupt-"))
            .map(|e| std::fs::read(e.path()).unwrap())
            .collect()
    }

    /// A damaged driver history is copied aside, byte for byte, before the
    /// next read of the drivers replaces it (before, it was replaced with no
    /// copy).
    #[test]
    fn damaged_driver_history_is_kept_before_it_is_replaced() {
        let d = crate::util::scratch_data_dir("dh-damaged");
        std::fs::create_dir_all(&d.0).unwrap();
        let damaged: [&[u8]; 3] = [b"{\"version\":1,\"entries\":[{\"device\":", b"{\"entries\":7}", &[0xFF, b'{', 0]];
        for bytes in damaged {
            std::fs::write(path(), bytes).unwrap();
            assert!(load().entries.is_empty());
            let h = record_versions(&[a(Component::Gpu, "RX 9070 XT", "32.0.1")], 100);
            assert_eq!(h.entries.len(), 1);
            assert_eq!(load().entries.len(), 1, "the new history was saved");
        }
        let kept = corrupt_copies(&d.0);
        assert_eq!(kept.len(), damaged.len(), "one copy of each");
        for b in damaged {
            assert!(kept.iter().any(|k| k == b), "{b:?} kept exactly");
        }
        // Readable history is added to, never copied aside.
        record_versions(&[a(Component::Gpu, "RX 9070 XT", "32.0.2")], 200);
        assert_eq!(load().entries.len(), 2);
        assert_eq!(corrupt_copies(&d.0).len(), damaged.len());
    }

    /// Driver history that exists but can't be read (locked by another
    /// program, too large) is never replaced by a fresh one.
    #[test]
    fn unreadable_driver_history_is_never_replaced() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = crate::util::scratch_data_dir("dh-unreadable");
        std::fs::create_dir_all(&d.0).unwrap();
        record_versions(&[a(Component::Gpu, "RX 9070 XT", "32.0.1")], 100);
        let before = std::fs::read(path()).unwrap();

        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(path()).unwrap();
        let (_, writable) = load_state();
        assert!(!writable);
        record_versions(&[a(Component::Gpu, "RX 9070 XT", "32.0.2")], 200);
        let e = save(&History::default()).unwrap_err();
        assert!(e.contains("couldn't read") && e.contains("left as it is"), "{e}");
        drop(held);
        assert_eq!(std::fs::read(path()).unwrap(), before, "untouched");
        assert_eq!(load().entries[0].version, "32.0.1");

        let f = std::fs::File::create(path()).unwrap();
        f.set_len(crate::safe_fs::MAX_DATA_FILE_BYTES + 1).unwrap();
        drop(f);
        record_versions(&[a(Component::Gpu, "RX 9070 XT", "32.0.2")], 300);
        assert!(save(&History::default()).is_err());
        assert_eq!(std::fs::metadata(path()).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1, "untouched");
        assert!(corrupt_copies(&d.0).is_empty(), "unreadable isn't damaged");
    }
}
