//! Admin round-trip test (run manually, elevated):
//!
//! ```text
//! cargo test admin_roundtrip -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Every admin feature goes change -> verify -> undo -> verify it is back to
//! the original, through Warden's normal code (backups + History). Settings
//! that were already applied by Warden are reverted first and then re-applied,
//! so the PC ends in the state it started in. Results go to
//! `admin-test-log.txt` in the project folder (or `WARDEN_ROUNDTRIP_LOG`),
//! written after every step, ending with one `ITEM|...` line per feature.
//!
//! The release gate runs it in Windows Sandbox (`tests/sandbox/release-gate.ps1`,
//! see docs/release-gate.md). There, and only there (`sandbox_run`), it also
//! covers the corrections and adapter settings: it first creates the problem
//! each one answers (TRIM off, no page file, offloads off...), runs the round
//! trip, checks the problem is back exactly after the undo, then puts the
//! Sandbox's own values back. On any other PC those items are skipped.

use crate::backup::{self, RegValue};
use crate::corrections;
use crate::net_dns;
use crate::priority::{self, GamePriority};
use crate::tweaks::{self, Status};
use crate::util;
use std::collections::BTreeMap;
use std::path::PathBuf;

const TEST_EXE: &str = "warden-test-game.exe";

/// One feature's result in the summary.
struct Item {
    name: String,
    checks: usize,
    fails: usize,
    skipped: Option<String>,
}

struct Log {
    path: PathBuf,
    lines: Vec<String>,
    failures: usize,
    items: Vec<Item>,
}

impl Log {
    fn new() -> Self {
        let path = std::env::var_os("WARDEN_ROUNDTRIP_LOG")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("admin-test-log.txt"));
        Log { path, lines: Vec::new(), failures: 0, items: Vec::new() }
    }
    fn line(&mut self, s: impl Into<String>) {
        let s = s.into();
        println!("{s}");
        self.lines.push(s);
        let _ = std::fs::write(&self.path, self.lines.join("\r\n") + "\r\n");
    }
    /// Start the next feature: its checks are counted under `name`.
    fn begin(&mut self, name: impl Into<String>) {
        let name = name.into();
        self.line(format!("\n== {name} =="));
        self.items.push(Item { name, checks: 0, fails: 0, skipped: None });
    }
    /// The current feature can't be tested here (says why).
    fn skip(&mut self, why: impl Into<String>) {
        let why = why.into();
        self.line(format!("  SKIPPED: {why}"));
        if let Some(i) = self.items.last_mut() {
            i.skipped = Some(why);
        }
    }
    fn check(&mut self, ok: bool, what: &str, detail: impl std::fmt::Display) {
        if self.items.is_empty() {
            self.items.push(Item { name: "setup".into(), checks: 0, fails: 0, skipped: None });
        }
        if let Some(i) = self.items.last_mut() {
            i.checks += 1;
            if !ok {
                i.fails += 1;
            }
        }
        if !ok {
            self.failures += 1;
        }
        self.line(format!("  [{}] {what}{}", if ok { "PASS" } else { "FAIL" }, fmt_detail(detail)));
    }
    /// One `ITEM|PASS|FAIL|SKIP|name|detail` line per feature. A feature with
    /// no checks and no reason to skip counts as failed.
    fn summary(&mut self) {
        let rows: Vec<String> = self
            .items
            .iter()
            .map(|i| match (&i.skipped, i.fails, i.checks) {
                (_, f, n) if f > 0 => format!("ITEM|FAIL|{}|{f} of {n} checks failed", i.name),
                (Some(why), _, _) => format!("ITEM|SKIP|{}|{why}", i.name),
                (None, _, 0) => format!("ITEM|FAIL|{}|no checks ran", i.name),
                (None, _, n) => format!("ITEM|PASS|{}|{n} checks", i.name),
            })
            .collect();
        self.failures += rows.iter().filter(|r| r.ends_with("|no checks ran")).count();
        self.line("\nSUMMARY");
        for r in rows {
            self.line(r);
        }
    }
}

fn fmt_detail(d: impl std::fmt::Display) -> String {
    let s = d.to_string();
    if s.is_empty() {
        s
    } else {
        format!(" -- {s}")
    }
}

fn show(v: &[(String, Option<RegValue>)]) -> String {
    v.iter()
        .map(|(k, v)| format!("{} = {}", k.rsplit('\\').next().unwrap_or(k), backup::describe_value(v.as_ref())))
        .collect::<Vec<_>>()
        .join("; ")
}

/// The release gate's run inside Windows Sandbox (`tests/sandbox/roundtrip.ps1`
/// sets `WARDEN_SBX_ROUNDTRIP=1`). Sandbox always signs in as
/// WDAGUtilityAccount with its own profile; the variable alone is not enough.
/// Only then does this test create problems for the corrections to fix.
fn sandbox_run() -> bool {
    std::env::var("USERNAME").is_ok_and(|u| u == "WDAGUtilityAccount")
        && std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir()
        && std::env::var("WARDEN_SBX_ROUNDTRIP").is_ok_and(|v| v == "1")
}

const SANDBOX_ONLY: &str = "Windows Sandbox only (tests/sandbox/release-gate.ps1); nothing was changed";

/// Registry tweak: change -> verify -> undo -> verify raw values match the start.
fn registry_tweak(log: &mut Log, id: &str) {
    log.begin(id);
    registry_roundtrip(log, id);
}

