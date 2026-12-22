//! Changes Warden applied that no longer hold (0.9.0, plan 1.1: Windows
//! Update drift).
//!
//! Once per start, on a background thread and without administrator rights,
//! every change Warden holds a backup for is read back (`tweaks::status`), on
//! the network adapter or power plan it was made on (`tweaks::recorded_status`).
//! One that is no longer in place is listed with its likely cause, worked out
//! from what changed since Warden's last start:
//! - the Windows build or `DisplayVersion` changed: a feature update;
//! - only the update revision (UBR) changed: a cumulative update;
//! - a network or graphics driver changed (version, date, package or the
//!   driver key it lives in): a driver update or reinstall, for the changes
//!   that driver's settings hold (network adapter settings, HAGS);
//! - nothing Warden can see changed: changed outside Warden.
//!
//! Microsoft Defender's definition updates (KB2267602) arrive through Windows
//! Update several times a day but never change the build, the UBR or a
//! driver, so they never count as an update here.
//!
//! What Warden saw is kept in `%LOCALAPPDATA%\Warden\drift-state.json`: the
//! Windows version, the graphics and network drivers, and each change already
//! found with its cause (so a cause found once is not lost at the next
//! start). A missing, damaged, older or newer file never stops the check; a
//! newer one is read as far as possible and never overwritten.
//!
//! "Forget" (`forget`): the user keeps a change as it is now. Only this file
//! changes (the id is listed under `accepted`), never the PC or Warden's
//! backups; the change isn't reported again until it holds again (Warden
//! applied it again, or it was set back), or its backup is gone (reverted).
//!
//! Read-only: nothing here changes a setting. Re-applying is the user's
//! choice, through the normal apply path (see `ui/pages/drift.rs`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::tweaks::{Elsewhere, Status};

/// State file format.
pub const STATE_VERSION: u32 = 1;
const FILE: &str = "drift-state.json";

const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
const DISPLAY_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}";
/// `Characteristics` flag of a physical network adapter (NCF_PHYSICAL).
/// Virtual adapters (WAN Miniports, VPNs) are left out: their drivers change
/// with every Windows update and say nothing about the network card.
const NCF_PHYSICAL: u32 = 0x4;

// ---------------------------------------------------------------------------
// What Warden saw
// ---------------------------------------------------------------------------

/// One device's driver, from its driver key.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Driver {
    /// DriverDesc, e.g. "Intel(R) Ethernet Controller I226-V".
    pub name: String,
    /// Driver key name under the device class (e.g. "0001").
    pub key: String,
    pub version: Option<String>,
    pub date: Option<String>,
    /// Driver package (InfPath, e.g. "oem42.inf").
    pub inf: Option<String>,
}

/// The Windows version and drivers at one start. Every field may be missing
/// (not readable, or saved by a Warden that didn't record it).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Env {
    /// CurrentBuild, e.g. 26100.
    pub build: Option<u32>,
    /// Update build revision, e.g. 4349.
    pub ubr: Option<u32>,
    /// e.g. "24H2".
    pub display_version: Option<String>,
    /// None: not read.
    pub gpus: Option<Vec<Driver>>,
    pub nics: Option<Vec<Driver>>,
}

impl Env {
    /// "26100.4349", or the build alone.
    fn build_label(&self) -> Option<String> {
        match (self.build, self.ubr) {
            (Some(b), Some(u)) => Some(format!("{b}.{u}")),
            (Some(b), None) => Some(b.to_string()),
            _ => None,
        }
    }

    /// This reading, with what it couldn't read taken from `old`, so one
    /// failed read never loses the earlier baseline.
    fn merged_with(&self, old: &Env) -> Env {
        Env {
            build: self.build.or(old.build),
            ubr: self.ubr.or(old.ubr),
            display_version: self.display_version.clone().or_else(|| old.display_version.clone()),
            gpus: self.gpus.clone().or_else(|| old.gpus.clone()),
            nics: self.nics.clone().or_else(|| old.nics.clone()),
        }
    }
}

