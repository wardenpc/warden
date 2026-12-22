//! Optimization profiles (v0.5): declarative manifests, never scripts.
//!
//! A profile is a named map "tweak id -> wanted on/off". Built-in profiles are
//! Competitive, Balanced and Stock; custom profiles and per-profile user
//! overrides live in `%LOCALAPPDATA%\Warden\profiles.json`.
//!
//! Switching is planned by the pure [`plan`] and carried out by [`execute`],
//! which calls the very same `tweaks::apply` / `tweaks::revert` as the
//! individual switches: same backups, rollback, verification and History.
//!
//! Ownership rules (never broken by a profile):
//! - "Off" only ever reverts what Warden itself changed. Settings Warden didn't
//!   change are left as they are, so Stock restores Warden's recorded
//!   originals without resetting anything else in Windows.
//! - A setting changed outside Warden after Warden applied it is a conflict:
//!   skipped unless the user explicitly includes changed settings.
//! - Unsupported, unreadable or not-recommended-for-this-hardware settings are
//!   skipped with the reason.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::hw::HwFacts;
use crate::recommend::{self, RecStatus, Recommendation};
use crate::tweaks::{self, Elsewhere, Status};

pub const PROFILES_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// tweak id -> wanted. Tweaks not listed are left as they are.
    #[serde(default)]
    pub settings: BTreeMap<String, bool>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Switching {
    /// The profile being switched to ("previous" included).
    pub profile: String,
    /// What Warden had applied before the switch started.
    pub before: Manifest,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ProfileStore {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub custom: Vec<Manifest>,
    /// Profile last switched to (built-in or custom id).
    #[serde(default)]
    pub active: Option<String>,
    /// profile id -> tweak id -> wanted: the user's changes to a profile,
    /// kept apart from the profile itself.
    #[serde(default)]
    pub overrides: BTreeMap<String, BTreeMap<String, bool>>,
    /// What Warden had applied before the last switch (to go back to it).
    #[serde(default)]
    pub previous: Option<Manifest>,
    /// The last switch stopped halfway, so what is set now is a mix. Until a
    /// switch finishes (Previous included), `previous` keeps the settings from
    /// before the first attempt. That also holds when the user changes single
    /// settings meanwhile: those are the last settings known to be whole, and
    /// each single change can be undone on its own. Warden 0.9.0 ignores this.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub incomplete: bool,
    /// C7: a switch in progress, saved before its first step. Still present
    /// when the file is loaded means the switch was interrupted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switching: Option<Switching>,
    /// Set by `load_from` when it folded an interrupted switch: that profile's id.
    #[serde(skip)]
    pub interrupted: Option<String>,
    #[serde(skip)]
    pub read_only: bool,
    #[serde(skip)]
    pub unreadable: bool,
    /// The file was damaged and a copy of it was kept: this is a new one.
    #[serde(skip)]
    pub restarted: bool,
}

// ---------------------------------------------------------------------------
// Built-in profiles
// ---------------------------------------------------------------------------

/// Settings a built-in profile leaves as they are, except Stock, which undoes
/// everything. Undoing the offload correction writes the bad values back and
/// restarts the network adapter: nothing a profile switch should do. Turning
/// it on drops the connection too, so that stays the user's own choice.
const LEFT_ALONE: [&str; 1] = [crate::corrections::OFFLOADS];

/// Does this profile leave the setting as it is? Competitive also leaves
/// Energy-Efficient Ethernet: Warden 0.9.0's Competitive turned it off, and
/// for someone whose link dropped, turning it on again brings the drops back.
fn left_alone(profile: &str, id: &str) -> bool {
    profile != "stock" && (LEFT_ALONE.contains(&id) || (profile == "competitive" && id == "nic_eee_off"))
}

fn manifest(id: &str, name: &str, description: &str, on: &[&str]) -> Manifest {
    Manifest {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        settings: tweaks::all()
            .iter()
            .filter(|t| !left_alone(id, t.id))
            .map(|t| (t.id.to_string(), on.contains(&t.id)))
            .collect(),
    }
}

pub fn builtins() -> Vec<Manifest> {
    vec![
        manifest(
            "competitive",
            "Competitive",
            "Balanced, plus settings that cost something: no instant replay in Game Bar, and Wi-Fi at full \
             power when plugged in. GPU scheduling goes on only for GeForce RTX 40 series and newer, which need \
             it for DLSS Frame Generation; a few games run worse with it. Settings that don't suit this PC are \
             skipped. Anything else Warden applied goes back to your original values, except Energy-Efficient \
             Ethernet and restored network offload defaults, which stay as they are.",
            &[
                "game_mode",
                "game_dvr_off",
                "windowed_opt",
                "hags",
                "nic_rss_on",
                "fix_cpu_boost",
                "fix_cpu_max_state",
                "fix_cpu_epp",
                "fix_trim",
                "fix_pagefile",
                "fix_tcp_defaults",
                "fix_wifi_power",
                "fix_priority_separation",
                "fix_fast_send_datagram",
            ],
        ),
        manifest(
            "balanced",
            "Balanced",
            "Recommended settings that don't cost you a feature, plus corrections that put Windows' defaults \
             back. If the processor was limited, it can run warmer and use more power. Anything else Warden applied goes back to your original values, except restored network \
             offload defaults, which stay.",
            &[
                "game_mode",
                "windowed_opt",
                "nic_rss_on",
                "fix_cpu_boost",
                "fix_cpu_max_state",
                "fix_cpu_epp",
                "fix_trim",
                "fix_pagefile",
                "fix_tcp_defaults",
                "fix_priority_separation",
                "fix_fast_send_datagram",
            ],
        ),
        manifest(
            "stock",
            "Stock",
            "Restores every setting on the Tweaks page that Warden changed. Settings Warden never changed are \
             left alone. To also undo DNS, startup apps, game priorities and Debloat services, use Revert \
             everything on Overview.",
            &[],
        ),
    ]
}

/// The way out of a profiles.json Warden can't read: without it, no profile
/// can be switched or saved.
pub const UNREADABLE_FIX: &str = "Open this page again to retry: another program may be using it. If it stays like \
     this, press Open folder in Settings, close Warden and rename profiles.json. Warden then starts a new one, \
     without your custom profiles.";

impl ProfileStore {
    pub fn path() -> PathBuf {
        crate::util::data_dir().join("profiles.json")
    }

    pub fn load() -> ProfileStore {
        Self::load_from(&Self::path())
    }

    /// Never fails: missing -> empty; damaged -> a copy is kept and a new one
    /// is started (saving is refused if no copy could be kept); newer ->
    /// read-only, even when this version can't parse it.
    pub fn load_from(path: &Path) -> ProfileStore {
        let bytes = match crate::safe_fs::read_data_file(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ProfileStore::default(),
            Err(_) => return ProfileStore { unreadable: true, ..Default::default() },
        };
        // Not valid UTF-8: damaged, like unparsable JSON. Read lossily, its
        // text (a switch's record of what to put back) would be saved altered.
        let damaged = || {
            let kept = crate::backup::preserve_damaged_once(path, &bytes);
            ProfileStore { restarted: kept, unreadable: !kept, ..Default::default() }
        };
        let Ok(text) = String::from_utf8(bytes.clone()) else {
            return damaged();
        };
        let text = crate::backup::strip_bom(text);
        let newer = crate::backup::file_version(&text).is_some_and(|v| v > PROFILES_VERSION as u64);
        match serde_json::from_str::<ProfileStore>(&text) {
            Ok(mut s) => {
                if s.version > PROFILES_VERSION {
                    s.read_only = true;
                }
                s.custom.retain(|m| !m.id.trim().is_empty() && !is_builtin(&m.id));
                s.fold_interrupted();
                s
            }
            Err(_) if newer => ProfileStore { read_only: true, ..Default::default() },
            Err(_) => damaged(),
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to(&Self::path())
    }

    pub fn save_to(&self, path: &Path) -> Result<(), String> {
        if self.read_only {
            return Err(
                "Profiles were saved by a newer version of Warden, so this version won't overwrite them.".into()
            );
        }
        if self.unreadable {
            return Err(
                "profiles.json couldn't be read, so it isn't saved over; Optimize > Profiles says what to do".into()
            );
        }
        let mut out = self.clone();
        out.version = PROFILES_VERSION;
        let json = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
        crate::safe_fs::replace_file(path, json.as_bytes()).map_err(|e| format!("Could not save profiles: {e}"))
    }

    /// Save a change made in memory. When that fails, what the file holds is
    /// loaded again: a switch works from the file, so nothing else may be shown.
    pub fn save_or_reload(&mut self) -> Result<(), String> {
        self.save().inspect_err(|_| *self = Self::load())
    }

    /// Record a switch before its first step (C7). The caller saves.
    pub fn begin_switch(&mut self, profile: &str, before: Manifest) {
        self.switching = Some(Switching { profile: profile.to_string(), before });
    }

    /// Record how a switch ended: `any_done` when at least one step went
    /// through, `complete` when all did. The caller saves.
    pub fn finish_switch(&mut self, any_done: bool, complete: bool) {
        let Some(sw) = self.switching.take() else { return };
        if any_done || complete {
            self.keep_previous(&sw.profile, sw.before, !complete);
            self.active = if complete { Some(sw.profile).filter(|p| p != "previous") } else { None };
        }
    }

    /// A switch to `profile` changed something: `before` becomes Previous,
    /// unless it is itself the mix an earlier switch left halfway.
    fn keep_previous(&mut self, profile: &str, before: Manifest, incomplete: bool) {
        if profile != "previous" && !(self.incomplete && self.previous.is_some()) {
            // Overrides belong to the settings they were made for.
            self.overrides.remove("previous");
            self.previous = Some(before);
        }
        self.incomplete = incomplete;
    }

    /// A switch that never recorded its end was interrupted (crash, forced
    /// close, power loss): some steps may be done. Keep what was applied
    /// before it as "Previous", so it can be switched back, and stop calling
    /// any profile active. Idempotent; the next save makes it permanent.
    fn fold_interrupted(&mut self) {
        if let Some(sw) = self.switching.take() {
            self.keep_previous(&sw.profile, sw.before, true);
            self.interrupted = Some(sw.profile);
            self.active = None;
        }
    }

    /// Built-ins then custom profiles.
    pub fn all(&self) -> Vec<Manifest> {
        builtins().into_iter().chain(self.custom.iter().cloned()).collect()
    }

    pub fn get(&self, id: &str) -> Option<Manifest> {
        if id == "previous" {
            return self.previous.clone();
        }
        self.all().into_iter().find(|m| m.id == id)
    }

    /// The profile with the user's overrides on top.
    pub fn effective(&self, id: &str) -> Option<BTreeMap<String, bool>> {
        let m = self.get(id)?;
        let mut s = m.settings;
        if let Some(o) = self.overrides.get(id) {
            for (k, v) in o {
                s.insert(k.clone(), *v);
            }
        }
        Some(s)
    }

    /// Set (Some) or clear (None) an override. An override equal to the
    /// profile's own value is not stored, except a Yes for GPU scheduling:
    /// Warden's profiles turn it on only for some cards unless asked to.
    pub fn set_override(&mut self, profile: &str, tweak: &str, want: Option<bool>) {
        let base = self.get(profile).and_then(|m| m.settings.get(tweak).copied());
        let asked = tweak == "hags" && wardens_own(profile);
        let o = self.overrides.entry(profile.to_string()).or_default();
        match want {
            Some(w) if Some(w) != base || (w && asked) => {
                o.insert(tweak.to_string(), w);
            }
            _ => {
                o.remove(tweak);
            }
        }
        if o.is_empty() {
            self.overrides.remove(profile);
        }
    }

    /// Add a custom profile; the id is derived from the name and made unique.
    pub fn add_custom(&mut self, name: &str, settings: BTreeMap<String, bool>) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 40 {
            return Err("Give the profile a name of 1 to 40 characters.".into());
        }
        let base: String = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string();
        let base = if base.is_empty() { "custom".to_string() } else { format!("custom-{base}") };
        let mut id = base.clone();
        let mut n = 2;
        while self.get(&id).is_some() {
            id = format!("{base}-{n}");
            n += 1;
        }
        let known: HashSet<&str> = tweaks::all().iter().map(|t| t.id).collect();
        let settings = settings.into_iter().filter(|(k, _)| known.contains(k.as_str())).collect();
        self.custom.push(Manifest { id: id.clone(), name: name.into(), description: String::new(), settings });
        Ok(id)
    }

    pub fn delete_custom(&mut self, id: &str) -> bool {
        let before = self.custom.len();
        self.custom.retain(|m| m.id != id);
        self.overrides.remove(id);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
        before != self.custom.len()
    }
}

pub fn is_builtin(id: &str) -> bool {
    wardens_own(id) || id == "previous"
}

/// One of the profiles Warden comes with (Previous holds the user's settings).
pub fn wardens_own(id: &str) -> bool {
    matches!(id, "competitive" | "balanced" | "stock")
}

/// Is a setting Warden changed on? `now` is its status, `recorded` the one
/// where Warden made the change (another adapter or power plan). None: it
/// can't be told, because it can't be read, this PC doesn't offer it now, or it
/// is on in only some of these places.
pub fn is_on(now: Status, recorded: Status) -> Option<bool> {
    let off = |s| matches!(s, Status::NotApplied | Status::WindowsDefault);
    match now {
        Status::Applied => Some(true),
        // Changed outside Warden since.
        _ if off(now) && off(recorded) => Some(false),
        _ => None,
    }
}

/// Snapshot of what Warden currently has applied, as a manifest. A setting
/// Warden changed that can't be told on or off ([`is_on`]) is left out, so
/// going back leaves it as it is instead of undoing it. `recorded` holds the
/// status where Warden made the change, for those it changed.
pub fn snapshot(
    statuses: &HashMap<&'static str, Status>,
    owned: &HashSet<&'static str>,
    recorded: &HashMap<&'static str, Status>,
) -> Manifest {
    let on = |id: &'static str| match statuses.get(id) {
        _ if !owned.contains(id) => Some(false),
        Some(now) => is_on(*now, *recorded.get(id).unwrap_or(now)),
        None => None,
    };
    Manifest {
        id: "previous".into(),
        name: "Previous configuration".into(),
        description: "What Warden had applied before the last profile switch.".into(),
        settings: tweaks::all().iter().filter_map(|t| Some((t.id.to_string(), on(t.id)?))).collect(),
    }
}

