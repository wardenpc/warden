//! Adversarial tests for the TCP and network offload corrections: PowerShell
//! missing or answering with nothing, output in unexpected shapes, power
//! lost part-way through, values of unexpected registry types, and the
//! adapter disappearing. In-memory fakes only: nothing on this PC is read
//! or changed.

use super::*;
use crate::hw::{NicFacts, NicProp};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// TCP settings
// ---------------------------------------------------------------------------

fn tpl(name: &str, at: &str, cc: &str, ecn: &str) -> TcpTemplate {
    TcpTemplate { name: name.into(), autotuning: at.into(), congestion: cc.into(), ecn: ecn.into() }
}

/// A tweak pack's leftovers: auto-tuning off, ECN on, CTCP on both templates.
fn tweaked() -> Vec<TcpTemplate> {
    vec![tpl("Internet", "Disabled", "CTCP", "Enabled"), tpl("InternetCustom", "Disabled", "CTCP", "Enabled")]
}

/// netsh and the TCP settings read in memory. `ops_left`: sets that succeed
/// before every later one fails (power lost). `read_fails`: the WMI read
/// failing or refusing. `read_empty`: it ran but reported nothing.
struct Tcp {
    t: Vec<TcpTemplate>,
    ops_left: Option<usize>,
    read_fails: bool,
    read_empty: bool,
    sets: usize,
}

impl Tcp {
    fn new(t: Vec<TcpTemplate>) -> Tcp {
        Tcp { t, ops_left: None, read_fails: false, read_empty: false, sets: 0 }
    }
}

impl TcpIo for Tcp {
    fn read(&mut self) -> Result<Vec<TcpTemplate>, String> {
        if self.read_fails {
            return Err("powershell.exe: The system cannot find the file specified. (os error 2)".into());
        }
        Ok(if self.read_empty { Vec::new() } else { self.t.clone() })
    }
    fn set(&mut self, field: &TcpField, value: &str) -> Result<(), String> {
        if let Some(n) = &mut self.ops_left {
            if *n == 0 {
                return Err("netsh failed: The device is not ready.".into());
            }
            *n -= 1;
        }
        tcp_args(field, value)?;
        self.sets += 1;
        for x in &mut self.t {
            match field {
                TcpField::AutoTuning if x.name == "Internet" => x.autotuning = value.into(),
                TcpField::Ecn if x.name == "Internet" => x.ecn = value.into(),
                TcpField::Congestion(n) if x.name.eq_ignore_ascii_case(n) => x.congestion = value.into(),
                _ => {}
            }
        }
        Ok(())
    }
}

/// PowerShell can't be started, or ran and printed nothing: status is
/// Unknown, Apply changes nothing and saves nothing.
#[test]
fn tcp_with_powershell_missing_or_silent_changes_nothing() {
    for (fails, empty) in [(true, false), (false, true)] {
        let mut io = Tcp { read_fails: fails, read_empty: empty, ..Tcp::new(tweaked()) };
        assert_eq!(tcp_status(&mut io), crate::tweaks::Status::Unknown);
        let mut b = Backup::default();
        let mut saves = 0;
        assert!(tcp_apply(&mut io, &mut b, |_| {
            saves += 1;
            Ok(())
        })
        .is_err());
        assert_eq!((saves, io.sets), (0, 0));
        assert!(b.extras.is_empty());
    }
}

/// Bug found by this suite: a Revert while Get-NetTCPSetting reports
/// nothing (its errors are silenced, so an empty answer looks like
/// success) read every template as "gone", dropped the record and reported
/// success, losing the originals for good. The record must stay.
#[test]
fn tcp_revert_keeps_the_record_when_windows_reports_nothing() {
    let mut io = Tcp::new(tweaked());
    let mut b = Backup::default();
    tcp_apply(&mut io, &mut b, |_| Ok(())).unwrap();
    let rec = tcp_record(&b).unwrap();
    io.read_empty = true;
    let mut saves = 0;
    let e = tcp_revert(&mut io, &mut b, |_| {
        saves += 1;
        Ok(())
    })
    .unwrap_err();
    assert!(e.contains("try again"), "{e}");
    assert_eq!(saves, 0);
    assert_eq!(tcp_record(&b), Some(rec), "the originals are kept");
    // Windows answers again: the revert finishes exactly.
    io.read_empty = false;
    tcp_revert(&mut io, &mut b, |_| Ok(())).unwrap();
    assert_eq!(io.t, tweaked());
    assert!(tcp_record(&b).is_none());
}