fn registry_roundtrip(log: &mut Log, id: &str) {
    if let Some(why) = tweaks::unavailable_reason(id) {
        return log.skip(format!("not available here: {why}"));
    }
    let start = match tweaks::raw_values(id) {
        Ok(v) => v,
        Err(e) => return log.check(false, "read starting values", e),
    };
    let start_status = tweaks::status(id);
    let backed = tweaks::has_backup(id);
    log.line(format!("  start: {start_status:?}, Warden backup: {backed}; {}", show(&start)));

    match (start_status, backed) {
        (Status::Applied, false) => {
            // Already set before Warden: nothing to undo. Revert must refuse.
            let r = tweaks::revert(id);
            log.check(r.is_err(), "revert refused (Warden didn't make this change)", r.err().unwrap_or_default());
            let after = tweaks::raw_values(id).unwrap_or_default();
            log.check(after == start, "values untouched", show(&after));
        }
        (Status::Applied, true) => {
            // Applied by Warden earlier: undo first, then re-apply.
            let r = tweaks::revert(id);
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let mid = tweaks::status(id);
            // Game Mode originals can mean On (nothing stored is Windows' default).
            log.check(
                mid != Status::Applied || id == "game_mode",
                "status after revert is not Applied",
                format!("{mid:?}"),
            );
            log.line(format!("  original values restored: {}", show(&tweaks::raw_values(id).unwrap_or_default())));
            let r = tweaks::apply(id);
            log.check(r.is_ok(), "re-apply", r.err().unwrap_or_default());
            log.check(
                tweaks::status(id) == Status::Applied,
                "status Applied again",
                format!("{:?}", tweaks::status(id)),
            );
            let end = tweaks::raw_values(id).unwrap_or_default();
            log.check(end == start, "values match the start", show(&end));
            log.check(tweaks::has_backup(id), "backup kept for later undo", "");
        }
        (Status::Unknown, _) => log.check(false, "status readable", "Unknown"),
        (Status::Unsupported, false) => log.skip("no hardware here supports it (status Unsupported)"),
        _ => {
            let r = tweaks::apply(id);
            log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
            log.check(tweaks::status(id) == Status::Applied, "status Applied", format!("{:?}", tweaks::status(id)));
            log.check(tweaks::has_backup(id), "backup recorded", "");
            let r = tweaks::revert(id);
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let end = tweaks::raw_values(id).unwrap_or_default();
            log.check(end == start, "values back to the start", show(&end));
            log.check(
                tweaks::status(id) == start_status,
                "status back to the start",
                format!("{:?}", tweaks::status(id)),
            );
            log.check(!tweaks::has_backup(id), "backup cleared", "");
        }
    }
}

/// A registry value the Sandbox run sets before a round trip.
struct Seed {
    root: &'static str,
    path: String,
    name: &'static str,
    value: RegValue,
}

fn seed(root: &'static str, path: &str, name: &'static str, value: RegValue) -> Seed {
    Seed { root, path: path.to_string(), name, value }
}

fn read_seeds(seeds: &[Seed]) -> Result<Vec<Option<RegValue>>, String> {
    seeds.iter().map(|s| backup::read_value_exact(s.root, &s.path, s.name)).collect()
}

fn describe_all(v: &[Option<RegValue>]) -> String {
    v.iter().map(|v| backup::describe_value(v.as_ref())).collect::<Vec<_>>().join("; ")
}

/// Sandbox only: write `seeds` (the problem a correction answers, or a value
/// that makes a tweak applicable), run `body`, check every seeded value and
/// its type is exactly back afterwards, then put back the Sandbox's own values.
fn seeded(log: &mut Log, seeds: &[Seed], body: impl FnOnce(&mut Log)) {
    let originals = match read_seeds(seeds) {
        Ok(v) => v,
        Err(e) => return log.check(false, "harness: read the Sandbox's values", e),
    };
    let errs: Vec<String> =
        seeds.iter().filter_map(|s| backup::write_value(s.root, &s.path, s.name, &s.value).err()).collect();
    log.check(errs.is_empty(), "harness: problem set up", errs.join("; "));
    let before = read_seeds(seeds).unwrap_or_default();
    log.line(format!("  set up: {} (Sandbox had {})", describe_all(&before), describe_all(&originals)));
    body(log);
    let after = read_seeds(seeds).unwrap_or_default();
    log.check(after == before, "every value and its type exactly as before Warden", describe_all(&after));
    let errs: Vec<String> = seeds
        .iter()
        .zip(&originals)
        .filter_map(|(s, o)| {
            match o {
                Some(v) => backup::write_value(s.root, &s.path, s.name, v),
                None => backup::delete_value(s.root, &s.path, s.name),
            }
            .err()
        })
        .collect();
    let back = read_seeds(seeds).unwrap_or_default();
    log.check(errs.is_empty() && back == originals, "harness: Sandbox values put back", errs.join("; "));
}

/// Registry corrections: create the problem, round trip, put the Sandbox back.
fn registry_correction(log: &mut Log, id: &str, seeds: &[Seed]) {
    registry_seeded(log, id, id, seeds);
}

/// Sandbox only: a registry change from a state where it isn't applied
/// (`seeds`), round trip, put the Sandbox back. `label` names the item.
fn registry_seeded(log: &mut Log, label: &str, id: &str, seeds: &[Seed]) {
    log.begin(label);
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    if tweaks::has_backup(id) {
        return log.skip("a Warden backup already exists");
    }
    seeded(log, seeds, |log| {
        log.check(tweaks::status(id) == Status::NotApplied, "problem detected", format!("{:?}", tweaks::status(id)));
        registry_roundtrip(log, id);
    });
}

/// Adapter driver tweaks (RSS, EEE, interrupt moderation): on the first
/// adapter whose driver offers both Warden's value and the other one, set
/// the other one, then round trip. Skipped when no adapter offers them.
fn nic_tweak(log: &mut Log, id: &str, keyword: &'static str, target: &str) {
    log.begin(id);
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    let other = if target == "1" { "0" } else { "1" };
    let nics = match crate::hw::read_nics() {
        Ok(n) => n,
        Err(e) => return log.check(false, "read network adapters", e),
    };
    let found = nics.iter().find_map(|n| {
        let p = n.prop(keyword)?;
        (p.offers(target) && p.offers(other)).then(|| (n.description.clone(), n.class_path.clone()))
    });
    let Some((name, class_path)) = found else {
        let names: Vec<_> = nics.iter().map(|n| n.description.as_str()).collect();
        return log.skip(format!("no adapter here offers {keyword} (adapters: {})", names.join(", ")));
    };
    log.line(format!("  adapter: {name}"));
    seeded(log, &[seed("HKLM", &class_path, keyword, RegValue::Sz(other.into()))], |log| {
        registry_roundtrip(log, id);
    });
}