// ---------------------------------------------------------------------------
// Planning (pure)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StepAction {
    Apply,
    Revert,
    /// Already as wanted, or not Warden's to change.
    Keep,
    Skip,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub id: &'static str,
    pub name: &'static str,
    pub want: bool,
    pub current: Status,
    pub action: StepAction,
    pub reason: String,
    /// The user overrode the profile for this tweak.
    pub overridden: bool,
    /// Skipped because it was changed outside Warden (can be included).
    pub conflict: bool,
}

impl Step {
    pub fn changes(&self) -> bool {
        matches!(self.action, StepAction::Apply | StepAction::Revert)
    }
}

pub struct PlanInput<'a> {
    pub statuses: &'a HashMap<&'static str, Status>,
    pub owned: &'a HashSet<&'static str>,
    /// Of those, the ones that still hold on another network adapter or in
    /// another power plan than the one in use (`tweaks::recorded_status`).
    pub elsewhere: &'a HashMap<&'static str, Elsewhere>,
    pub recs: &'a [Recommendation],
    /// None while the hardware hasn't been read.
    pub facts: Option<&'a HwFacts>,
    /// One of Warden's own profiles, not a choice the user saved or made.
    pub builtin: bool,
    /// The user chose to include settings changed outside Warden.
    pub include_changed: bool,
    /// Tweak ids the safety check blocked.
    pub blocked: &'a [&'static str],
    pub overridden: &'a HashSet<String>,
}