/// Why a change no longer holds (the likely cause, never stated as fact).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Cause {
    /// The build or DisplayVersion changed. `to`: the new DisplayVersion
    /// ("25H2") or build.
    FeatureUpdate {
        from: Option<String>,
        to: Option<String>,
    },
    /// Same build, new update revision.
    CumulativeUpdate {
        from: String,
        to: String,
    },
    /// The network card's driver changed (adapter names).
    NetworkDriver {
        adapters: Vec<String>,
    },
    GraphicsDriver {
        adapters: Vec<String>,
    },
    /// Nothing Warden can see changed since its last start.
    Outside,
    /// No earlier reading to compare with (the first check).
    Unknown,
}

impl Cause {
    /// Short form for a summary line: "after the 25H2 feature update".
    pub fn short(&self) -> String {
        match self {
            // A DisplayVersion ("25H2"), not a build number.
            Cause::FeatureUpdate { to: Some(v), .. } if v.contains(['H', 'h']) => {
                format!("after the {v} feature update")
            }
            Cause::FeatureUpdate { .. } => "after a Windows feature update".into(),
            Cause::CumulativeUpdate { .. } => "after a cumulative update".into(),
            Cause::NetworkDriver { .. } => "after a network driver update".into(),
            Cause::GraphicsDriver { .. } => "after a graphics driver install or update".into(),
            Cause::Outside => "changed outside Warden".into(),
            Cause::Unknown => "cause unknown (first check)".into(),
        }
    }

    /// One sentence for the evidence. Always worded as likely: Warden sees
    /// what changed around the same time, not who wrote the value.
    pub fn sentence(&self) -> String {
        match self {
            Cause::FeatureUpdate { from, to } => match (from, to) {
                (Some(f), Some(t)) => format!("Likely reset by the Windows feature update ({f} to {t})."),
                _ => "Likely reset by a Windows feature update.".into(),
            },
            Cause::CumulativeUpdate { from, to } => {
                format!("Likely reset by a Windows cumulative update (build {from} to {to}).")
            }
            Cause::NetworkDriver { adapters } => format!(
                "Likely reset when the network driver was updated or reinstalled ({}). A driver install puts the \
                 adapter's settings back to the driver's defaults.",
                adapters.join(", ")
            ),
            Cause::GraphicsDriver { adapters } => {
                format!("Likely reset when a graphics driver was installed or updated ({}).", adapters.join(", "))
            }
            Cause::Outside => "Changed outside Warden: no Windows or driver update since Warden's last start explains \
                               it, so likely by another program, by hand, or by a driver reinstall Warden \
                               couldn't see."
                .into(),
            Cause::Unknown => "Warden can't tell what changed it: this is the first check, so there is no earlier \
                               reading of Windows and driver versions to compare with."
                .into(),
        }
    }
}

/// Which outside change can reset a setting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relevance {
    /// Network adapter settings: wiped when the adapter's driver is reinstalled.
    Network,
    /// Graphics scheduling: can be reset by a graphics driver install.
    Graphics,
    Other,
}

pub fn relevance(id: &str) -> Relevance {
    // Wi-Fi power saving is in the power plan: a driver install leaves it alone.
    if crate::tweaks::is_adapter_setting(id) && !crate::corrections::is_power_value(id) {
        Relevance::Network
    } else if id == "hags" {
        Relevance::Graphics
    } else {
        Relevance::Other
    }
}

/// Pure: the Windows update between two readings, if any. Unknown fields on
/// either side are never read as a change.
pub fn windows_change(old: &Env, new: &Env) -> Option<Cause> {
    let differ = |a: &Option<String>, b: &Option<String>| match (a, b) {
        (Some(a), Some(b)) => !a.trim().eq_ignore_ascii_case(b.trim()),
        _ => false,
    };
    let build_changed = matches!((old.build, new.build), (Some(a), Some(b)) if a != b);
    if differ(&old.display_version, &new.display_version) {
        return Some(Cause::FeatureUpdate { from: old.display_version.clone(), to: new.display_version.clone() });
    }
    if build_changed {
        // Same (or unknown) DisplayVersion: name the builds instead.
        return Some(Cause::FeatureUpdate { from: old.build_label(), to: new.build_label() });
    }
    match (old.ubr, new.ubr) {
        (Some(a), Some(b)) if a != b => Some(Cause::CumulativeUpdate {
            from: old.build_label().unwrap_or_default(),
            to: new.build_label().unwrap_or_default(),
        }),
        _ => None,
    }
}