fn power_plan(log: &mut Log) {
    log.begin("power_plan");
    let start = tweaks::active_plan();
    let start_status = tweaks::status("power_plan");
    let backed = tweaks::has_backup("power_plan");
    log.line(format!("  start: {start_status:?}, Warden backup: {backed}, active plan {start:?}"));
    match (start_status, backed) {
        (Status::Applied, true) => {
            let r = tweaks::revert("power_plan");
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let mid = tweaks::active_plan();
            log.check(mid.is_ok() && mid != start, "previous plan re-activated", format!("{mid:?}"));
            let r = tweaks::apply("power_plan");
            log.check(r.is_ok(), "re-apply", r.err().unwrap_or_default());
            log.check(tweaks::status("power_plan") == Status::Applied, "status Applied again", "");
            log.line(format!("  active plan now {:?} (a fresh copy of Ultimate Performance)", tweaks::active_plan()));
        }
        (Status::Applied, false) => {
            let r = tweaks::revert("power_plan");
            log.check(r.is_err(), "revert refused (Warden didn't change the plan)", r.err().unwrap_or_default());
            log.check(tweaks::active_plan() == start, "plan untouched", "");
        }
        (Status::Unknown, _) => log.check(false, "status readable", "Unknown"),
        _ => {
            let r = tweaks::apply("power_plan");
            log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
            log.check(tweaks::status("power_plan") == Status::Applied, "status Applied", "");
            let r = tweaks::revert("power_plan");
            log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
            let end = tweaks::active_plan();
            log.check(end == start, "original plan active again", format!("{end:?}"));
        }
    }
}

/// Power plan values the corrections change: (id, subgroup, setting, a
/// value that is the problem). GUIDs as `powercfg /q` shows them.
const POWER_VALUES: [(&str, &str, &str, u32); 4] = [
    (corrections::BOOST, SUB_PROCESSOR, "be337238-0d82-4146-a960-4f3749d470c7", 0),
    (corrections::MAX_STATE, SUB_PROCESSOR, "bc5038f7-23e0-4960-96da-33abaf5935ec", 80),
    (corrections::EPP, SUB_PROCESSOR, "36687f9e-e3a5-4dbf-b1dc-15eb381c6863", 100),
    // Wireless Adapter Settings > Power Saving Mode: 3 = Maximum Power Saving.
    (corrections::WIFI_POWER, "19cbb8fa-5279-450e-9fac-8a3d5fedd0c1", "12bbebe6-58d6-4636-95bb-3217ef867c1a", 3),
];
const SUB_PROCESSOR: &str = "54533251-82be-4824-96c1-47b60b740d00";

fn power_guid(s: &str) -> windows_sys::core::GUID {
    corrections::guid_from_str(s).expect("valid GUID constant")
}

fn set_power(scheme: &str, sub: &str, setting: &str, v: u32) -> Result<String, String> {
    util::run_hidden("powercfg", &["-setacvalueindex", scheme, sub, setting, &v.to_string()])
}

/// The power corrections against a SCRATCH copy of the Balanced plan,
/// never the active one: Warden's code runs through a power store that
/// reports the scratch plan as active and never activates anything. The
/// backup is in memory only. The scratch plan is deleted at the end.
fn power_corrections(log: &mut Log) {
    use corrections::{PowerIo, WinPower};
    use windows_sys::core::GUID;
    log.begin("power corrections (scratch plan)");
    let active_before = tweaks::active_plan();
    let out = match util::run_hidden("powercfg", &["-duplicatescheme", "381b4222-f694-41f0-9685-ff5bb260df2e"]) {
        Ok(o) => o,
        Err(e) => return log.check(false, "scratch plan created", e),
    };
    let Some(scratch) = out
        .split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|w| w.len() == 36)
        .and_then(corrections::guid_from_str)
    else {
        return log.check(false, "scratch plan created", out);
    };
    let scratch_s = corrections::guid_to_string(&scratch);
    log.line(format!("  scratch plan {scratch_s}"));

    struct Scratch(GUID);
    impl PowerIo for Scratch {
        fn plan_exists(&mut self, s: &GUID) -> Result<bool, String> {
            WinPower.plan_exists(s)
        }
        fn active(&mut self) -> Result<GUID, String> {
            Ok(self.0)
        }
        fn read(&mut self, s: &GUID, a: &GUID, b: &GUID) -> Result<u32, String> {
            WinPower.read(s, a, b)
        }
        fn default_value(&mut self, p: &GUID, a: &GUID, b: &GUID) -> Result<u32, String> {
            WinPower.default_value(p, a, b)
        }
        fn write(&mut self, s: &GUID, a: &GUID, b: &GUID, v: u32) -> Result<(), String> {
            WinPower.write(s, a, b, v)
        }
        fn activate(&mut self, _: &GUID) -> Result<(), String> {
            Ok(()) // never activates anything
        }
    }
    let mut io = Scratch(scratch);
    for (id, sub, setting, bad) in POWER_VALUES {
        if WinPower.read(&scratch, &power_guid(sub), &power_guid(setting)).is_err() {
            log.line(format!("  {id}: this plan has no such setting here, not tested"));
            continue;
        }
        log.check(set_power(&scratch_s, sub, setting, bad).is_ok(), &format!("{id}: scratch value set to {bad}"), "");
        log.check(corrections::status(&mut io, id) == Status::NotApplied, &format!("{id}: problem detected"), "");
        let mut b = backup::Backup::default();
        let r = corrections::apply(&mut io, &mut b, id, |_| Ok(()));
        log.check(matches!(r, Ok(Some(_))), &format!("{id}: apply"), format!("{r:?}"));
        log.check(corrections::status(&mut io, id) == Status::Applied, &format!("{id}: read back corrected"), "");
        let r = corrections::revert(&mut io, &mut b, id, |_| Ok(()));
        log.check(r.is_ok(), &format!("{id}: revert"), r.err().unwrap_or_default());
        log.check(corrections::status(&mut io, id) == Status::NotApplied, &format!("{id}: original value back"), "");
    }
    let r = util::run_hidden("powercfg", &["-delete", &scratch_s]);
    log.check(r.is_ok(), "scratch plan deleted", r.err().unwrap_or_default());
    log.check(tweaks::active_plan() == active_before, "active plan never changed", "");
}