/// Power lost after any number of netsh calls: the record is saved before
/// the first one, and a later Revert puts back exactly the tweak pack's
/// values (Warden's are Windows' defaults).
#[test]
fn tcp_power_lost_after_any_number_of_sets_is_reverted_exactly() {
    for n in 0..=5usize {
        let mut io = Tcp { ops_left: Some(n), ..Tcp::new(tweaked()) };
        let mut b = Backup::default();
        let mut saved_before_first_set = None;
        let r = tcp_apply(&mut io, &mut b, |b| {
            saved_before_first_set.get_or_insert(tcp_record(b).is_some());
            Ok(())
        });
        assert_eq!(saved_before_first_set, Some(true), "{n}");
        let changed = io.t != tweaked();
        if r.is_err() && !changed {
            assert!(tcp_record(&b).is_none(), "{n}: nothing changed, nothing kept");
            continue;
        }
        if changed {
            assert!(tcp_record(&b).is_some(), "{n}: record kept while anything differs");
        }
        io.ops_left = None;
        if tcp_record(&b).is_some() {
            let _ = tcp_revert(&mut io, &mut b, |_| Ok(()));
        }
        assert_eq!(io.t, tweaked(), "{n}: exactly as before");
    }
}

/// Garbled or partial PowerShell output: lines that don't have all four
/// fields are ignored, values outside netsh's fixed lists stop the change.
#[test]
fn tcp_output_in_odd_shapes() {
    assert!(parse_tcp("").is_empty());
    assert!(parse_tcp("Internet|Normal|CUBIC").is_empty(), "a field missing");
    assert!(parse_tcp("Internet|Normal|CUBIC|Disabled|extra").is_empty(), "a field too many");
    assert!(parse_tcp("Internet||CUBIC|Disabled").is_empty(), "an empty field");
    assert!(parse_tcp("Der Begriff \"Get-NetTCPSetting\" wurde nicht erkannt").is_empty(), "German error text");
    let t = parse_tcp("\u{FEFF}\r\n  Internet | Normal | CUBIC | Disabled  \r\n\r\n");
    assert_eq!(t.len(), 1, "{t:?}");
    // A value Warden couldn't give back to netsh: refused before anything.
    let odd = vec![tpl("Internet", "Normal", "CUBIC", "Disabled"), tpl("InternetCustom", "Normal", "BBR3", "Disabled")];
    assert!(tcp_plan(&odd).unwrap_err().contains("BBR3"));
    assert_eq!(tcp_status(&mut Tcp::new(odd)), crate::tweaks::Status::Unsupported);
    // netsh is never handed anything outside its lists, even from a record.
    assert!(tcp_args(&TcpField::Congestion("Internet\" & calc".into()), "CUBIC").is_err());
    assert!(tcp_args(&TcpField::AutoTuning, "normal; del *").is_err());
}

/// An edited record (values netsh can't take): Revert refuses and keeps it.
#[test]
fn an_edited_tcp_record_is_refused_and_kept() {
    let mut b = Backup::default();
    let rec = TcpRecord {
        changes: vec![TcpChange { field: TcpField::AutoTuning, original: "evil".into(), written: "Normal".into() }],
    };
    b.extras.insert(extra_key(TCP_DEFAULTS), serde_json::to_string(&rec).unwrap());
    let mut io = Tcp::new(tweaked());
    assert!(tcp_revert(&mut io, &mut b, |_| panic!("never saved")).unwrap_err().contains("edited"));
    assert_eq!(io.sets, 0);
    assert_eq!(tcp_record(&b), Some(rec));
    // A record that isn't even JSON reads as no record: nothing is touched.
    b.extras.insert(extra_key(TCP_DEFAULTS), "{not json".into());
    assert!(tcp_revert(&mut io, &mut b, |_| panic!("never saved")).is_err());
    assert_eq!(io.sets, 0);
}

// ---------------------------------------------------------------------------
// Network offloads
// ---------------------------------------------------------------------------

const GUID: &str = "{0A1B2C3D-0000-4000-8000-00000000ABCD}";
const TCP4: &str = "*TCPChecksumOffloadIPv4";
const LSO4: &str = "*LsoV2IPv4";

fn class_path() -> String {
    format!(r"{}\0007", crate::hw::NET_CLASS)
}

fn prop(k: &str, value: &str, default: &str) -> NicProp {
    NicProp {
        keyword: k.into(),
        label: None,
        value: Some(value.into()),
        default: Some(default.into()),
        options: vec![("0".into(), "Off".into()), (default.into(), "On".into())],
    }
}

/// One wired adapter with two offloads switched off by a tweak pack.
struct Nic {
    facts: Option<NicFacts>,
    adapter_error: Option<String>,
    values: HashMap<String, RegValue>,
    instance: Option<String>,
    ops_left: Option<usize>,
    odd_type: Option<&'static str>,
    writes: usize,
}

impl Nic {
    fn new(tcp4: RegValue, lso4: RegValue) -> Nic {
        let facts = NicFacts {
            guid: GUID.into(),
            description: "Realtek PCIe 2.5GbE Family Controller".into(),
            class_path: class_path(),
            wireless: false,
            props: vec![prop(TCP4, "0", "3"), prop(LSO4, "0", "1")],
            pnp_capabilities: None,
            driver_version: None,
        };
        Nic {
            facts: Some(facts),
            adapter_error: None,
            values: HashMap::from([(TCP4.to_string(), tcp4), (LSO4.to_string(), lso4)]),
            instance: Some(GUID.into()),
            ops_left: None,
            odd_type: None,
            writes: 0,
        }
    }
}