/// Pure: names of the devices whose driver changed between two readings: a
/// new version, date or package, a device whose driver moved to another key
/// (a reinstall). New ([`new_devices`]) and removed devices don't count:
/// nothing was updated. Nothing when either side wasn't read.
pub fn driver_changes(old: Option<&[Driver]>, new: Option<&[Driver]>) -> Vec<String> {
    let (Some(old), Some(new)) = (old, new) else { return Vec::new() };
    let mut out: Vec<String> = Vec::new();
    for d in new {
        let changed = match old.iter().find(|o| o.key.eq_ignore_ascii_case(&d.key)) {
            // A new driver can rename the device.
            Some(o) => o.name != d.name || o.version != d.version || o.date != d.date || o.inf != d.inf,
            None => moved_from(d, old, new),
        };
        if changed && !out.contains(&d.name) {
            out.push(d.name.clone());
        }
    }
    out
}

/// Did `d`, at a key that wasn't there before, leave another key? A second
/// device of the same name leaves the first one's key in place.
fn moved_from(d: &Driver, old: &[Driver], new: &[Driver]) -> bool {
    let still = |o: &Driver| new.iter().any(|n| n.key.eq_ignore_ascii_case(&o.key) && n.name == o.name);
    old.iter().any(|o| o.name == d.name && !still(o))
}

/// Pure: names of the devices that weren't there at the last reading (a dock's
/// network adapter, a new graphics card). Nothing when either side wasn't read.
pub fn new_devices(old: Option<&[Driver]>, new: Option<&[Driver]>) -> Vec<String> {
    let (Some(old), Some(new)) = (old, new) else { return Vec::new() };
    let known = |d: &Driver| old.iter().any(|o| o.key.eq_ignore_ascii_case(&d.key)) || moved_from(d, old, new);
    let mut out: Vec<String> = Vec::new();
    for d in new.iter().filter(|d| !known(d)) {
        if !out.contains(&d.name) {
            out.push(d.name.clone());
        }
    }
    out
}

/// Pure: the likely cause of a change found no longer holding now, from the
/// reading at the last start (`old`, None on the first check) and now.
pub fn cause_for(rel: Relevance, old: Option<&Env>, new: &Env) -> Cause {
    let Some(old) = old else { return Cause::Unknown };
    match rel {
        Relevance::Network => {
            let adapters = driver_changes(old.nics.as_deref(), new.nics.as_deref());
            if !adapters.is_empty() {
                return Cause::NetworkDriver { adapters };
            }
        }
        Relevance::Graphics => {
            // Graphics scheduling is one setting for every card, so a new
            // card's driver install can reset it too.
            let mut adapters = driver_changes(old.gpus.as_deref(), new.gpus.as_deref());
            adapters.extend(new_devices(old.gpus.as_deref(), new.gpus.as_deref()));
            if !adapters.is_empty() {
                return Cause::GraphicsDriver { adapters };
            }
        }
        Relevance::Other => {}
    }
    windows_change(old, new).unwrap_or(Cause::Outside)
}

/// Pure: what changed since the last start, as evidence lines.
pub fn env_lines(old: &Env, new: &Env) -> Vec<String> {
    let mut out = Vec::new();
    match windows_change(old, new) {
        Some(Cause::FeatureUpdate { from, to }) => out.push(format!(
            "Windows was upgraded since Warden's last start: {} to {}.",
            from.as_deref().unwrap_or("unknown"),
            to.as_deref().unwrap_or("unknown")
        )),
        Some(Cause::CumulativeUpdate { from, to }) => {
            out.push(format!("Windows was updated since Warden's last start: build {from} to {to}."))
        }
        _ => {}
    }
    let nics = driver_changes(old.nics.as_deref(), new.nics.as_deref());
    if !nics.is_empty() {
        out.push(format!("Network driver changed since Warden's last start: {}.", nics.join(", ")));
    }
    let nics = new_devices(old.nics.as_deref(), new.nics.as_deref());
    if !nics.is_empty() {
        out.push(format!("New network adapter since Warden's last start: {}.", nics.join(", ")));
    }
    let gpus = driver_changes(old.gpus.as_deref(), new.gpus.as_deref());
    if !gpus.is_empty() {
        out.push(format!("Graphics driver changed since Warden's last start: {}.", gpus.join(", ")));
    }
    let gpus = new_devices(old.gpus.as_deref(), new.gpus.as_deref());
    if !gpus.is_empty() {
        out.push(format!("New graphics adapter since Warden's last start: {}.", gpus.join(", ")));
    }
    out
}