/// Sandbox only: the same corrections on the ACTIVE plan, through
/// `tweaks::apply` and `tweaks::revert` with the real backup file, as the
/// window and the administrator helper run them. Wi-Fi power is judged with
/// the power value's own status: the Sandbox has no Wi-Fi adapter, so its
/// catalogue status is Unsupported there (the hardware gate is not tested).
fn power_corrections_active(log: &mut Log) {
    use corrections::{PowerIo, WinPower};
    for (id, sub, setting, bad) in POWER_VALUES {
        log.begin(format!("{id} (active plan)"));
        if !sandbox_run() {
            log.skip(SANDBOX_ONLY);
            continue;
        }
        if tweaks::has_backup(id) {
            log.skip("a Warden backup already exists");
            continue;
        }
        let Ok(active) = WinPower.active() else {
            log.check(false, "active plan readable", "");
            continue;
        };
        let active_s = corrections::guid_to_string(&active);
        let read = || WinPower.read(&active, &power_guid(sub), &power_guid(setting));
        let original = match read() {
            Ok(v) => v,
            Err(e) => {
                log.skip(format!("the active plan has no such setting here ({e})"));
                continue;
            }
        };
        let r = set_power(&active_s, sub, setting, bad);
        log.check(r.is_ok() && read() == Ok(bad), &format!("harness: problem set up ({bad})"), format!("{:?}", read()));
        let st = |id| corrections::status(&mut WinPower, id);
        log.check(st(id) == Status::NotApplied, "problem detected", format!("{:?}", st(id)));
        let r = tweaks::apply(id);
        log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
        log.check(st(id) == Status::Applied, "status Applied", format!("{:?} (value {:?})", st(id), read()));
        log.check(tweaks::has_backup(id), "backup recorded", "");
        let r = tweaks::revert(id);
        log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
        log.check(read() == Ok(bad), "value exactly as before Warden", format!("{:?}", read()));
        log.check(!tweaks::has_backup(id), "backup cleared", "");
        let r = set_power(&active_s, sub, setting, original);
        log.check(r.is_ok() && read() == Ok(original), "harness: Sandbox value put back", format!("{:?}", read()));
    }
}

/// Sandbox only: no page file (what "No paging file" writes), corrected to
/// automatic, undone. Takes effect only after a restart, which never happens.
fn pagefile(log: &mut Log) {
    use corrections::{MultiIo, WinPagingFiles};
    let id = corrections::PAGEFILE;
    log.begin(id);
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    if tweaks::has_backup(id) {
        return log.skip("a Warden backup already exists");
    }
    let mut io = WinPagingFiles;
    let original = match io.read() {
        Ok(v) => v,
        Err(e) => return log.check(false, "harness: read PagingFiles", e),
    };
    let r = io.write(&[String::new()]);
    log.check(r.is_ok(), "harness: page file turned off", r.err().unwrap_or_default());
    let before = io.read();
    log.line(format!("  set up: {before:?} (Sandbox had {original:?})"));
    log.check(tweaks::status(id) == Status::NotApplied, "problem detected", format!("{:?}", tweaks::status(id)));
    let r = tweaks::apply(id);
    log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
    let now = io.read();
    log.check(
        now == Ok(Some(vec![corrections::PAGEFILE_DEFAULT.to_string()])),
        "automatic page file written",
        format!("{now:?}"),
    );
    log.check(tweaks::status(id) == Status::Applied, "status Applied", format!("{:?}", tweaks::status(id)));
    log.check(tweaks::has_backup(id), "backup recorded", "");
    let r = tweaks::revert(id);
    log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
    let after = io.read();
    log.check(after == before, "value exactly as before Warden", format!("{after:?}"));
    log.check(!tweaks::has_backup(id), "backup cleared", "");
    let r = match &original {
        Some(v) => io.write(v),
        None => io.delete(),
    };
    log.check(
        r.is_ok() && io.read() == Ok(original.clone()),
        "harness: Sandbox value put back",
        format!("{:?}", io.read()),
    );
}

/// Sandbox only: TCP auto-tuning restricted, ECN on and BBR2 on the
/// Internet template (as tweak guides do), corrected, undone.
fn tcp_defaults(log: &mut Log) {
    use corrections::{TcpField, TcpIo, WinTcp};
    let id = corrections::TCP_DEFAULTS;
    log.begin(id);
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    if tweaks::has_backup(id) {
        return log.skip("a Warden backup already exists");
    }
    let mut io = WinTcp;
    let start = match io.read() {
        Ok(t) => t,
        Err(e) => return log.check(false, "harness: read TCP settings", e),
    };
    log.line(format!("  Sandbox had {start:?}"));
    let Some(internet) = start.iter().find(|t| t.name.eq_ignore_ascii_case("Internet")).cloned() else {
        return log.check(false, "harness: Internet TCP template reported", format!("{start:?}"));
    };
    let changes = [
        (TcpField::AutoTuning, "Restricted", internet.autotuning.clone()),
        (TcpField::Ecn, "Enabled", internet.ecn.clone()),
        (TcpField::Congestion("Internet".into()), "BBR2", internet.congestion.clone()),
    ];
    let mut set = Vec::new();
    for (f, v, orig) in &changes {
        match io.set(f, v) {
            Ok(_) => set.push((f.clone(), orig.clone())),
            // BBR2 isn't offered on every Windows build.
            Err(e) => log.line(format!("  harness: couldn't set {f:?} to {v} ({e}); not part of this run")),
        }
    }
    log.check(set.len() >= 2, "harness: problem set up", format!("{} of 3 settings changed", set.len()));
    let before = io.read();
    log.line(format!("  set up: {before:?}"));
    log.check(
        corrections::tcp_status(&mut io) == Status::NotApplied,
        "problem detected",
        format!("{:?}", corrections::tcp_status(&mut io)),
    );
    let r = tweaks::apply(id);
    log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
    log.check(tweaks::status(id) == Status::Applied, "status Applied", format!("{:?}", io.read()));
    log.check(tweaks::has_backup(id), "backup recorded", "");
    let r = tweaks::revert(id);
    log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
    let after = io.read();
    log.check(after == before, "settings exactly as before Warden", format!("{after:?}"));
    log.check(!tweaks::has_backup(id), "backup cleared", "");
    let errs: Vec<String> = set.iter().filter_map(|(f, v)| io.set(f, v).err()).collect();
    let end = io.read();
    log.check(
        errs.is_empty() && end.as_ref() == Ok(&start),
        "harness: Sandbox settings put back",
        format!("{end:?} {errs:?}"),
    );
}

