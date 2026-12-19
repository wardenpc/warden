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

use crate::recommend::{RecStatus, Recommendation};
use crate::tweaks::{self, Status};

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
    /// C7: a switch in progress, saved before its first step. Still present
    /// when the file is loaded means the switch was interrupted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switching: Option<Switching>,
    /// Set by `load_from` when it folded an interrupted switch: that profile's name.
    #[serde(skip)]
    pub interrupted: Option<String>,
    #[serde(skip)]
    pub read_only: bool,
    #[serde(skip)]
    pub unreadable: bool,
}

// ---------------------------------------------------------------------------
// Built-in profiles
// ---------------------------------------------------------------------------

fn manifest(id: &str, name: &str, description: &str, on: &[&str]) -> Manifest {
    Manifest {
        id: id.into(),
        name: name.into(),
        description: description.into(),
        settings: tweaks::all().iter().map(|t| (t.id.to_string(), on.contains(&t.id))).collect(),
    }
}

pub fn builtins() -> Vec<Manifest> {
    vec![
        manifest(
            "competitive",
            "Competitive",
            "Recommended settings plus a few Advanced ones that may help in competitive games, each with its \
             trade-off. Settings that don't suit this PC (such as Wi-Fi power settings on a wired PC) are \
             skipped. Never includes Experimental or Performance Experimental settings.",
            &[
                "game_mode",
                "game_dvr_off",
                "windowed_opt",
                "hags",
                "nic_rss_on",
                "nic_eee_off",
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
            "Recommended settings that don't cost you a feature. Anything else Warden applied goes back to \
             your original values.",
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
            "Restores every setting Warden changed to its original value. Settings Warden never changed \
             are left alone.",
            &[],
        ),
    ]
}

impl ProfileStore {
    pub fn path() -> PathBuf {
        crate::util::data_dir().join("profiles.json")
    }

    pub fn load() -> ProfileStore {
        Self::load_from(&Self::path())
    }

    /// Never fails: missing -> empty; damaged -> a copy is kept and saving is
    /// refused; newer -> read-only.
    pub fn load_from(path: &Path) -> ProfileStore {
        let bytes = match crate::safe_fs::read_data_file(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ProfileStore::default(),
            Err(_) => return ProfileStore { unreadable: true, ..Default::default() },
        };
        // Not valid UTF-8: damaged, like unparsable JSON. Read lossily, its
        // text (a switch's record of what to put back) would be saved altered.
        let Ok(text) = String::from_utf8(bytes.clone()) else {
            crate::backup::preserve_damaged_once(path, &bytes);
            return ProfileStore { unreadable: true, ..Default::default() };
        };
        let text = crate::backup::strip_bom(text);
        match serde_json::from_str::<ProfileStore>(&text) {
            Ok(mut s) => {
                if s.version > PROFILES_VERSION {
                    s.read_only = true;
                }
                s.custom.retain(|m| !m.id.trim().is_empty() && !is_builtin(&m.id));
                s.fold_interrupted();
                s
            }
            Err(_) => {
                crate::backup::preserve_damaged_once(path, &bytes);
                ProfileStore { unreadable: true, ..Default::default() }
            }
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
            return Err("profiles.json couldn't be read, so it isn't saved over (a copy of it was kept).".into());
        }
        let mut out = self.clone();
        out.version = PROFILES_VERSION;
        let json = serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?;
        crate::safe_fs::replace_file(path, json.as_bytes()).map_err(|e| format!("Could not save profiles: {e}"))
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
            if sw.profile != "previous" {
                self.previous = Some(sw.before);
            }
            self.active = if complete { Some(sw.profile).filter(|p| p != "previous") } else { None };
        }
    }

    /// A switch that never recorded its end was interrupted (crash, forced
    /// close, power loss): some steps may be done. Keep what was applied
    /// before it as "Previous", so it can be switched back, and stop calling
    /// any profile active. Idempotent; the next save makes it permanent.
    fn fold_interrupted(&mut self) {
        if let Some(sw) = self.switching.take() {
            self.interrupted = Some(sw.profile.clone());
            if sw.profile != "previous" {
                self.previous = Some(sw.before);
            }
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
    /// profile's own value is not stored.
    pub fn set_override(&mut self, profile: &str, tweak: &str, want: Option<bool>) {
        let base = self.get(profile).and_then(|m| m.settings.get(tweak).copied());
        let o = self.overrides.entry(profile.to_string()).or_default();
        match want {
            Some(w) if Some(w) != base => {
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
        if name.is_empty() || name.len() > 40 {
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
    matches!(id, "competitive" | "balanced" | "stock" | "previous")
}

/// Snapshot of what Warden currently has applied, as a manifest.
pub fn snapshot(statuses: &HashMap<&'static str, Status>, owned: &HashSet<&'static str>) -> Manifest {
    Manifest {
        id: "previous".into(),
        name: "Previous configuration".into(),
        description: "What Warden had applied before the last profile switch.".into(),
        settings: tweaks::all()
            .iter()
            .map(|t| (t.id.to_string(), owned.contains(t.id) && statuses.get(t.id) == Some(&Status::Applied)))
            .collect(),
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

pub struct PlanInput<'a> {
    pub statuses: &'a HashMap<&'static str, Status>,
    pub owned: &'a HashSet<&'static str>,
    pub recs: &'a [Recommendation],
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
            let changed_outside = owned && current != Status::Applied;
            let opt_in = t.tier.needs_opt_in();
            let (action, reason, conflict) = decide(want, current, owned, changed_outside, rec, input, t.id, opt_in);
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
    changed_outside: bool,
    rec: Option<&Recommendation>,
    input: &PlanInput,
    id: &str,
    opt_in: bool,
) -> (StepAction, String, bool) {
    use StepAction::*;
    if input.blocked.contains(&id) {
        return (Skip, "Blocked by the safety check.".into(), false);
    }
    if current == Status::Unknown {
        return (Skip, "The current setting couldn't be read.".into(), false);
    }
    if current == Status::Unsupported {
        return (Skip, "Not supported by this PC's hardware.".into(), false);
    }
    if changed_outside && !input.include_changed {
        return (
            Skip,
            "Changed outside Warden since it was applied. Left as is unless you include changed settings.".into(),
            true,
        );
    }
    if want {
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
        if let Some(r) = rec.filter(|r| r.status == RecStatus::Unsupported) {
            return (Skip, r.reasons.first().cloned().unwrap_or_else(|| "Not suitable for this PC.".into()), false);
        }
        if current == Status::Partial && !owned && !input.include_changed {
            return (
                Skip,
                "Partly set by something else. Left as is unless you include changed settings.".into(),
                true,
            );
        }
        (Apply, "Will be applied.".into(), false)
    } else if owned {
        (Revert, "Goes back to your original value.".into(), false)
    } else {
        (Keep, "Not changed by Warden. Left as is.".into(), false)
    }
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
}

#[derive(Clone, Debug, PartialEq)]
pub struct ExecReport {
    pub results: Vec<StepResult>,
    /// Steps not attempted because an earlier one failed.
    pub not_attempted: Vec<&'static str>,
}

impl ExecReport {
    pub fn succeeded(&self) -> bool {
        self.not_attempted.is_empty() && self.results.iter().all(|r| r.result.is_ok())
    }
}

/// Run the Apply/Revert steps in order. Each is verified by reading the state
/// back; a failure or an unverified result stops the run, so a profile is
/// never reported as switched when it wasn't. Steps already done stay done
/// (each has its own backup and History entry and can be reverted).
pub fn execute(
    steps: &[Step],
    mut run: impl FnMut(&str, bool) -> Result<(), String>,
    mut status: impl FnMut(&str) -> Status,
) -> ExecReport {
    let mut results = Vec::new();
    let todo: Vec<&Step> =
        steps.iter().filter(|s| matches!(s.action, StepAction::Apply | StepAction::Revert)).collect();
    for (i, s) in todo.iter().enumerate() {
        let apply = s.action == StepAction::Apply;
        let r = run(s.id, apply).and_then(|()| {
            let now = status(s.id);
            // Game Mode: originals that mean On (nothing stored is Windows' default)
            // read as Applied after a successful revert, which is correct.
            let ok = if apply { now == Status::Applied } else { now != Status::Applied || s.id == "game_mode" };
            if ok {
                Ok(())
            } else {
                Err(format!("Windows doesn't report the expected state afterwards ({now:?})."))
            }
        });
        let failed = r.is_err();
        results.push(StepResult { id: s.id, name: s.name, action: s.action, result: r });
        if failed {
            return ExecReport { results, not_attempted: todo[i + 1..].iter().map(|s| s.id).collect() };
        }
    }
    ExecReport { results, not_attempted: Vec::new() }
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
        PlanInput { statuses: s, owned: o, recs, include_changed: include, blocked: &[], overridden: none }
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
            assert_eq!(m.settings.len(), ids.len(), "{} lists every tweak", m.id);
            assert_eq!(m.settings.get("nic_im_off"), Some(&false), "{}: no experimental tweaks", m.id);
            for t in tweaks::all().iter().filter(|t| t.tier.needs_opt_in()) {
                assert_eq!(m.settings.get(t.id), Some(&false), "{}: no Performance Experimental tweaks", m.id);
            }
        }
        let stock = builtins().into_iter().find(|m| m.id == "stock").unwrap();
        assert!(stock.settings.values().all(|v| !v));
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
        let s = st(&[("nic_eee_off", Status::Unsupported), ("hags", Status::Unknown)]);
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
        assert_eq!(step(&p, "nic_eee_off").action, StepAction::Skip);
        assert_eq!(step(&p, "hags").action, StepAction::Skip);
        assert_eq!(step(&p, "game_mode").action, StepAction::Apply);
    }

    #[test]
    fn overrides_are_kept_apart_and_dropped_when_equal() {
        let mut store = ProfileStore::default();
        store.set_override("balanced", "hags", Some(true));
        assert_eq!(store.effective("balanced").unwrap().get("hags"), Some(&true));
        assert_eq!(store.get("balanced").unwrap().settings.get("hags"), Some(&false), "profile itself unchanged");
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
        let mut n = 0;
        let r = execute(
            &p,
            |_, _| {
                n += 1;
                if n == 2 {
                    Err("write failed".into())
                } else {
                    Ok(())
                }
            },
            |_| Status::Applied,
        );
        assert!(!r.succeeded());
        assert_eq!(r.results.len(), 2);
        assert!(r.results[1].result.is_err());
        assert_eq!(r.not_attempted.len(), applies.len() - 2);
        // A write that "succeeds" but doesn't verify is a failure too.
        let r = execute(&p, |_, _| Ok(()), |_| Status::NotApplied);
        assert!(!r.succeeded());
        assert!(r.results[0].result.as_ref().unwrap_err().contains("expected state"));
        // Everything fine.
        assert!(execute(&p, |_, _| Ok(()), |_| Status::Applied).succeeded());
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
        assert!(bad.unreadable && bad.save_to(&path).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json", "damaged file never overwritten");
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
        let m = snapshot(&s, &owned);
        assert_eq!(m.settings.get("hags"), Some(&true));
        assert_eq!(m.settings.get("game_mode"), Some(&false));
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
        )
            .prop_map(|(custom, active, overrides, previous)| ProfileStore {
                version: PROFILES_VERSION,
                custom,
                active,
                overrides,
                previous,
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
        (a.version, &a.custom, &a.active, &a.overrides, &a.previous, &a.switching)
            == (b.version, &b.custom, &b.active, &b.overrides, &b.previous, &b.switching)
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(128))]

        /// Loading never changes the file; one that doesn't parse is copied
        /// and never saved over.
        #[test]
        fn a_damaged_profiles_file_is_never_saved_over(bytes in damaged_file()) {
            let dir = crate::util::proptest_dir("profiles");
            let p = dir.0.join("profiles.json");
            std::fs::write(&p, &bytes).unwrap();
            let s = ProfileStore::load_from(&p);
            prop_assert_eq!(std::fs::read(&p).unwrap(), bytes.clone(), "loading never changes the file");
            let parses = std::str::from_utf8(&bytes)
                .is_ok_and(|t| serde_json::from_str::<ProfileStore>(t.strip_prefix('\u{FEFF}').unwrap_or(t)).is_ok());
            if !parses {
                prop_assert!(s.unreadable);
                prop_assert!(s.save_to(&p).is_err());
                prop_assert_eq!(std::fs::read(&p).unwrap(), bytes);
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