// ---------------------------------------------------------------------------
// The check
// ---------------------------------------------------------------------------

/// A change first found no longer holding at `since` (Unix seconds).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub since: u64,
    pub cause: Cause,
}

/// One change Warden applied that is no longer (fully) in place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drifted {
    pub id: String,
    /// Still in place on some of what it changed (e.g. one network adapter).
    pub partial: bool,
    pub cause: Cause,
    pub since: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub items: Vec<Drifted>,
    /// Changes Warden applied that are still in place.
    pub holding: usize,
    /// Changes whose state couldn't be read (ids).
    pub unreadable: Vec<String>,
    /// What changed since the last start (evidence lines).
    pub since_last: Vec<String>,
    /// No earlier reading to compare with.
    pub first_check: bool,
    /// The state file couldn't be read or saved (the check still ran).
    pub problem: Option<String>,
    /// Changes that no longer hold but that the user chose to keep as they
    /// are ("Forget"): not reported (ids).
    pub accepted: Vec<String>,
    /// Changes nobody undid that aren't in effect on the adapter or power
    /// plan in use now (or whose adapter or plan is gone).
    pub elsewhere: Vec<(String, Elsewhere)>,
}

/// What the last start saw.
#[derive(Clone, Debug, Default)]
pub struct Prev {
    pub env: Env,
    pub drifted: BTreeMap<String, Seen>,
    /// Forgotten changes: id, and when (Unix seconds).
    pub accepted: BTreeMap<String, u64>,
}

#[derive(Serialize)]
struct Stored<'a> {
    version: u32,
    env: &'a Env,
    drifted: &'a BTreeMap<String, Seen>,
    /// Older Wardens ignore it (and drop it when they save).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    accepted: &'a BTreeMap<String, u64>,
}

impl Prev {
    pub(crate) fn save(&self, path: &Path) -> Result<(), String> {
        let stored =
            Stored { version: STATE_VERSION, env: &self.env, drifted: &self.drifted, accepted: &self.accepted };
        let bytes = serde_json::to_vec_pretty(&stored).map_err(|e| e.to_string())?;
        crate::safe_fs::replace_file(path, &bytes).map_err(|e| e.to_string())
    }
}

/// Pure: compare. `observed`: each change Warden holds a backup for, with its
/// status now. Returns the report and the record to keep for the next start.
pub fn evaluate(prev: Option<&Prev>, env: &Env, observed: &[(String, Status)], now: u64) -> (Report, Prev) {
    // A state with no reading in it (only a Forget saved it) is no baseline.
    let prev_env = prev.map(|p| &p.env).filter(|e| **e != Env::default());
    let mut report = Report { first_check: prev_env.is_none(), ..Default::default() };
    if let Some(e) = prev_env {
        report.since_last = env_lines(e, env);
    }
    let mut keep = BTreeMap::new();
    let mut accepted = BTreeMap::new();
    for (id, status) in observed {
        let earlier = prev.and_then(|p| p.drifted.get(id));
        let forgotten = prev.and_then(|p| p.accepted.get(id)).copied();
        match status {
            // Holding again: a Forget ends here.
            Status::Applied => report.holding += 1,
            // WindowsDefault with a backup: the value Warden wrote is gone.
            Status::NotApplied | Status::Partial | Status::WindowsDefault => {
                if let Some(at) = forgotten {
                    // The user keeps it as it is: not reported.
                    report.accepted.push(id.clone());
                    accepted.insert(id.clone(), at);
                    continue;
                }
                let mut seen = earlier
                    .cloned()
                    .unwrap_or_else(|| Seen { since: now, cause: cause_for(relevance(id), prev_env, env) });
                // 0.9.0 blamed the network driver for Wi-Fi power saving too.
                if matches!(seen.cause, Cause::NetworkDriver { .. }) && relevance(id) != Relevance::Network {
                    seen.cause = cause_for(relevance(id), prev_env, env);
                }
                report.items.push(Drifted {
                    id: id.clone(),
                    partial: *status == Status::Partial,
                    cause: seen.cause.clone(),
                    since: seen.since,
                });
                keep.insert(id.clone(), seen);
            }
            Status::Unknown | Status::Unsupported => {
                if *status == Status::Unknown {
                    report.unreadable.push(id.clone());
                }
                // Not judged now: a cause found earlier, or a Forget, is kept.
                if let Some(s) = earlier {
                    keep.insert(id.clone(), s.clone());
                }
                if let Some(at) = forgotten {
                    accepted.insert(id.clone(), at);
                }
            }
        }
    }
    let saved_env = match prev {
        Some(p) => env.merged_with(&p.env),
        None => env.clone(),
    };
    (report, Prev { env: saved_env, drifted: keep, accepted })
}