/// Sandbox only, last (it restarts the network adapter): checksum and
/// large-send offloads turned off on the Hyper-V adapter, two as text and
/// one as a number, corrected to the driver's defaults, undone.
fn nic_offloads(log: &mut Log) {
    use corrections::{OffloadIo, WinOffloads, STATIC_OFFLOADS};
    let id = corrections::OFFLOADS;
    log.begin(id);
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    if tweaks::has_backup(id) {
        return log.skip("a Warden backup already exists");
    }
    let mut io = WinOffloads;
    let nic = match wait_for_internet_adapter(90) {
        Some(n) => n,
        None => return log.check(false, "a wired adapter carries the internet connection", "none within 90 s"),
    };
    log.line(format!("  adapter: {} {}", nic.description, nic.guid));
    let on: Vec<(&'static str, String)> = STATIC_OFFLOADS
        .iter()
        .filter_map(|&k| {
            let p = nic.prop(k)?;
            let d = p.default.as_deref()?.trim().to_string();
            (matches!(d.as_str(), "1" | "2" | "3") && (p.options.is_empty() || p.offers("0"))).then_some((k, d))
        })
        .collect();
    if on.len() < 2 {
        return log.skip(format!("the adapter's driver has fewer than two offloads on by default ({on:?})"));
    }
    let picked: Vec<_> = on.iter().take(3).cloned().collect();
    let seeds: Vec<Seed> = picked
        .iter()
        .enumerate()
        .map(|(i, (k, _))| {
            let v = if i < 2 { RegValue::Sz("0".into()) } else { RegValue::Dword(0) };
            seed("HKLM", &nic.class_path, k, v)
        })
        .collect();
    let untouched: Vec<&str> =
        STATIC_OFFLOADS.iter().copied().filter(|k| !picked.iter().any(|(p, _)| p == k)).collect();
    let read_untouched = |io: &mut WinOffloads| -> Vec<Result<Option<RegValue>, String>> {
        untouched.iter().map(|k| io.read(&nic.class_path, k)).collect()
    };
    let others_start = read_untouched(&mut io);
    seeded(log, &seeds, |log| {
        log.check(tweaks::status(id) == Status::NotApplied, "problem detected", format!("{:?}", tweaks::status(id)));
        let r = tweaks::apply(id);
        log.check(r.is_ok(), "apply (restarts the adapter)", r.err().unwrap_or_default());
        for (s, (k, d)) in seeds.iter().zip(&picked) {
            let want = match &s.value {
                RegValue::Sz(_) => Some(RegValue::Sz(d.clone())),
                RegValue::Dword(_) => d.parse().ok().map(RegValue::Dword),
            };
            let now = io.read(&nic.class_path, k);
            log.check(
                now == Ok(want.clone()),
                &format!("{k} back to the driver default {d}, same type"),
                format!("{now:?}"),
            );
        }
        log.check(read_untouched(&mut io) == others_start, "the other offloads untouched", "");
        log.check(wait_for_internet_adapter(90).is_some(), "adapter back up after apply", "");
        log.check(tweaks::status(id) == Status::Applied, "status Applied", format!("{:?}", tweaks::status(id)));
        log.check(tweaks::has_backup(id), "backup recorded", "");
        let r = tweaks::revert(id);
        log.check(r.is_ok(), "revert (restarts the adapter)", r.err().unwrap_or_default());
        log.check(!tweaks::has_backup(id), "backup cleared", "");
    });
    // The driver reads the Sandbox's own values again.
    let script = format!(
        "Get-NetAdapter | Where-Object {{ $_.InterfaceGuid -eq '{}' }} | Restart-NetAdapter -Confirm:$false",
        nic.guid
    );
    let r = util::powershell_timeout(&script, std::time::Duration::from_secs(90));
    log.check(
        r.is_ok() && wait_for_internet_adapter(90).is_some(),
        "harness: adapter restarted with the Sandbox's values",
        r.err().unwrap_or_default(),
    );
}

fn wait_for_internet_adapter(secs: u64) -> Option<crate::hw::NicFacts> {
    use corrections::{OffloadIo, WinOffloads};
    let start = std::time::Instant::now();
    loop {
        if let Ok(Some(n)) = WinOffloads.internet_adapter() {
            return Some(n);
        }
        if start.elapsed().as_secs() >= secs {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_secs(2));
    }
}

/// Sandbox only: drift and Re-apply. Warden applies a change, "Windows
/// Update" then writes a third value, the drift check reports it, Re-apply
/// goes through the normal apply (`elevated::apply_tweak`, as the Drift
/// page does), and the undo still restores the value from BEFORE Warden's
/// first change, not the one Windows wrote.
fn drift_reapply(log: &mut Log) {
    const ID: &str = "network_throttling";
    const PATH: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
    const NAME: &str = "NetworkThrottlingIndex";
    log.begin("drift: Re-apply (network_throttling)");
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    if tweaks::has_backup(ID) || tweaks::status(ID) == Status::Applied {
        return log.skip("network_throttling is already applied here");
    }
    let start = backup::read_value_exact("HKLM", PATH, NAME);
    log.line(format!("  start: {start:?}"));
    let r = tweaks::apply(ID);
    log.check(r.is_ok(), "apply", r.err().unwrap_or_default());
    // Windows' default is 10; use another value if that's what was there.
    let windows = RegValue::Dword(if start == Ok(Some(RegValue::Dword(10))) { 20 } else { 10 });
    let r = backup::write_value("HKLM", PATH, NAME, &windows);
    log.check(r.is_ok(), &format!("harness: a later change writes {windows:?}"), r.err().unwrap_or_default());
    let observed: Vec<_> = crate::drift::observe().into_iter().map(|(id, s, _)| (id, s)).collect();
    let seen = observed.iter().find(|(i, _)| i == ID).map(|(_, s)| *s);
    log.check(seen.is_some_and(|s| s != Status::Applied), "drift check sees it no longer holds", format!("{seen:?}"));
    let (report, _) = crate::drift::evaluate(None, &crate::drift::read_env(), &observed, 0);
    log.check(report.items.iter().any(|d| d.id == ID), "reported as drifted", format!("{:?}", report.items));
    log.check(crate::drift::can_reapply(ID, &tweaks::all()), "offered for Re-apply", "");
    let r = crate::elevated::apply_tweak(ID);
    log.check(r.is_ok(), "Re-apply (normal apply path)", r.err().unwrap_or_default());
    log.check(tweaks::status(ID) == Status::Applied, "status Applied again", format!("{:?}", tweaks::status(ID)));
    let r = tweaks::revert(ID);
    log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
    let end = backup::read_value_exact("HKLM", PATH, NAME);
    log.check(end == start, "value from before Warden's first change restored", format!("{end:?}"));
    log.check(!tweaks::has_backup(ID), "backup cleared", "");
}

/// Sandbox only: per-app graphics preference for a program that doesn't
/// exist, set and undone (HKCU; the window does this without the helper).
fn gpu_preference(log: &mut Log) {
    const PATH: &str = r"C:\WardenRoundtrip\warden-test-game.exe";
    log.begin("gpu_pref (per-app graphics preference)");
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    let id = crate::gpu_pref::id_for(PATH);
    let read = || backup::read_value_exact("HKCU", crate::gpu_pref::KEY, PATH);
    if read() != Ok(None) || tweaks::has_backup(&id) {
        return log.skip("a preference for the test program already exists");
    }
    let r = crate::gpu_pref::apply(PATH);
    log.check(r.is_ok(), "set High performance", r.err().unwrap_or_default());
    log.check(
        matches!(read(), Ok(Some(RegValue::Sz(ref s))) if s.contains("GpuPreference=2")),
        "registry holds GpuPreference=2",
        format!("{:?}", read()),
    );
    log.check(tweaks::has_backup(&id), "backup recorded", "");
    let r = tweaks::revert(&id);
    log.check(r.is_ok(), "revert", r.err().unwrap_or_default());
    log.check(read() == Ok(None), "value gone again", format!("{:?}", read()));
    log.check(!tweaks::has_backup(&id), "backup cleared", "");
}

/// Sandbox only: an all-users (HKLM Run) startup entry disabled and
/// restored, as the Startup page and History's undo do.
fn startup_machine(log: &mut Log) {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_ALL_ACCESS};
    const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
    const APPROVED: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run";
    const NAME: &str = "WardenRoundtrip";
    log.begin("startup entry (all users)");
    if !sandbox_run() {
        return log.skip(SANDBOX_ONLY);
    }
    let hklm = winreg::RegKey::predef(HKEY_LOCAL_MACHINE);
    let approved = || -> Option<Vec<u8>> {
        hklm.open_subkey(APPROVED).ok().and_then(|k| k.get_raw_value(NAME).ok()).map(|v| v.bytes)
    };
    if backup::read_value_exact("HKLM", RUN, NAME) != Ok(None) {
        return log.skip("the test entry already exists");
    }
    let start = approved();
    let r = backup::write_value("HKLM", RUN, NAME, &RegValue::Sz(r"C:\Windows\System32\notepad.exe".into()));
    log.check(r.is_ok(), "harness: test entry created", r.err().unwrap_or_default());
    let id = format!("RunMachine|{NAME}");
    let r = crate::startup::set_enabled(&id, false);
    log.check(r.is_ok(), "disable", r.err().unwrap_or_default());
    let mid = approved();
    log.check(mid.as_ref().is_some_and(|b| b.first() != Some(&2)) && mid != start, "switched off", format!("{mid:?}"));
    let r = crate::startup::restore_original(&id);
    log.check(r.is_ok(), "undo", r.err().unwrap_or_default());
    let end = approved();
    log.check(end == start, "switch exactly as before", format!("{end:?}"));
    let _ = backup::delete_value("HKLM", RUN, NAME);
    if start.is_none() {
        if let Ok(k) = hklm.open_subkey_with_flags(APPROVED, KEY_ALL_ACCESS) {
            let _ = k.delete_value(NAME);
        }
    }
    log.check(
        backup::read_value_exact("HKLM", RUN, NAME) == Ok(None) && approved() == start,
        "harness: test entry removed",
        "",
    );
}