pub fn plan(wanted: &BTreeMap<String, bool>, input: &PlanInput) -> Vec<Step> {
    tweaks::all()
        .into_iter()
        .filter_map(|t| {
            let want = *wanted.get(t.id)?;
            let current = input.statuses.get(t.id).copied().unwrap_or(Status::Unknown);
            let owned = input.owned.contains(t.id);
            let rec = input.recs.iter().find(|r| r.id == t.id);
            let elsewhere = input.elsewhere.get(t.id).copied().filter(|_| owned && current != Status::Applied);
            let opt_in = t.tier.needs_opt_in();
            let (action, reason, conflict) = decide(want, current, owned, elsewhere, rec, input, t.id, opt_in);
            Some(Step {
                id: t.id,
                name: t.name,
                want,
                current,
                action,
                reason,
                overridden: input.overridden.contains(t.id),
                conflict,
            })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)] // one call site; a struct would only rename the arguments
fn decide(
    want: bool,
    current: Status,
    owned: bool,
    elsewhere: Option<Elsewhere>,
    rec: Option<&Recommendation>,
    input: &PlanInput,
    id: &str,
    opt_in: bool,
) -> (StepAction, String, bool) {
    use StepAction::*;
    let not_as_set = owned && current != Status::Applied;
    if input.blocked.contains(&id) {
        return (Skip, "Blocked by the safety check.".into(), false);
    }
    if !want {
        // An undo works from Warden's own record, so it doesn't matter
        // whether this PC still offers the setting or it can be read; and it
        // never overwrites a value changed since (audit C3).
        return if !owned {
            (Keep, "Not changed by Warden. Left as is.".into(), false)
        } else if not_as_set {
            (
                Revert,
                "Goes back to your original value. Anything changed since Warden set it stays as it is.".into(),
                false,
            )
        } else {
            (Revert, "Goes back to your original value.".into(), false)
        };
    }
    if current == Status::Unknown {
        return (Skip, "The current setting couldn't be read.".into(), false);
    }
    if current == Status::Unsupported {
        return (Skip, tweaks::unsupported_reason(id).into(), false);
    }
    // Nobody undid it. The backup holds one power plan per setting, so another
    // plan has to wait for its revert; each network adapter has its own record.
    if let Some(e @ (Elsewhere::OtherPlan | Elsewhere::PlanGone)) = elsewhere {
        return (Skip, recommend::elsewhere_reason(e, None), false);
    }
    if not_as_set && elsewhere.is_none() && !input.include_changed {
        return (
            Skip,
            "Changed outside Warden since it was applied. Left as is unless you include changed settings.".into(),
            true,
        );
    }
    if current == Status::Applied {
        return (Keep, "Already set.".into(), false);
    }
    // Performance Experimental settings are only turned on from the catalogue,
    // after their own opt-in. A profile never applies one.
    if opt_in {
        return (
            Skip,
            "Performance Experimental: turn it on from its own page, where the trade-offs are shown.".into(),
            false,
        );
    }
    // Nothing to gain on this PC (background recording already off, HAGS
    // on by the driver's default): left as it is.
    if let Some(r) = rec.filter(|r| r.status == RecStatus::AlreadyConfigured) {
        return (Keep, r.reasons.first().cloned().unwrap_or_else(|| "Already set.".into()), false);
    }
    // Unknown: whether it suits this PC can't be told (its hardware wasn't read).
    if let Some(r) = rec.filter(|r| matches!(r.status, RecStatus::Unsupported | RecStatus::Unknown)) {
        return (Skip, r.reasons.first().cloned().unwrap_or_else(|| "Not suitable for this PC.".into()), false);
    }
    if id == "hags" && input.builtin && !input.overridden.contains(id) {
        if !recommend::hags_needed(input.facts) {
            return (Skip, recommend::HAGS_LEFT.into(), false);
        }
        if current == Status::NotApplied && !owned {
            return (
                Skip,
                "Turned off in Windows by you or another program. Left as is: turn it on from Optimize > Tweaks if \
                 you use DLSS Frame Generation."
                    .into(),
                false,
            );
        }
    }
    if current == Status::Partial && !owned && !input.include_changed {
        return (Skip, "Partly set by something else. Left as is unless you include changed settings.".into(), true);
    }
    if let Some(e) = elsewhere {
        return (Apply, recommend::elsewhere_reason(e, None), false);
    }
    (Apply, "Will be applied.".into(), false)
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct StepResult {
    pub id: &'static str,
    pub name: &'static str,
    pub action: StepAction,
    pub result: Result<(), String>,
    /// Finished, but something was left as it is (changed since Warden set
    /// it, or gone from this PC): what, and why.
    pub note: Option<String>,
}

/// What a switch does to the PC (Warden's engine; a fake in tests).
pub trait Switcher {
    /// Apply (`true`) or undo (`false`) one setting.
    fn run(&mut self, id: &str, apply: bool) -> Result<(), String>;
    fn status(&mut self, id: &str) -> Status;
    /// Does Warden still hold the original value of this setting?
    fn held(&mut self, id: &str) -> bool;
    /// No more changes can be made now (Windows' prompt was refused).
    fn unreachable(&mut self) -> bool;
    /// The power plan was just changed: `steps`, which turn on settings stored
    /// in the active plan, planned again from what that plan has now.
    fn recheck(&mut self, steps: Vec<Step>) -> Vec<Step>;
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecReport {
    pub results: Vec<StepResult>,
    /// Steps not attempted because an earlier one failed.
    pub not_attempted: Vec<&'static str>,
    /// Every step as it was in the end (some are planned again on the way).
    pub steps: Vec<Step>,
}

impl ExecReport {
    pub fn succeeded(&self) -> bool {
        self.not_attempted.is_empty() && self.results.iter().all(|r| r.result.is_ok())
    }
}

/// Run the Apply/Revert steps in order. A change is verified by reading the
/// state back; one that failed or can't be verified stops the run, so a
/// profile is never reported as switched when it wasn't. An undo is judged by
/// Warden's record: once that is used up it is done, also when the value was
/// kept because it changed since. An undo that failed doesn't stop the
/// others. Steps already done stay done (each has its own backup and History
/// entry and can be reverted). Another power plan has its own processor and
/// Wi-Fi settings, so later steps that turn those on are planned again.
pub fn execute(steps: &[Step], io: &mut impl Switcher) -> ExecReport {
    let mut results = Vec::new();
    let mut steps = steps.to_vec();
    for i in 0..steps.len() {
        if !steps[i].changes() {
            continue;
        }
        let s = steps[i].clone();
        let apply = s.action == StepAction::Apply;
        let r = io.run(s.id, apply);
        let (result, note) = match (r, apply) {
            (Ok(()), true) => match io.status(s.id) {
                Status::Applied => (Ok(()), None),
                now => (Err(format!("Windows doesn't report the expected state afterwards ({now:?}).")), None),
            },
            (Ok(()), false) if io.held(s.id) => {
                (Err("Warden still holds the original value afterwards, so it may not be back.".into()), None)
            }
            (Ok(()), false) => (Ok(()), None),
            (Err(e), false) if !io.held(s.id) => (Ok(()), Some(e)),
            (Err(e), _) => (Err(e), None),
        };
        let stop = result.is_err() && (apply || io.unreachable());
        results.push(StepResult { id: s.id, name: s.name, action: s.action, result, note });
        if stop {
            let not_attempted = steps[i + 1..].iter().filter(|s| s.changes()).map(|s| s.id).collect();
            return ExecReport { results, not_attempted, steps };
        }
        if s.id == "power_plan" {
            let later = steps[i + 1..].iter().filter(|s| follows_power_plan(s)).cloned().collect();
            for new in io.recheck(later) {
                if let Some(old) = steps[i + 1..].iter_mut().find(|s| s.id == new.id) {
                    *old = new;
                }
            }
        }
    }
    ExecReport { results, not_attempted: Vec::new(), steps }
}

/// A step that turns on a setting stored in the active power plan.
fn follows_power_plan(s: &Step) -> bool {
    s.want && crate::corrections::in_power_plan(s.id)
}

/// Will [`execute`] plan some of these steps again after the power plan changes?
pub fn rechecks_power(steps: &[Step]) -> bool {
    steps.iter().any(|s| s.id == "power_plan" && s.changes()) && steps.iter().any(follows_power_plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(pairs: &[(&'static str, Status)]) -> HashMap<&'static str, Status> {
        let mut m: HashMap<&'static str, Status> = tweaks::all().iter().map(|t| (t.id, Status::NotApplied)).collect();
        for (k, v) in pairs {
            m.insert(k, *v);
        }
        m
    }

    fn input<'a>(
        s: &'a HashMap<&'static str, Status>,
        o: &'a HashSet<&'static str>,
        recs: &'a [Recommendation],
        include: bool,
        none: &'a HashSet<String>,
    ) -> PlanInput<'a> {
        static NOWHERE: std::sync::LazyLock<HashMap<&'static str, Elsewhere>> = std::sync::LazyLock::new(HashMap::new);
        PlanInput {
            statuses: s,
            owned: o,
            elsewhere: &NOWHERE,
            recs,
            facts: None,
            builtin: false,
            include_changed: include,
            blocked: &[],
            overridden: none,
        }
    }

    fn step<'a>(p: &'a [Step], id: &str) -> &'a Step {
        p.iter().find(|s| s.id == id).unwrap()
    }

    #[test]
    fn corrections_act_only_while_their_problem_is_present() {
        use crate::corrections::{BOOST, TRIM};
        let comp = builtins().into_iter().find(|m| m.id == "competitive").unwrap();
        let stock = builtins().into_iter().find(|m| m.id == "stock").unwrap();
        let none = HashSet::new();
        let no_owned = HashSet::new();
        // Nothing wrong: Applied means "no problem", so the profile keeps it.
        let fine = st(&[(BOOST, Status::Applied), (TRIM, Status::Applied)]);
        let p = plan(&comp.settings, &input(&fine, &no_owned, &[], false, &none));
        assert_eq!(step(&p, BOOST).action, StepAction::Keep);
        assert_eq!(step(&p, TRIM).action, StepAction::Keep);
        // Problem present: the profile corrects it.
        let wrong = st(&[(BOOST, Status::NotApplied)]);
        let p = plan(&comp.settings, &input(&wrong, &no_owned, &[], false, &none));
        assert_eq!(step(&p, BOOST).action, StepAction::Apply);
        // Laptop: the engine marks it Unsupported, so the profile skips it.
        let rec = [Recommendation { id: BOOST, status: RecStatus::Unsupported, reasons: vec!["laptop".into()] }];
        let p = plan(&comp.settings, &input(&wrong, &no_owned, &rec, false, &none));
        assert_eq!(step(&p, BOOST).action, StepAction::Skip);
        // Stock reverts a correction Warden applied, and leaves alone one it didn't.
        let owned: HashSet<&'static str> = [BOOST].into_iter().collect();
        let p = plan(&stock.settings, &input(&fine, &owned, &[], false, &none));
        assert_eq!(step(&p, BOOST).action, StepAction::Revert);
        assert_eq!(step(&p, TRIM).action, StepAction::Keep);
    }

    #[test]
    fn builtins_are_complete_and_never_experimental() {
        let ids: Vec<&str> = tweaks::all().iter().map(|t| t.id).collect();
        for m in builtins() {
            for id in &ids {
                let left_alone = match *id {
                    crate::corrections::OFFLOADS => m.id != "stock",
                    "nic_eee_off" => m.id == "competitive",
                    _ => false,
                };
                assert_eq!(m.settings.contains_key(*id), !left_alone, "{}: {id}", m.id);
            }
            assert_eq!(m.settings.get("nic_im_off"), Some(&false), "{}: no experimental tweaks", m.id);
            for t in tweaks::all().iter().filter(|t| t.tier.needs_opt_in()) {
                assert_eq!(m.settings.get(t.id), Some(&false), "{}: no Performance Experimental tweaks", m.id);
            }
        }
        let stock = builtins().into_iter().find(|m| m.id == "stock").unwrap();
        assert!(stock.settings.values().all(|v| !v));
    }

    /// Undoing the offload correction turns offloads off again and restarts
    /// the adapter: only Stock (and the user's own choice) does that.
    #[test]
    fn only_stock_undoes_the_offload_correction() {
        use crate::corrections::OFFLOADS;
        let none = HashSet::new();
        let owned: HashSet<&'static str> = [OFFLOADS].into_iter().collect();
        for status in [Status::Applied, Status::NotApplied] {
            let s = st(&[(OFFLOADS, status)]);
            for id in ["competitive", "balanced"] {
                let wanted = ProfileStore::default().effective(id).unwrap();
                let p = plan(&wanted, &input(&s, &owned, &[], true, &none));
                assert!(p.iter().all(|x| x.id != OFFLOADS), "{id} leaves it alone");
            }
        }
        let s = st(&[(OFFLOADS, Status::Applied)]);
        let stock = ProfileStore::default().effective("stock").unwrap();
        assert_eq!(step(&plan(&stock, &input(&s, &owned, &[], false, &none)), OFFLOADS).action, StepAction::Revert);
        // Going back to the configuration before a switch keeps it as well.
        let before = snapshot(&s, &owned, &HashMap::new());
        assert_eq!(
            step(&plan(&before.settings, &input(&s, &owned, &[], false, &none)), OFFLOADS).action,
            StepAction::Keep
        );
    }

    #[test]
    fn profiles_never_apply_performance_experimental_but_keep_and_revert_them() {
        let none = HashSet::new();
        let mut wanted = ProfileStore::default().effective("balanced").unwrap();
        wanted.insert("nic_im_off".into(), true);
        // Not on yet: a profile (even a custom one) never turns it on.
        let s = st(&[]);
        let owned = HashSet::new();
        let p = plan(&wanted, &input(&s, &owned, &[], true, &none));
        let im = step(&p, "nic_im_off");
        assert_eq!(im.action, StepAction::Skip);
        assert!(im.reason.contains("Performance Experimental"));
        // Already on after the user's own opt-in: kept as is.
        let s = st(&[("nic_im_off", Status::Applied)]);
        let owned: HashSet<&'static str> = ["nic_im_off"].into_iter().collect();
        assert_eq!(step(&plan(&wanted, &input(&s, &owned, &[], false, &none)), "nic_im_off").action, StepAction::Keep);
        // A profile that doesn't want it reverts Warden's change.
        let stock = ProfileStore::default().effective("stock").unwrap();
        assert_eq!(step(&plan(&stock, &input(&s, &owned, &[], false, &none)), "nic_im_off").action, StepAction::Revert);
    }

    #[test]
    fn stock_reverts_only_what_warden_changed() {
        let s = st(&[("game_mode", Status::Applied), ("hags", Status::Applied)]);
        let owned: HashSet<&'static str> = ["hags"].into_iter().collect();
        let none = HashSet::new();
        let stock = ProfileStore::default().effective("stock").unwrap();
        let p = plan(&stock, &input(&s, &owned, &[], false, &none));
        assert_eq!(step(&p, "hags").action, StepAction::Revert);
        assert_eq!(step(&p, "game_mode").action, StepAction::Keep, "set by Windows/the user: untouched");
        assert!(p.iter().all(|x| x.action != StepAction::Apply));
    }

    #[test]
    fn external_changes_are_conflicts_not_overwritten() {
        let s = st(&[("game_dvr_off", Status::NotApplied)]);
        let owned: HashSet<&'static str> = ["game_dvr_off"].into_iter().collect();
        let none = HashSet::new();
        let comp = ProfileStore::default().effective("competitive").unwrap();
        let p = plan(&comp, &input(&s, &owned, &[], false, &none));
        let g = step(&p, "game_dvr_off");
        assert_eq!((g.action, g.conflict), (StepAction::Skip, true));
        let p = plan(&comp, &input(&s, &owned, &[], true, &none));
        assert_eq!(step(&p, "game_dvr_off").action, StepAction::Apply, "only when the user includes it");
    }

    #[test]
    fn hardware_unsuitable_and_unknown_are_skipped() {
        let s = st(&[("nic_rss_on", Status::Unsupported), ("hags", Status::Unknown)]);
        let owned = HashSet::new();
        let recs = vec![Recommendation {
            id: "fix_wifi_power",
            status: RecStatus::Unsupported,
            reasons: vec!["no Wi-Fi".into()],
        }];
        let none = HashSet::new();
        let comp = ProfileStore::default().effective("competitive").unwrap();
        let p = plan(&comp, &input(&s, &owned, &recs, false, &none));
        assert_eq!(step(&p, "fix_wifi_power").action, StepAction::Skip);
        assert_eq!(step(&p, "fix_wifi_power").reason, "no Wi-Fi");
        assert_eq!(step(&p, "nic_rss_on").action, StepAction::Skip);
        assert_eq!(step(&p, "hags").action, StepAction::Skip);
        assert_eq!(step(&p, "game_mode").action, StepAction::Apply);
    }

    #[test]
    fn overrides_are_kept_apart_and_dropped_when_equal() {
        let mut store = ProfileStore::default();
        store.set_override("balanced", "hags", Some(true));
        assert_eq!(store.effective("balanced").unwrap().get("hags"), Some(&true));
        assert_eq!(store.get("balanced").unwrap().settings.get("hags"), Some(&false), "profile itself unchanged");
        // Asking for GPU scheduling in Competitive counts, although it's in the profile.
        store.set_override("competitive", "hags", Some(true));
        assert_eq!(store.overrides["competitive"].get("hags"), Some(&true));
        store.set_override("competitive", "hags", None);
        assert!(!store.overrides.contains_key("competitive"));
        store.set_override("balanced", "hags", Some(false));
        assert!(store.overrides.is_empty(), "equal to the profile: not stored");
    }

    #[test]
    fn custom_profiles_get_unique_ids_and_ignore_unknown_tweaks() {
        let mut store = ProfileStore::default();
        let mut s = BTreeMap::new();
        s.insert("game_mode".to_string(), true);
        s.insert("made_up".to_string(), true);
        let a = store.add_custom("My setup", s.clone()).unwrap();
        let b = store.add_custom("My setup", s).unwrap();
        assert_eq!((a.as_str(), b.as_str()), ("custom-my-setup", "custom-my-setup-2"));
        assert!(!store.get(&a).unwrap().settings.contains_key("made_up"));
        assert!(store.add_custom("   ", BTreeMap::new()).is_err());
        // 40 characters, whatever the alphabet.
        assert!(store.add_custom(&"ж".repeat(40), BTreeMap::new()).is_ok());
        assert!(store.add_custom(&"ж".repeat(41), BTreeMap::new()).is_err());
        store.active = Some(a.clone());
        assert!(store.delete_custom(&a));
        assert_eq!(store.active, None);
    }

    #[test]
    fn execution_stops_at_the_first_failure_and_never_reports_success() {
        let s = st(&[]);
        let owned = HashSet::new();
        let none = HashSet::new();
        let comp = ProfileStore::default().effective("balanced").unwrap();
        let p = plan(&comp, &input(&s, &owned, &[], false, &none));
        let applies: Vec<&str> = p.iter().filter(|x| x.action == StepAction::Apply).map(|x| x.id).collect();
        assert!(applies.len() >= 2);
        // First apply works, second fails.
        let r = execute(&p, &mut Fake { fail: vec![2], ..Fake::new(Status::Applied) });
        assert!(!r.succeeded());
        assert_eq!(r.results.len(), 2);
        assert!(r.results[1].result.is_err());
        assert_eq!(r.not_attempted.len(), applies.len() - 2);
        // A write that "succeeds" but doesn't verify is a failure too.
        let r = execute(&p, &mut Fake::new(Status::NotApplied));
        assert!(!r.succeeded());
        assert!(r.results[0].result.as_ref().unwrap_err().contains("expected state"));
        // Everything fine.
        assert!(execute(&p, &mut Fake::new(Status::Applied)).succeeded());
    }

    /// Answers for [`execute`]: which runs fail (counted from 1), and which
    /// settings keep their record.
    struct Fake {
        status: Status,
        ran: usize,
        fail: Vec<usize>,
        held: Vec<&'static str>,
        unreachable: bool,
    }

    impl Fake {
        fn new(status: Status) -> Fake {
            Fake { status, ran: 0, fail: Vec::new(), held: Vec::new(), unreachable: false }
        }
    }

    impl Switcher for Fake {
        fn run(&mut self, _: &str, _: bool) -> Result<(), String> {
            self.ran += 1;
            if self.fail.contains(&self.ran) {
                Err("write failed".into())
            } else {
                Ok(())
            }
        }
        fn status(&mut self, _: &str) -> Status {
            self.status
        }
        fn held(&mut self, id: &str) -> bool {
            self.held.contains(&id)
        }
        fn unreachable(&mut self) -> bool {
            self.unreachable
        }
        fn recheck(&mut self, steps: Vec<Step>) -> Vec<Step> {
            steps
        }
    }

    /// Undoing Warden's power plan brings back the user's own, whose processor
    /// limits didn't show until then: the same switch corrects them.
    #[test]
    fn a_power_plan_change_rechecks_the_settings_stored_in_it() {
        use crate::corrections::{BOOST, EPP};
        /// What ran. The plan that comes back has boost off.
        struct OldPlan(Vec<String>);
        impl Switcher for OldPlan {
            fn run(&mut self, id: &str, _: bool) -> Result<(), String> {
                self.0.push(id.into());
                Ok(())
            }
            fn status(&mut self, _: &str) -> Status {
                Status::Applied
            }
            fn held(&mut self, _: &str) -> bool {
                false
            }
            fn unreachable(&mut self) -> bool {
                false
            }
            fn recheck(&mut self, mut steps: Vec<Step>) -> Vec<Step> {
                assert_eq!(self.0, ["power_plan"], "right after the power plan");
                assert_eq!(steps.iter().map(|s| s.id).collect::<Vec<_>>(), [BOOST, EPP], "only what it holds");
                steps[0].action = StepAction::Apply;
                (steps[1].action, steps[1].reason) = (StepAction::Skip, "why".into());
                steps
            }
        }
        let map = |v: &[(&str, bool)]| v.iter().map(|(k, on)| (k.to_string(), *on)).collect::<BTreeMap<_, _>>();
        // On Warden's plan nothing is wrong, so only the plan itself is undone.
        let on = ["power_plan", BOOST, EPP, "game_mode"].map(|id| (id, Status::Applied));
        let s = st(&on);
        let owned: HashSet<&'static str> = ["power_plan"].into_iter().collect();
        let none = HashSet::new();
        let wanted = map(&[("power_plan", false), (BOOST, true), (EPP, true), ("game_mode", true)]);
        let p = plan(&wanted, &input(&s, &owned, &[], false, &none));
        assert_eq!(p.iter().filter(|x| x.changes()).count(), 1);
        assert!(rechecks_power(&p));
        let mut io = OldPlan(Vec::new());
        let r = execute(&p, &mut io);
        assert_eq!(io.0, ["power_plan", BOOST]);
        assert!(r.succeeded() && r.results.len() == 2);
        assert_eq!(step(&r.steps, EPP).reason, "why", "reported as skipped");
        // Undoing a correction works from Warden's record: not planned again.
        let undo = map(&[("power_plan", false), (BOOST, false)]);
        assert!(!rechecks_power(&plan(&undo, &input(&s, &owned, &[], false, &none))));
    }

    /// Stock undoes everything Warden holds a record of, whatever the setting
    /// reads now, and one undo that fails or leaves a value alone doesn't
    /// keep the others from being undone.
    #[test]
    fn stock_undoes_every_record_and_finishes() {
        let none = HashSet::new();
        let s = st(&[
            ("game_mode", Status::Applied),
            ("hags", Status::Unsupported),
            ("nagle_off", Status::Unknown),
            ("network_throttling", Status::NotApplied),
            ("nic_eee_off", Status::Partial),
        ]);
        let ids = ["game_mode", "hags", "nagle_off", "network_throttling", "nic_eee_off"];
        let owned: HashSet<&'static str> = ids.into_iter().collect();
        let stock = ProfileStore::default().effective("stock").unwrap();
        let p = plan(&stock, &input(&s, &owned, &[], false, &none));
        for id in ids {
            assert_eq!(step(&p, id).action, StepAction::Revert, "{id}");
        }
        assert!(step(&p, "nagle_off").reason.contains("stays as it is"));
        assert!(p.iter().filter(|x| !ids.contains(&x.id)).all(|x| x.action == StepAction::Keep));

        // One leaves a value the user changed (its record is used up): not a failure.
        let r = execute(&p, &mut Fake { fail: vec![2], ..Fake::new(Status::Applied) });
        assert!(r.succeeded(), "{r:?}");
        assert_eq!(r.results.iter().filter(|x| x.note.is_some()).count(), 1);
        // One fails and keeps its record: the others are still undone, and it's reported.
        let third = r.results[2].id;
        let r = execute(&p, &mut Fake { fail: vec![3], held: vec![third], ..Fake::new(Status::Applied) });
        assert!(!r.succeeded() && r.not_attempted.is_empty());
        assert_eq!(r.results.iter().filter(|x| x.result.is_err()).map(|x| x.id).collect::<Vec<_>>(), [third]);
        // An undo that reports success while Warden still holds the original isn't believed.
        let r = execute(&p, &mut Fake { held: vec![third], ..Fake::new(Status::NotApplied) });
        assert!(!r.succeeded());
        // Windows' prompt was refused: stop, rather than fail each one.
        let first = r.results[0].id;
        let mut io = Fake { fail: vec![1], held: vec![first], unreachable: true, ..Fake::new(Status::Applied) };
        let r = execute(&p, &mut io);
        assert_eq!((r.results.len(), r.not_attempted.len()), (1, ids.len() - 1));
    }

    #[test]
    fn store_round_trip_and_safety() {
        let dir = std::env::temp_dir().join(format!("warden-prof-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("profiles.json");
        let mut s = ProfileStore::default();
        s.add_custom("Test", BTreeMap::new()).unwrap();
        s.save_to(&path).unwrap();
        let back = ProfileStore::load_from(&path);
        assert_eq!(back.custom.len(), 1);
        assert_eq!(back.version, PROFILES_VERSION);
        std::fs::write(&path, r#"{"version": 99, "custom": []}"#).unwrap();
        let newer = ProfileStore::load_from(&path);
        assert!(newer.read_only && newer.save_to(&path).is_err());
        std::fs::write(&path, "{ not json").unwrap();
        let bad = ProfileStore::load_from(&path);
        assert!(bad.restarted && !bad.unreadable);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json", "only a save replaces it");
        bad.save_to(&path).unwrap();
        let copy = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .find(|e| e.file_name().to_string_lossy().starts_with("profiles.corrupt-"));
        assert_eq!(std::fs::read_to_string(copy.unwrap().path()).unwrap(), "{ not json", "the damaged one is kept");
        assert!(!ProfileStore::load_from(&path).restarted, "said once");
        // A newer format this version can't parse is not damaged.
        std::fs::write(&path, r#"{"version": 99, "custom": {"a": 1}}"#).unwrap();
        let newer = ProfileStore::load_from(&path);
        assert!(newer.read_only && !newer.restarted && newer.save_to(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interrupted_switch_keeps_the_earlier_configuration_as_previous() {
        let dir = std::env::temp_dir().join(format!("warden-prof-c7-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("profiles.json");
        let before = manifest("previous", "Before", "", &["hags"]);
        let older = manifest("previous", "Older", "", &[]);

        // Crash after begin_switch: the file still says "switching".
        let mut s =
            ProfileStore { active: Some("balanced".into()), previous: Some(older.clone()), ..Default::default() };
        s.begin_switch("competitive", before.clone());
        s.save_to(&path).unwrap();
        let back = ProfileStore::load_from(&path);
        assert_eq!(back.interrupted.as_deref(), Some("competitive"));
        assert_eq!(back.previous.as_ref(), Some(&before), "the configuration before the switch is Previous");
        assert_eq!(back.active, None, "no profile is called active after a partial switch");
        assert!(back.switching.is_none());
        // Saved again, the fold is permanent and loads clean.
        back.save_to(&path).unwrap();
        let again = ProfileStore::load_from(&path);
        assert_eq!(again.interrupted, None);
        assert_eq!(again.previous.as_ref(), Some(&before));

        // An interrupted switch BACK to Previous keeps Previous as it was.
        let mut s = ProfileStore { previous: Some(older.clone()), ..Default::default() };
        s.begin_switch("previous", before.clone());
        s.save_to(&path).unwrap();
        assert_eq!(ProfileStore::load_from(&path).previous.as_ref(), Some(&older));

        // Older versions' files (no "switching" field) load as before.
        std::fs::write(&path, r#"{"version": 1, "custom": [], "active": "stock"}"#).unwrap();
        let old = ProfileStore::load_from(&path);
        assert_eq!(old.active.as_deref(), Some("stock"));
        assert_eq!(old.interrupted, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn finished_switch_records_previous_and_active() {
        let before = manifest("previous", "Before", "", &["hags"]);
        let older = manifest("previous", "Older", "", &[]);
        // Complete.
        let mut s = ProfileStore { previous: Some(older.clone()), ..Default::default() };
        s.begin_switch("competitive", before.clone());
        s.finish_switch(true, true);
        assert_eq!(
            (s.active.as_deref(), s.previous.as_ref(), s.switching.is_none()),
            (Some("competitive"), Some(&before), true)
        );
        // Partial: Previous recorded, nothing called active.
        let mut s = ProfileStore { active: Some("stock".into()), ..Default::default() };
        s.begin_switch("competitive", before.clone());
        s.finish_switch(true, false);
        assert_eq!((s.active.as_deref(), s.previous.as_ref()), (None, Some(&before)));
        // Nothing done: everything as it was.
        let mut s = ProfileStore { active: Some("stock".into()), previous: Some(older.clone()), ..Default::default() };
        s.begin_switch("competitive", before.clone());
        s.finish_switch(false, false);
        assert_eq!(
            (s.active.as_deref(), s.previous.as_ref(), s.switching.is_none()),
            (Some("stock"), Some(&older), true)
        );
        // Back to Previous: Previous is kept, no profile active.
        let mut s = ProfileStore { previous: Some(older.clone()), ..Default::default() };
        s.begin_switch("previous", before);
        s.finish_switch(true, true);
        assert_eq!((s.active.as_deref(), s.previous.as_ref()), (None, Some(&older)));
    }

    /// Until a switch finishes, Previous keeps the settings from before the
    /// first one that stopped halfway, across restarts and retries.
    #[test]
    fn an_unfinished_switch_keeps_previous_until_one_finishes() {
        let dir = std::env::temp_dir().join(format!("warden-prof-half-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("profiles.json");
        let whole = manifest("previous", "Whole", "", &["hags"]);
        let mix = manifest("previous", "Mix", "", &["game_mode"]);
        let reload = |s: &ProfileStore| {
            s.save_to(&path).unwrap();
            ProfileStore::load_from(&path)
        };
        let half = || {
            let mut s = ProfileStore::default();
            s.begin_switch("competitive", whole.clone());
            s.finish_switch(true, false);
            reload(&s)
        };
        // Retried and interrupted, then retried and finished.
        let mut s = half();
        s.begin_switch("competitive", mix.clone());
        let mut s = reload(&s);
        assert_eq!(s.interrupted.as_deref(), Some("competitive"));
        assert_eq!(s.previous.as_ref(), Some(&whole));
        s.begin_switch("competitive", mix.clone());
        s.finish_switch(true, true);
        assert_eq!((s.previous.as_ref(), s.incomplete), (Some(&whole), false));
        // Finished: the next switch replaces Previous again.
        s.begin_switch("stock", mix.clone());
        s.finish_switch(true, true);
        assert_eq!(s.previous.as_ref(), Some(&mix));
        assert!(!serde_json::to_string(&s).unwrap().contains("incomplete"), "written only while it says something");

        // Another profile, finished.
        let mut s = half();
        s.begin_switch("balanced", mix.clone());
        s.finish_switch(true, true);
        assert_eq!((s.previous.as_ref(), s.active.as_deref()), (Some(&whole), Some("balanced")));

        // Back to Previous fails halfway: still unfinished. Then it works.
        let mut s = half();
        s.begin_switch("previous", mix.clone());
        s.finish_switch(true, false);
        let mut s = reload(&s);
        assert!(s.incomplete);
        s.begin_switch("previous", mix.clone());
        s.finish_switch(true, true);
        assert_eq!((s.previous.as_ref(), s.incomplete), (Some(&whole), false));

        // Nothing could be changed: as it was.
        let mut s = half();
        s.begin_switch("stock", mix.clone());
        s.finish_switch(false, false);
        assert_eq!((s.previous.as_ref(), s.incomplete), (Some(&whole), true));

        // Warden 0.9.0 was cut short: its "switching" counts as unfinished.
        let mut s = ProfileStore::default();
        s.begin_switch("competitive", whole.clone());
        let mut s = reload(&s);
        assert!(s.incomplete);
        s.begin_switch("competitive", mix.clone());
        s.finish_switch(true, true);
        assert_eq!(s.previous.as_ref(), Some(&whole));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 0.8 research: Experimental tweaks (power_plan, network_throttling,
    /// nagle_off) are in no built-in profile; the network corrections are.
    #[test]
    fn builtin_membership_follows_the_08_classifications() {
        let get = |id: &str| builtins().into_iter().find(|m| m.id == id).unwrap();
        for m in builtins() {
            for t in tweaks::all().iter().filter(|t| t.class == tweaks::TweakClass::Experimental) {
                assert_eq!(m.settings.get(t.id), Some(&false), "{}: {} is Experimental", m.id, t.id);
            }
            for id in ["power_plan", "network_throttling", "nagle_off"] {
                assert_eq!(m.settings.get(id), Some(&false), "{}: {id}", m.id);
            }
        }
        let comp = get("competitive");
        for id in ["fix_tcp_defaults", "fix_wifi_power", "game_dvr_off", "hags"] {
            assert_eq!(comp.settings.get(id), Some(&true), "competitive: {id}");
        }
        let bal = get("balanced");
        assert_eq!(bal.settings.get("fix_tcp_defaults"), Some(&true));
        assert_eq!(bal.settings.get("fix_wifi_power"), Some(&false));
        assert!(!comp.description.contains("high-performance plan"));
    }

    /// Nothing to gain (background recording already off, HAGS on by the
    /// driver's default): a profile keeps it and never writes.
    #[test]
    fn nothing_to_gain_is_kept_not_applied() {
        let none = HashSet::new();
        let owned = HashSet::new();
        let s = st(&[("hags", Status::WindowsDefault), ("game_dvr_off", Status::Applied)]);
        let recs = vec![Recommendation {
            id: "hags",
            status: RecStatus::AlreadyConfigured,
            reasons: vec!["Your graphics driver turns it on by default.".into()],
        }];
        let comp = ProfileStore::default().effective("competitive").unwrap();
        let p = plan(&comp, &input(&s, &owned, &recs, false, &none));
        let h = step(&p, "hags");
        assert_eq!(h.action, StepAction::Keep);
        assert!(h.reason.contains("by default"), "{}", h.reason);
        assert_eq!(step(&p, "game_dvr_off").action, StepAction::Keep);
        // Background recording on: applied.
        let s = st(&[("game_dvr_off", Status::NotApplied)]);
        assert_eq!(step(&plan(&comp, &input(&s, &owned, &[], false, &none)), "game_dvr_off").action, StepAction::Apply);
    }

    #[test]
    fn snapshot_captures_only_wardens_applied_changes() {
        let s = st(&[("game_mode", Status::Applied), ("hags", Status::Applied)]);
        let owned: HashSet<&'static str> = ["hags"].into_iter().collect();
        let m = snapshot(&s, &owned, &HashMap::new());
        assert_eq!(m.settings.get("hags"), Some(&true));
        assert_eq!(m.settings.get("game_mode"), Some(&false));
    }

    /// Going back to Previous never undoes a setting only because Warden
    /// couldn't tell how it stood when the switch started.
    #[test]
    fn previous_leaves_out_what_it_cant_tell() {
        let s = st(&[
            ("game_mode", Status::Unknown),
            ("hags", Status::Unsupported),
            ("nic_rss_on", Status::Partial),
            ("nagle_off", Status::NotApplied),
            ("game_dvr_off", Status::NotApplied),
            ("windowed_opt", Status::Unknown),
        ]);
        let owned: HashSet<&'static str> =
            ["game_mode", "hags", "nic_rss_on", "nagle_off", "game_dvr_off"].into_iter().collect();
        // On elsewhere, on some of the adapters, or one of them can't be read.
        for there in [Status::Applied, Status::Partial, Status::Unknown, Status::Unsupported] {
            let m = snapshot(&s, &owned, &HashMap::from([("nagle_off", there)]));
            assert_eq!(m.settings.get("nagle_off"), None, "{there:?}");
        }
        let m = snapshot(&s, &owned, &HashMap::from([("nagle_off", Status::NotApplied)]));
        assert_eq!(m.settings.get("nagle_off"), Some(&false));
        for id in ["game_mode", "hags", "nic_rss_on"] {
            assert_eq!(m.settings.get(id), None, "{id}");
        }
        assert_eq!(m.settings.get("game_dvr_off"), Some(&false), "changed outside Warden: off before the switch");
        assert_eq!(m.settings.get("windowed_opt"), Some(&false), "never Warden's");
        // Readable again when going back: still not undone.
        let (now, none) = (st(&[("game_mode", Status::Applied)]), HashSet::new());
        let p = plan(&m.settings, &input(&now, &owned, &[], false, &none));
        assert!(p.iter().all(|x| x.id != "game_mode"));
    }

    /// A change that still holds on another adapter or in another power plan
    /// isn't a conflict. Adapters each have their own record, so the one in
    /// use is set too; the backup holds one power plan, so that is skipped.
    #[test]
    fn a_change_that_holds_elsewhere_is_no_conflict() {
        use crate::corrections::{BOOST, EPP};
        let none = HashSet::new();
        let ids = ["nagle_off", "nic_rss_on", BOOST, EPP, "game_mode"];
        let owned: HashSet<&'static str> = ids.into_iter().collect();
        let s = st(&[("nic_rss_on", Status::Partial)]);
        let elsewhere = HashMap::from([
            ("nagle_off", Elsewhere::OtherAdapter),
            ("nic_rss_on", Elsewhere::NotEveryAdapter),
            (BOOST, Elsewhere::OtherPlan),
            (EPP, Elsewhere::PlanGone),
        ]);
        let wanted: BTreeMap<String, bool> = ids.iter().map(|id| (id.to_string(), true)).collect();
        for include in [false, true] {
            let p = plan(&wanted, &PlanInput { elsewhere: &elsewhere, ..input(&s, &owned, &[], include, &none) });
            for (id, action, says) in [
                ("nagle_off", StepAction::Apply, "sets it on the one in use too"),
                ("nic_rss_on", StepAction::Apply, "sets it on the one in use too"),
                (BOOST, StepAction::Skip, "another power plan"),
                (EPP, StepAction::Skip, "no longer exists"),
            ] {
                let x = step(&p, id);
                assert_eq!((x.action, x.conflict), (action, false), "{id}");
                assert!(x.reason.contains(says) && !x.reason.contains("outside Warden"), "{id}: {}", x.reason);
            }
            assert_eq!(step(&p, "game_mode").conflict, !include, "really changed outside: as before");
        }
    }

    /// A choice made on Previous doesn't outlive the settings it was made for.
    #[test]
    fn a_new_previous_starts_without_overrides() {
        let mut s = ProfileStore { previous: Some(manifest("previous", "Old", "", &["hags"])), ..Default::default() };
        s.set_override("previous", "hags", Some(false));
        s.set_override("competitive", "game_mode", Some(false));
        s.begin_switch("competitive", manifest("previous", "New", "", &["hags"]));
        s.finish_switch(true, true);
        assert_eq!(s.effective("previous").unwrap().get("hags"), Some(&true));
        assert!(s.overrides.contains_key("competitive"));
    }

    /// GPU scheduling from Warden's own profile: only for a card with a known
    /// benefit, and never over an explicit off. The user's own choices hold.
    #[test]
    fn competitive_turns_gpu_scheduling_on_only_where_it_helps() {
        let facts = |name: &str| HwFacts {
            gpus: vec![crate::hw::GpuFacts {
                vendor: crate::hw::gpu_vendor(name),
                name: name.into(),
                driver_raw: None,
                driver_vendor_version: None,
                driver_date: None,
            }],
            ..Default::default()
        };
        let (rtx40, rtx30) = (facts("NVIDIA GeForce RTX 4070"), facts("NVIDIA GeForce RTX 3080"));
        let (none, not_owned) = (HashSet::new(), HashSet::new());
        let comp = ProfileStore::default().effective("competitive").unwrap();
        let run = |f: Option<&HwFacts>, now: Status, builtin: bool, overridden: &HashSet<String>| {
            let s = st(&[("hags", now)]);
            let i = PlanInput { facts: f, builtin, overridden, ..input(&s, &not_owned, &[], false, &none) };
            let p = plan(&comp, &i);
            (step(&p, "hags").action, step(&p, "hags").reason.clone())
        };
        use Status::{Applied, NotApplied, WindowsDefault};
        assert_eq!(run(Some(&rtx40), WindowsDefault, true, &none).0, StepAction::Apply);
        for f in [Some(&rtx30), None] {
            let (action, why) = run(f, WindowsDefault, true, &none);
            assert_eq!(action, StepAction::Skip);
            assert!(why.contains("Left as it is"), "{why}");
        }
        assert_eq!(run(Some(&rtx30), Applied, true, &none).0, StepAction::Keep, "on already: never turned off");
        let (action, why) = run(Some(&rtx40), NotApplied, true, &none);
        assert_eq!(action, StepAction::Skip);
        assert!(why.contains("Turned off in Windows"), "{why}");
        // An override, a custom profile or Previous.
        let mine: HashSet<String> = ["hags".to_string()].into();
        assert_eq!(run(Some(&rtx30), WindowsDefault, true, &mine).0, StepAction::Apply);
        assert_eq!(run(Some(&rtx30), WindowsDefault, false, &none).0, StepAction::Apply);
    }

    /// Off through Warden (0.9.0's Competitive did that): Competitive leaves
    /// it, Balanced and Stock put it back.
    #[test]
    fn competitive_leaves_energy_efficient_ethernet_alone() {
        let none = HashSet::new();
        let owned: HashSet<&'static str> = ["nic_eee_off"].into_iter().collect();
        let s = st(&[("nic_eee_off", Status::Applied)]);
        let action = |id: &str| {
            let wanted = ProfileStore::default().effective(id).unwrap();
            let p = plan(&wanted, &input(&s, &owned, &[], false, &none));
            p.iter().find(|x| x.id == "nic_eee_off").map(|x| x.action)
        };
        assert_eq!(action("competitive"), None);
        assert_eq!(action("balanced"), Some(StepAction::Revert));
        assert_eq!(action("stock"), Some(StepAction::Revert));
    }
}

/// Property tests (security review before 1.0): a damaged profiles file is
/// never saved over, and save → load round-trips. Every case uses its own
/// folder under the system temp folder.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn settings() -> impl Strategy<Value = BTreeMap<String, bool>> {
        proptest::collection::btree_map("[a-z_]{1,12}", any::<bool>(), 0..4)
    }

    fn manifest(id: impl Strategy<Value = String>) -> impl Strategy<Value = Manifest> {
        (id, any::<String>(), any::<String>(), settings()).prop_map(|(id, name, description, settings)| Manifest {
            id,
            name,
            description,
            settings,
        })
    }

    /// A store as Warden saves it: custom ids never built-in or blank, no
    /// switch in progress.
    fn store() -> impl Strategy<Value = ProfileStore> {
        (
            proptest::collection::vec(manifest("custom-[a-z0-9]{1,8}"), 0..3),
            proptest::option::of(any::<String>()),
            proptest::collection::btree_map(any::<String>(), settings(), 0..3),
            proptest::option::of(manifest(any::<String>())),
            any::<bool>(),
        )
            .prop_map(|(custom, active, overrides, previous, incomplete)| ProfileStore {
                version: PROFILES_VERSION,
                custom,
                active,
                overrides,
                previous,
                incomplete,
                ..Default::default()
            })
    }

    fn damaged_file() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..256),
            (store(), any::<proptest::sample::Index>(), any::<u8>(), any::<bool>()).prop_map(|(s, at, byte, cut)| {
                let mut v = serde_json::to_vec_pretty(&s).unwrap();
                let i = at.index(v.len());
                if cut {
                    v.truncate(i);
                } else {
                    v[i] = byte;
                }
                v
            }),
        ]
    }

    fn same(a: &ProfileStore, b: &ProfileStore) -> bool {
        (a.version, &a.custom, &a.active, &a.overrides, &a.previous, a.incomplete, &a.switching)
            == (b.version, &b.custom, &b.active, &b.overrides, &b.previous, b.incomplete, &b.switching)
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(128))]

        /// Loading never changes the file; one that doesn't parse is replaced
        /// only once an exact copy of it was kept.
        #[test]
        fn a_damaged_profiles_file_is_kept_before_a_new_one_is_saved(bytes in damaged_file()) {
            let dir = crate::util::proptest_dir("profiles");
            let p = dir.0.join("profiles.json");
            std::fs::write(&p, &bytes).unwrap();
            let s = ProfileStore::load_from(&p);
            prop_assert_eq!(std::fs::read(&p).unwrap(), bytes.clone(), "loading never changes the file");
            let parses = std::str::from_utf8(&bytes)
                .is_ok_and(|t| serde_json::from_str::<ProfileStore>(t.strip_prefix('\u{FEFF}').unwrap_or(t)).is_ok());
            if !parses {
                prop_assert!(s.restarted || s.read_only, "damaged, or from a newer Warden");
                prop_assert_eq!(s.save_to(&p).is_ok(), s.restarted);
                let kept = std::fs::read_dir(&dir.0).unwrap().flatten().any(|e| std::fs::read(e.path()).unwrap() == bytes);
                prop_assert!(kept);
            }
        }

        #[test]
        fn save_then_load_round_trips(s in store()) {
            let dir = crate::util::proptest_dir("profiles-rt");
            let p = dir.0.join("profiles.json");
            s.save_to(&p).unwrap();
            let back = ProfileStore::load_from(&p);
            prop_assert!(!back.unreadable && !back.read_only && back.interrupted.is_none());
            prop_assert!(same(&back, &s), "{:?}\n!=\n{:?}", back, s);
        }
    }
}