/// Pure: the state file's contents. `Ok((prev, newer))`; a file from a newer
/// Warden is read as far as possible (`newer` = don't overwrite it). Entries
/// that can't be read (a cause a newer Warden added) are dropped: the cause
/// is worked out again.
pub fn parse(bytes: &[u8]) -> Result<(Prev, bool), String> {
    // A leading byte-order mark (an editor's) is accepted: read as damaged,
    // a newer Warden's file would be saved over.
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let v: serde_json::Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    let newer = v.get("version").and_then(|x| x.as_u64()).is_some_and(|x| x > STATE_VERSION as u64);
    let env = v.get("env").cloned().map(serde_json::from_value::<Env>).transpose().unwrap_or(None).unwrap_or_default();
    let mut drifted = BTreeMap::new();
    if let Some(map) = v.get("drifted").and_then(|d| d.as_object()) {
        for (id, s) in map {
            if let Ok(seen) = serde_json::from_value::<Seen>(s.clone()) {
                drifted.insert(id.clone(), seen);
            }
        }
    }
    let mut accepted = BTreeMap::new();
    if let Some(map) = v.get("accepted").and_then(|d| d.as_object()) {
        for (id, at) in map {
            if let Some(at) = at.as_u64() {
                accepted.insert(id.clone(), at);
            }
        }
    }
    Ok((Prev { env, drifted, accepted }, newer))
}

pub fn state_path() -> PathBuf {
    crate::util::data_dir().join(FILE)
}

/// Compare with the state saved at `path`, then save the new state (never
/// over a newer Warden's file).
pub fn check_at(path: &Path, env: &Env, observed: &[(String, Status)], now: u64) -> Report {
    let mut problem = None;
    let (prev, newer) = match crate::safe_fs::read_user_file(path) {
        Ok(bytes) => match parse(&bytes) {
            Ok((p, newer)) => (Some(p), newer),
            Err(e) => {
                problem = Some(format!("the saved state couldn't be read ({e}); saved anew"));
                (None, false)
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, false),
        Err(e) => {
            // Not readable now (locked?): check, but don't overwrite it.
            problem = Some(format!("the saved state couldn't be opened ({e})"));
            let (mut r, _) = evaluate(None, env, observed, now);
            r.problem = problem;
            return r;
        }
    };
    let (mut report, keep) = evaluate(prev.as_ref(), env, observed, now);
    if newer {
        problem = Some("the saved state is from a newer Warden; it is left as it is".into());
    } else if let Err(e) = keep.save(path) {
        problem.get_or_insert(format!("the state couldn't be saved ({e})"));
    }
    report.problem = problem;
    report
}

/// The saved state to change, for `forget` and `unforget`: a missing file is
/// an empty one; a damaged, unreadable or newer one is never written over.
fn load_for_change(path: &Path) -> Result<Prev, String> {
    match crate::safe_fs::read_user_file(path) {
        Ok(bytes) => match parse(&bytes) {
            Ok((_, true)) => Err("the saved state is from a newer Warden".into()),
            Ok((p, false)) => Ok(p),
            Err(e) => Err(format!("the saved state couldn't be read ({e})")),
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Prev::default()),
        Err(e) => Err(format!("the saved state couldn't be opened ({e})")),
    }
}

/// "Forget": stop reporting that `id` no longer holds; the user keeps it as
/// it is now. Changes only the state file, never the PC, the backups or
/// History. Reported again only after it holds again and then changes back.
pub fn forget(path: &Path, id: &str, now: u64) -> Result<(), String> {
    let mut p = load_for_change(path)?;
    p.drifted.remove(id);
    p.accepted.insert(id.to_string(), now);
    p.save(path)
}

/// Ends a Forget: the change holds again (Warden applied it again). Nothing
/// is written when it wasn't forgotten.
pub fn unforget(path: &Path, id: &str) -> Result<(), String> {
    let mut p = load_for_change(path)?;
    if p.accepted.remove(id).is_none() {
        return Ok(());
    }
    p.save(path)
}

/// The change holds again (Warden re-applied it): the next time it is lost is
/// a new event with its own cause and date.
pub fn holds_again(path: &Path, id: &str) -> Result<(), String> {
    let mut p = load_for_change(path)?;
    if p.drifted.remove(id).is_none() {
        return Ok(());
    }
    p.save(path)
}

// ---------------------------------------------------------------------------
// Reading Windows (read-only, no administrator rights)
// ---------------------------------------------------------------------------

/// The ids of every change Warden holds a backup for, with its status where
/// it was made and, when that isn't what is in use now, a note of it.
/// Only ids the engine knows (catalogue and debloat); retired ones are left
/// to their Revert.
pub fn observe() -> Vec<(String, Status, Option<Elsewhere>)> {
    let b = crate::backup::Backup::load();
    let mut ids: Vec<String> = b.tweaks.keys().filter(|id| crate::tweaks::is_known(id)).cloned().collect();
    if !ids.iter().any(|i| i == "power_plan") && crate::tweaks::has_backup("power_plan") {
        ids.push("power_plan".into());
    }
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let (s, elsewhere) = crate::tweaks::recorded_status(&id, crate::tweaks::status(&id));
            (id, s, elsewhere)
        })
        .collect()
}