/// Configured (static) DNS servers per interface, from the registry; empty = automatic.
fn dns_snapshot() -> BTreeMap<String, Vec<String>> {
    use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
    use winreg::RegKey;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let mut out = BTreeMap::new();
    for fam in ["Tcpip", "Tcpip6"] {
        let Ok(root) = hklm.open_subkey_with_flags(
            format!(r"SYSTEM\CurrentControlSet\Services\{fam}\Parameters\Interfaces"),
            KEY_READ,
        ) else {
            continue;
        };
        for name in root.enum_keys().flatten() {
            let ns: String = root.open_subkey(&name).and_then(|k| k.get_value("NameServer")).unwrap_or_default();
            let mut list: Vec<String> = ns
                .split([',', ' ', ';'])
                .filter_map(|s| s.trim().parse::<std::net::IpAddr>().ok())
                .map(|ip| ip.to_string())
                .collect();
            list.sort();
            out.insert(format!("{fam}\\{name}"), list);
        }
    }
    out
}

fn dns(log: &mut Log) {
    log.begin("DNS switch + restore");
    if net_dns::has_dns_backup() {
        return log.skip("a Warden DNS backup already exists (restore it from DNS and latency first)");
    }
    let start = dns_snapshot();
    let start_live = net_dns::current_dns();
    log.line(format!("  start: in use {start_live:?}"));
    let v4 = vec!["1.1.1.1".to_string(), "1.0.0.1".to_string()];
    let v6 = vec!["2606:4700:4700::1111".to_string()];
    let r = net_dns::apply_dns(&v4, &v6);
    log.check(r.is_ok(), "switch to Cloudflare", r.as_ref().err().cloned().unwrap_or_default());
    let live = net_dns::current_dns();
    log.check(live.iter().any(|s| s == "1.1.1.1"), "Windows reports 1.1.1.1 in use", format!("{live:?}"));
    log.check(net_dns::has_dns_backup(), "backup of original DNS written", "");
    // A choice without IPv6 servers mustn't leave Cloudflare's IPv6 ones.
    let r = net_dns::apply_dns(&["8.26.56.26".to_string()], &[]);
    log.check(r.is_ok(), "switch to an IPv4-only choice", r.as_ref().err().cloned().unwrap_or_default());
    let left: Vec<_> = dns_snapshot().into_iter().filter(|(_, v)| v.contains(&v6[0])).collect();
    log.check(left.is_empty(), "no IPv6 server of the earlier choice left", format!("{left:?}"));
    let r = net_dns::restore_dns();
    log.check(r.is_ok(), "restore", r.as_ref().err().cloned().unwrap_or_default());
    let end = dns_snapshot();
    let changed: Vec<_> = end.iter().filter(|(k, v)| start.get(*k) != Some(*v)).collect();
    log.check(changed.is_empty(), "configured DNS identical to the start", format!("{changed:?}"));
    let end_live = net_dns::current_dns();
    log.check(
        sorted(&end_live) == sorted(&start_live),
        "servers in use identical to the start",
        format!("{end_live:?}"),
    );
    log.check(!net_dns::has_dns_backup(), "backup removed after restore", "");
}