impl OffloadIo for Nic {
    fn internet_adapter(&mut self) -> Result<Option<NicFacts>, String> {
        match &self.adapter_error {
            Some(e) => Err(e.clone()),
            None => Ok(self.facts.clone()),
        }
    }
    fn instance_id(&mut self, _: &str) -> Result<Option<String>, String> {
        Ok(self.instance.clone())
    }
    fn read(&mut self, _: &str, keyword: &str) -> Result<Option<RegValue>, String> {
        if self.odd_type == Some(keyword) {
            return Err(format!("{keyword}: unexpected value type REG_BINARY; not modifying"));
        }
        Ok(self.values.get(keyword).cloned())
    }
    fn write(&mut self, _: &str, keyword: &str, value: &RegValue) -> Result<(), String> {
        if let Some(n) = &mut self.ops_left {
            if *n == 0 {
                return Err("The device is not ready. (os error 21)".into());
            }
            *n -= 1;
        }
        self.writes += 1;
        self.values.insert(keyword.into(), value.clone());
        Ok(())
    }
    fn restart(&mut self, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn game_running(&mut self) -> Option<String> {
        None
    }
}

/// The adapter query fails (PowerShell or WMI missing), finds no wired
/// adapter (Wi-Fi only, a VPN in front, no network at all): nothing changed
/// or saved.
#[test]
fn offloads_without_a_readable_wired_adapter_change_nothing() {
    let mut io = Nic::new(RegValue::Sz("0".into()), RegValue::Dword(0));
    io.adapter_error = Some("powershell.exe: The system cannot find the file specified.".into());
    let mut b = Backup::default();
    assert!(offloads_apply(&mut io, &mut b, |_| panic!("never saved")).is_err());
    io.adapter_error = None;
    io.facts = None;
    assert!(offloads_apply(&mut io, &mut b, |_| panic!("never saved")).unwrap().is_none());
    assert_eq!(io.writes, 0);
    assert!(b.extras.is_empty());
}

/// A driver key holding a value Warden can't restore exactly (binary, or a
/// value that is no longer "0" when read again): nothing is changed.
#[test]
fn offloads_with_unexpected_values_change_nothing() {
    let mut io = Nic::new(RegValue::Sz("0".into()), RegValue::Dword(0));
    io.odd_type = Some(LSO4);
    let mut b = Backup::default();
    assert!(offloads_apply(&mut io, &mut b, |_| panic!("never saved")).is_err());
    let mut io = Nic::new(RegValue::Sz("1".into()), RegValue::Dword(0));
    assert!(offloads_apply(&mut io, &mut b, |_| panic!("never saved")).unwrap_err().contains("changed while"));
    let mut io = Nic::new(RegValue::Sz("0".into()), RegValue::Dword(0));
    io.facts.as_mut().unwrap().class_path = r"SYSTEM\CurrentControlSet\Services\Tcpip".into();
    assert!(offloads_apply(&mut io, &mut b, |_| panic!("never saved")).is_err(), "not an adapter key");
    assert_eq!(io.writes, 0);
}

/// Power lost after 0 or 1 writes (roll-back fails too): the record holds
/// the exact originals, text and number types and padding included, and a
/// later Revert restores them byte for byte.
#[test]
fn offloads_power_lost_part_way_are_reverted_exactly() {
    for n in 0..=1usize {
        let start = [(TCP4, RegValue::Sz(" 0 ".into())), (LSO4, RegValue::Dword(0))];
        let mut io = Nic::new(start[0].1.clone(), start[1].1.clone());
        io.ops_left = Some(n);
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, |_| Ok(())).unwrap_err();
        let changed = io.values.get(TCP4) != Some(&start[0].1);
        if !changed {
            assert!(e.contains("put back as they were"), "{n}: {e}");
            assert!(offload_record(&b).is_none());
            continue;
        }
        assert!(e.contains("Revert will try again"), "{n}: {e}");
        let rec = offload_record(&b).expect("record kept");
        assert_eq!(rec.changes[0].original, RegValue::Sz(" 0 ".into()));
        io.ops_left = None;
        offloads_revert(&mut io, &mut b, |_| Ok(())).unwrap();
        for (k, v) in &start {
            assert_eq!(io.values.get(*k), Some(v), "{n}: {k}");
        }
        assert!(offload_record(&b).is_none());
    }
}

/// The adapter was removed, or its driver key now belongs to another one
/// (a driver reinstall): Revert forgets the record and writes nothing into
/// another adapter's key.
#[test]
fn offloads_revert_never_writes_into_another_adapters_key() {
    let mut io = Nic::new(RegValue::Sz("0".into()), RegValue::Dword(0));
    let mut b = Backup::default();
    offloads_apply(&mut io, &mut b, |_| Ok(())).unwrap();
    let writes = io.writes;
    io.instance = Some("{FFFFFFFF-0000-4000-8000-00000000FFFF}".into());
    offloads_revert(&mut io, &mut b, |_| Ok(())).unwrap();
    assert_eq!(io.writes, writes, "nothing written into the other adapter's key");
    assert!(offload_record(&b).is_none());
}