pub fn read_env() -> Env {
    let num = |name: &str| match crate::backup::read_value("HKLM", CURRENT_VERSION, name) {
        Ok(Some(crate::backup::RegValue::Dword(v))) => Some(v),
        Ok(Some(crate::backup::RegValue::Sz(s))) => s.trim().parse().ok(),
        _ => None,
    };
    let text = |name: &str| match crate::backup::read_value("HKLM", CURRENT_VERSION, name) {
        Ok(Some(crate::backup::RegValue::Sz(s))) if !s.trim().is_empty() => Some(s.trim().to_string()),
        _ => None,
    };
    Env {
        build: num("CurrentBuild"),
        ubr: num("UBR"),
        display_version: text("DisplayVersion"),
        // Windows' own fallback display driver changes with Windows itself,
        // not with a graphics driver install.
        gpus: read_class(DISPLAY_CLASS, |k| {
            k.get_value::<String, _>("InfPath").map_or(true, |inf| !inf.eq_ignore_ascii_case("display.inf"))
        }),
        nics: read_class(crate::hw::NET_CLASS, |k| {
            k.get_value::<u32, _>("Characteristics").is_ok_and(|c| c & NCF_PHYSICAL != 0)
        }),
    }
}

/// Drivers under one device class ("0000", "0001"...). None if the class
/// can't be opened.
fn read_class(class: &str, keep: impl Fn(&winreg::RegKey) -> bool) -> Option<Vec<Driver>> {
    let root = crate::backup::open_read("HKLM", class).ok()??;
    let mut out = Vec::new();
    for sub in root.enum_keys().flatten() {
        if sub.len() != 4 || !sub.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(k) = root.open_subkey_with_flags(&sub, winreg::enums::KEY_READ) else { continue };
        let s = |n: &str| k.get_value::<String, _>(n).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        let Some(name) = s("DriverDesc") else { continue };
        if !keep(&k) {
            continue;
        }
        out.push(Driver { name, key: sub, version: s("DriverVersion"), date: s("DriverDate"), inf: s("InfPath") });
    }
    Some(out)
}

/// The start-up check (blocking: run it on a worker thread).
pub fn startup_check() -> Report {
    let env = read_env();
    let found = observe();
    let observed: Vec<(String, Status)> = found.iter().map(|(id, s, _)| (id.clone(), *s)).collect();
    let mut report = check_at(&state_path(), &env, &observed, crate::util::now());
    report.elsewhere = found.into_iter().filter_map(|(id, _, e)| Some((id, e?))).collect();
    report
}

/// Can the one Re-apply button include this change? Only active catalogue
/// changes without an opt-in: a Performance Experimental setting shows its
/// trade-offs again from the Tweaks page, and a debloat change goes back
/// through the Debloat page (restore point first).
pub fn can_reapply(id: &str, catalogue: &[crate::tweaks::TweakInfo]) -> bool {
    catalogue.iter().any(|t| t.id == id && !t.tier.needs_opt_in())
}

#[cfg(test)]
mod tests;