fn sorted(v: &[String]) -> Vec<String> {
    let mut v = v.to_vec();
    v.sort();
    v
}

fn game_priority(log: &mut Log) {
    log.begin(format!("Game priority ({TEST_EXE})"));
    let key = priority::ownership::exe_key(TEST_EXE);
    let existed = backup::key_exists("HKLM", &key).unwrap_or(true);
    if existed {
        log.check(false, "test key must not exist beforehand", &key);
        return;
    }
    let r = priority::set_game_priority_by_name_for_test(TEST_EXE, GamePriority::High);
    log.check(r.is_ok(), "set High", r.as_ref().err().cloned().unwrap_or_default());
    let listed = priority::list_entries();
    log.check(
        listed.iter().any(|l| l.exe == TEST_EXE && l.priority() == Some(GamePriority::High)),
        "listed as High",
        format!("{listed:?}"),
    );
    let r = priority::set_game_priority_by_name_for_test(TEST_EXE, GamePriority::AboveNormal);
    log.check(r.is_ok(), "change to Above normal", r.as_ref().err().cloned().unwrap_or_default());
    let v = backup::read_value("HKLM", &format!(r"{key}\PerfOptions"), "CpuPriorityClass");
    log.check(matches!(v, Ok(Some(RegValue::Dword(6)))), "registry CpuPriorityClass = 6", format!("{v:?}"));
    let r = priority::remove_game_priority(TEST_EXE);
    log.check(r.is_ok(), "remove", r.as_ref().err().cloned().unwrap_or_default());
    let gone = !backup::key_exists("HKLM", &key).unwrap_or(true);
    log.check(gone, "registry key removed completely", &key);
    let blocked = priority::set_game_priority_by_name_for_test("lsass.exe", GamePriority::High);
    log.check(blocked.is_err(), "lsass.exe refused", blocked.err().unwrap_or_default());
}

/// Retired MMCSS: reproduce exactly what Warden 0.3 did (record originals
/// with the same backup code, write its five values), then check v0.4's
/// Revert restores the originals and clears the backup, and a repeat is safe.
/// Skipped when a real MMCSS backup exists, so a real earlier change is never
/// touched by this test.
fn retired_mmcss_restore(log: &mut Log) {
    log.begin("mmcss_games (retired): restore an earlier Warden's change");
    if tweaks::has_backup("mmcss_games") {
        return log.skip("a real MMCSS backup exists. Revert it from Optimize > Tweaks instead.");
    }
    let Some(writes) = tweaks::legacy_writes("mmcss_games") else {
        return log.check(false, "legacy targets known", "");
    };
    let start = match tweaks::raw_values_legacy("mmcss_games") {
        Ok(v) => v,
        Err(e) => return log.check(false, "read starting values", e),
    };
    let mut b = backup::Backup::load();
    let keys: Vec<(&str, &str, &str)> = writes.iter().map(|(r, p, n, _)| (*r, p.as_str(), *n)).collect();
    let rec = b.record_with("mmcss_games", &keys, backup::read_value_exact).and_then(|_| b.save());
    log.check(rec.is_ok(), "old-format backup recorded", rec.err().unwrap_or_default());
    let errs: Vec<String> = writes.iter().filter_map(|(r, p, n, v)| backup::write_value(r, p, n, v).err()).collect();
    log.check(errs.is_empty(), "retired tweak's values written", errs.join("; "));
    log.check(tweaks::status("mmcss_games") == Status::Applied, "status reads the old values as applied", "");
    let r = tweaks::revert("mmcss_games");
    log.check(r.is_ok(), "revert of the retired tweak", r.err().unwrap_or_default());
    let end = tweaks::raw_values_legacy("mmcss_games");
    log.check(end == Ok(start.clone()), "original values (and types) restored", format!("{end:?}"));
    log.check(!tweaks::has_backup("mmcss_games"), "backup cleared", "");
    let again = tweaks::revert("mmcss_games");
    log.check(
        tweaks::raw_values_legacy("mmcss_games") == Ok(start),
        "repeat revert changes nothing",
        again.err().unwrap_or_default(),
    );
}

/// Failed-apply cleanup against the real registry. DISPOSABLE SYSTEMS ONLY
/// (runs only with WARDEN_ROLLBACK_TEST=1): it denies this user SetValue on
/// the GameDVR key, so game_dvr_off's only write (HistoricalCaptureEnabled,
/// since 0.8) fails. Warden must report that nothing was changed, leave the
/// values as they were and keep no backup. Putting back values already
/// written when a later write fails is covered by the unit tests of
/// `write_all_or_roll_back` in tweaks.rs.
fn rollback_after_partial_failure(log: &mut Log) {
    log.begin("a failed apply changes nothing");
    if std::env::var("WARDEN_ROLLBACK_TEST").as_deref() != Ok("1") {
        return log.skip("set WARDEN_ROLLBACK_TEST=1 on a disposable system (e.g. Windows Sandbox)");
    }
    if tweaks::has_backup("game_dvr_off") {
        return log.skip("game_dvr_off already has a backup");
    }
    let key = r"HKCU:\Software\Microsoft\Windows\CurrentVersion\GameDVR";
    let acl = |op: &str| {
        util::powershell(&format!(
            "$ErrorActionPreference='Stop'; $k='{key}'; if(-not(Test-Path $k)){{New-Item $k -Force|Out-Null}}; $a=Get-Acl $k; \
             $r=New-Object Security.AccessControl.RegistryAccessRule([Security.Principal.WindowsIdentity]::GetCurrent().Name,'SetValue','Deny'); \
             $null=$a.{op}($r); Set-Acl $k $a"
        ))
    };
    let start = tweaks::raw_values("game_dvr_off").unwrap_or_default();
    let denied = acl("AddAccessRule");
    log.check(denied.is_ok(), "write to the GameDVR key denied", denied.err().unwrap_or_default());
    let r = tweaks::apply("game_dvr_off");
    let _ = acl("RemoveAccessRuleSpecific");
    let msg = r.as_ref().err().cloned().unwrap_or_default();
    log.check(r.is_err() && msg.contains("put back"), "apply fails and reports that nothing changed", &msg);
    let end = tweaks::raw_values("game_dvr_off").unwrap_or_default();
    log.check(end == start, "values exactly as before", show(&end));
    log.check(!tweaks::has_backup("game_dvr_off"), "no backup left behind", "");
}

/// Registry paths of the registry corrections (as in tweaks.rs).
const FILESYSTEM: &str = r"SYSTEM\CurrentControlSet\Control\FileSystem";
const PRIORITY_CONTROL: &str = r"SYSTEM\CurrentControlSet\Control\PriorityControl";
const AFD_PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\AFD\Parameters";

#[test]
#[ignore = "changes system settings and undoes them; run elevated, manually"]
fn admin_roundtrip() {
    let mut log = Log::new();
    let sbx = sandbox_run();
    log.line(format!("Warden admin round-trip test  (admin: {}, Windows Sandbox run: {sbx})", util::is_admin()));
    if !util::is_admin() {
        log.check(false, "running as administrator", "open PowerShell with 'Run as administrator'");
        panic!("not elevated");
    }
    // Debloat services and the Widgets policy go through the same engine.
    for id in [
        "game_mode",
        "game_dvr_off",
        "hags",
        "network_throttling",
        "nagle_off",
        "svc_maps",
        "svc_insider",
        "policy_widgets",
    ] {
        registry_tweak(&mut log, id);
    }
    // Added for the release gate (0.9.0): run only in the Sandbox, so a
    // manual run on a real PC changes nothing it didn't before.
    for id in
        ["windowed_opt", "svc_spooler", "svc_retaildemo", "svc_wallet", "svc_fax", "svc_geolocation", "svc_hotspot"]
    {
        if sbx {
            registry_tweak(&mut log, id);
        } else {
            log.begin(id);
            log.skip(SANDBOX_ONLY);
        }
    }
    // A fresh Sandbox has Game Mode on and background recording off (both
    // Warden's values, set by Windows), so the loop above only checks that
    // Revert refuses. Here they start from the other state.
    registry_seeded(
        &mut log,
        "game_mode (from off)",
        "game_mode",
        &[seed("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", RegValue::Dword(0))],
    );
    registry_seeded(
        &mut log,
        "game_dvr_off (from recording on)",
        "game_dvr_off",
        &[seed(
            "HKCU",
            r"Software\Microsoft\Windows\CurrentVersion\GameDVR",
            "HistoricalCaptureEnabled",
            RegValue::Dword(1),
        )],
    );
    // Retired: a new application must be refused and change nothing. An
    // existing backup is left alone (this test never reverts your real MMCSS
    // change; use Optimize > Tweaks or History for that).
    log.begin("mmcss_games (retired): new application refused");
    let before = tweaks::raw_values_legacy("mmcss_games");
    log.check(tweaks::apply("mmcss_games").is_err(), "mmcss_games (retired): new application refused", "");
    log.check(tweaks::raw_values_legacy("mmcss_games") == before, "mmcss_games: registry unchanged", "");
    retired_mmcss_restore(&mut log);
    rollback_after_partial_failure(&mut log);
    power_plan(&mut log);
    power_corrections(&mut log);
    power_corrections_active(&mut log);
    use RegValue::Dword;
    registry_correction(
        &mut log,
        corrections::TRIM,
        &[seed("HKLM", FILESYSTEM, "DisableDeleteNotification", Dword(1))],
    );
    // 0x18: long, fixed time slices ("Background services").
    registry_correction(
        &mut log,
        corrections::PRIORITY_DEFAULT,
        &[seed("HKLM", PRIORITY_CONTROL, "Win32PrioritySeparation", Dword(0x18))],
    );
    registry_correction(
        &mut log,
        corrections::DATAGRAM_DEFAULT,
        &[seed("HKLM", AFD_PARAMETERS, "FastSendDatagramThreshold", Dword(64000))],
    );
    pagefile(&mut log);
    tcp_defaults(&mut log);
    nic_tweak(&mut log, "nic_rss_on", "*RSS", "1");
    nic_tweak(&mut log, "nic_eee_off", "*EEE", "0");
    nic_tweak(&mut log, "nic_im_off", "*InterruptModeration", "0");
    drift_reapply(&mut log);
    gpu_preference(&mut log);
    startup_machine(&mut log);
    game_priority(&mut log);
    dns(&mut log);
    // Last: restarts the network adapter.
    nic_offloads(&mut log);
    log.summary();
    let f = log.failures;
    log.line(format!("\nDONE: {} failure(s)", f));
    assert_eq!(f, 0, "see admin-test-log.txt");
}
