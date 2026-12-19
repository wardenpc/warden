//! Deterministic, local recommendation engine (v0.5).
//!
//! Pure: takes the hardware facts and the tweak states already read, returns
//! one recommendation per catalogue tweak with its reasons. It never applies
//! anything, never calls out to a network service and uses no AI model. The
//! same inputs always give the same output.

use std::collections::{HashMap, HashSet};

use crate::hw::{GpuVendor, HwFacts};
use crate::tweaks::{HagsCaps, Status, Tier, TweakClass, TweakInfo};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RecStatus {
    Recommended,
    Situational,
    Experimental,
    AlreadyConfigured,
    ConflictDetected,
    Unsupported,
    Unknown,
}

impl RecStatus {
    pub fn label(self) -> &'static str {
        match self {
            RecStatus::Recommended => "Recommended",
            RecStatus::Situational => "Situational",
            RecStatus::Experimental => "Experimental",
            RecStatus::AlreadyConfigured => "Already configured",
            RecStatus::ConflictDetected => "Conflict detected",
            RecStatus::Unsupported => "Unsupported",
            RecStatus::Unknown => "Unknown",
        }
    }

    /// One-line plain meaning, for hover help.
    pub fn meaning(self) -> &'static str {
        match self {
            RecStatus::Recommended => "Worth turning on for this PC.",
            RecStatus::Situational => "Can help, depending on your games and how you use this PC.",
            RecStatus::Experimental => "Limited evidence. Try it only if you can measure the result.",
            RecStatus::AlreadyConfigured => "Windows is already set the way this setting would set it.",
            RecStatus::ConflictDetected => {
                "Changed outside Warden since it was applied. Check it before changing it again."
            }
            RecStatus::Unsupported => "Doesn't suit this hardware, or this PC doesn't support it.",
            RecStatus::Unknown => "Warden couldn't read enough about this PC to judge.",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    pub id: &'static str,
    pub status: RecStatus,
    /// Why this status, most important first. Plain sentences.
    pub reasons: Vec<String>,
}

/// Everything the engine looks at.
pub struct RecInput<'a> {
    /// None while hardware hasn't been read yet (then hardware-dependent
    /// tweaks are Unknown, never guessed).
    pub facts: Option<&'a HwFacts>,
    pub statuses: &'a HashMap<&'static str, Status>,
    /// Tweaks with a Warden backup (i.e. Warden changed them).
    pub warden_owned: &'a HashSet<&'static str>,
}

pub fn recommend_all(catalogue: &[TweakInfo], input: &RecInput) -> Vec<Recommendation> {
    catalogue.iter().map(|t| recommend(t, input)).collect()
}

pub fn recommend(t: &TweakInfo, input: &RecInput) -> Recommendation {
    recommend_with(t, input, crate::tweaks::hags_caps_seen())
}

/// [`recommend`] with the HAGS state the graphics driver reported (None: not
/// read yet, or the driver didn't answer). Pure.
pub fn recommend_with(t: &TweakInfo, input: &RecInput, hags: Option<HagsCaps>) -> Recommendation {
    let status = input.statuses.get(t.id).copied().unwrap_or(Status::Unknown);
    let owned = input.warden_owned.contains(t.id);
    let rec = |status: RecStatus, reasons: Vec<String>| Recommendation { id: t.id, status, reasons };

    // 0. A high-performance plan that is already active on a dual-CCD X3D CPU
    // works against AMD's V-Cache scheduling, whoever set it. Say so instead of
    // "Already configured".
    if t.id == "power_plan" && status == Status::Applied {
        if let Some(cpu) = input.facts.and_then(|f| f.cpu.as_ref()).filter(|c| c.dual_ccd_x3d()) {
            let fix = if owned {
                "Revert restores the plan you had before Warden."
            } else {
                "Choose the Balanced plan in Control Panel > Power Options."
            };
            return rec(
                RecStatus::Unsupported,
                vec![format!(
                    "A high-performance plan is active on {}. AMD recommends Balanced for dual-CCD X3D processors: \
                     its core parking is how AMD's driver keeps games on the V-Cache cores. {fix}",
                    cpu.model
                )],
            );
        }
    }

    // 0b. Processor corrections on laptops: limits there can be deliberate
    // (heat, noise, battery), so Warden doesn't recommend undoing them.
    if crate::corrections::is_processor_value(t.id)
        && !owned
        && status == Status::NotApplied
        && input.facts.and_then(|f| f.is_laptop()) == Some(true)
    {
        return rec(
            RecStatus::Unsupported,
            vec!["On a laptop, a power plan limit can be deliberate (heat, noise, battery life). Change it in \
                      Power Options if you want full speed when plugged in."
                .into()],
        );
    }

    // 1. State first: what is true on this PC right now.
    match status {
        Status::Unsupported if t.id == "hags" => {
            return rec(RecStatus::Unsupported, vec!["This graphics card's driver doesn't support it.".into()]);
        }
        Status::Unsupported if t.id == crate::corrections::WIFI_POWER => {
            return rec(RecStatus::Unsupported, vec!["No Wi-Fi adapter with a network address was found.".into()]);
        }
        Status::Unsupported if t.id == "power_plan" => {
            return rec(
                RecStatus::Unsupported,
                vec!["This PC uses Modern Standby, where Windows only allows Balanced and power plans based on it, \
                      so a high-performance plan can't take effect."
                    .into()],
            );
        }
        Status::Unsupported if t.id == crate::corrections::TCP_DEFAULTS => {
            return rec(
                RecStatus::Unsupported,
                vec!["A TCP setting has a value Warden couldn't put back on Revert, so it isn't changed.".into()],
            );
        }
        Status::Unsupported if t.id == crate::corrections::OFFLOADS => {
            return rec(
                RecStatus::Unsupported,
                vec!["The internet connection doesn't run over a wired adapter Warden can read.".into()],
            );
        }
        Status::Unsupported => {
            return rec(RecStatus::Unsupported, vec!["No hardware in this PC offers this setting.".into()]);
        }
        Status::Applied if owned => {
            return rec(RecStatus::AlreadyConfigured, vec!["Applied by Warden and still in place.".into()]);
        }
        Status::Applied if t.id == "game_dvr_off" => {
            return rec(
                RecStatus::AlreadyConfigured,
                vec!["Nothing to gain: background recording is already off (the Windows default).".into()],
            );
        }
        // HAGS with no HwSchMode: the driver decides. When it reports the
        // feature on by default, there is nothing to change.
        Status::WindowsDefault
            if t.id == "hags" && !owned && hags.is_some_and(|c| c.supported && c.enabled_by_default && !c.mixed) =>
        {
            return rec(
                RecStatus::AlreadyConfigured,
                vec![format!(
                    "Not set by Warden. Your graphics driver turns it on by default{}.",
                    if hags.is_some_and(|c| !c.enabled) { " (off until the next restart)" } else { "" }
                )],
            );
        }
        Status::Applied => {
            return rec(
                RecStatus::AlreadyConfigured,
                vec!["Already set this way by Windows, a driver or another tool.".into()],
            );
        }
        Status::NotApplied | Status::Partial | Status::WindowsDefault if owned => {
            return rec(
                RecStatus::ConflictDetected,
                vec!["Changed outside Warden after Warden applied it. Warden won't overwrite that. Revert restores \
                      your original values."
                    .into()],
            );
        }
        Status::Partial => {
            return rec(
                RecStatus::ConflictDetected,
                vec!["Partly set by something other than Warden. Check whether another tool manages it before \
                      applying."
                    .into()],
            );
        }
        Status::Unknown => {
            return rec(RecStatus::Unknown, vec!["The current setting couldn't be read.".into()]);
        }
        _ => {}
    }

    // 2. Hardware and Windows applicability.
    let f = input.facts;
    let base = match (t.tier, t.class) {
        (_, TweakClass::Experimental) => RecStatus::Experimental,
        (Tier::Recommended, _) => RecStatus::Recommended,
        (Tier::Advanced, _) => RecStatus::Situational,
        (Tier::PerformanceExperimental, _) => RecStatus::Experimental,
    };
    let mut reasons: Vec<String> = Vec::new();
    let needs_facts = matches!(t.id, "power_plan" | "hags" | "windowed_opt" | "nic_eee_off" | "nic_im_off");
    let Some(f) = f else {
        return if needs_facts {
            rec(RecStatus::Unknown, vec!["Hardware details haven't been read yet.".into()])
        } else {
            rec(base, vec![t.applies_to.to_string()])
        };
    };
    let laptop = f.is_laptop() == Some(true);
    let status_out = match t.id {
        "power_plan" => {
            if let Some(cpu) = f.cpu.as_ref().filter(|c| c.dual_ccd_x3d()) {
                return rec(
                    RecStatus::Unsupported,
                    vec![format!(
                        "{} has 3D V-Cache on only one of its two CCDs. AMD's driver uses the Balanced plan's core \
                         parking to keep games on the V-Cache cores, and a high-performance plan can undo that and \
                         make games slower.",
                        cpu.model
                    )],
                );
            }
            if laptop {
                reasons
                    .push("This PC has a battery. A high-performance plan shortens battery life and adds heat.".into());
            } else {
                reasons.push(
                    "Desktop on AC power. Costs some idle power. Clocks respond faster, but no reliable test shows a \
                     gain in games."
                        .into(),
                );
            }
            base
        }
        "hags" => {
            if f.gpus.iter().any(|g| g.vendor == GpuVendor::MicrosoftBasic) && f.gpus.len() == 1 {
                return rec(
                    RecStatus::Unsupported,
                    vec!["No graphics driver is installed (Microsoft Basic Display Adapter).".into()],
                );
            }
            if f.windows_build.is_some_and(|b| b < 19041) {
                return rec(
                    RecStatus::Unsupported,
                    vec!["Needs Windows 10 version 2004 (build 19041) or later.".into()],
                );
            }
            match hags.filter(|c| c.supported && status == Status::WindowsDefault) {
                Some(c) if c.mixed => reasons.push(
                    "Your graphics adapters report different states for it, so Warden can't say whether it is on."
                        .into(),
                ),
                Some(c) => reasons.push(format!(
                    "Your graphics driver supports it and has it off by default{}.",
                    if c.enabled { " (on until the next restart)" } else { "" }
                )),
                None => {}
            }
            if f.gpus.iter().any(|g| g.vendor == GpuVendor::Nvidia) {
                reasons.push(
                    "NVIDIA GPU. Required for DLSS Frame Generation on RTX 40 series and newer. Otherwise most games \
                     show no difference."
                        .into(),
                );
            } else {
                reasons.push("Results vary by GPU, driver and game. Most games show no difference.".into());
            }
            base
        }
        "windowed_opt" => {
            if f.windows_build.is_some_and(|b| b < 22000) {
                return rec(RecStatus::Unsupported, vec!["This setting exists on Windows 11 only.".into()]);
            }
            if f.windows_build.is_none() {
                return rec(RecStatus::Unknown, vec!["The Windows version couldn't be read.".into()]);
            }
            if status == Status::WindowsDefault {
                reasons.push("Not set, so Windows decides. Applying makes it explicit.".into());
            }
            reasons.push("Only affects DirectX 10 and 11 games played windowed or borderless.".into());
            base
        }
        "nic_rss_on" => {
            reasons.push("RSS is off on at least one adapter. Windows has it on by default.".into());
            base
        }
        "nic_eee_off" => {
            if laptop {
                reasons.push("This PC has a battery. EEE saves power, so keep it unless the link drops.".into());
            } else {
                reasons.push("Wired adapter with EEE on. Mainly useful if the link drops or stalls.".into());
            }
            base
        }
        "nic_im_off" => {
            let cores = f.cpu.as_ref().and_then(|c| c.cores);
            if laptop || cores.is_some_and(|c| c <= 4) {
                reasons.push("Not advised here. The extra interrupt load costs battery life or CPU headroom.".into());
            }
            reasons
                .push("Trades CPU time for lower per-packet delay. No benefit for games has been established.".into());
            base
        }
        _ => {
            reasons.push(t.applies_to.to_string());
            base
        }
    };
    rec(status_out, reasons)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::{cpu_facts, GpuFacts, PowerFacts};
    use crate::tweaks;

    fn facts(cpu: &str, cores: u32, battery: bool, build: u32, gpu: GpuVendor) -> HwFacts {
        HwFacts {
            cpu: Some(cpu_facts(cpu, Some(cores), Some(cores * 2))),
            gpus: vec![GpuFacts {
                vendor: gpu,
                name: "x".into(),
                driver_raw: None,
                driver_vendor_version: None,
                driver_date: None,
            }],
            windows_build: Some(build),
            power: PowerFacts { battery_present: Some(battery), on_ac: Some(!battery), battery_saver: Some(false) },
            ..Default::default()
        }
    }

    fn run(id: &str, f: Option<&HwFacts>, st: Status, owned: bool) -> Recommendation {
        let t = tweaks::all().into_iter().find(|t| t.id == id).unwrap();
        let mut s = HashMap::new();
        let key: &'static str = t.id;
        s.insert(key, st);
        let mut o = HashSet::new();
        if owned {
            o.insert(key);
        }
        recommend_with(&t, &RecInput { facts: f, statuses: &s, warden_owned: &o }, None)
    }

    #[test]
    fn dual_ccd_x3d_never_gets_a_high_performance_plan() {
        let f = facts("AMD Ryzen 9 7950X3D 16-Core Processor", 16, false, 26100, GpuVendor::Nvidia);
        let r = run("power_plan", Some(&f), Status::NotApplied, false);
        assert_eq!(r.status, RecStatus::Unsupported);
        assert!(r.reasons[0].contains("V-Cache"));
        let single = facts("AMD Ryzen 7 9800X3D 8-Core Processor", 8, false, 26100, GpuVendor::Amd);
        assert_eq!(run("power_plan", Some(&single), Status::NotApplied, false).status, RecStatus::Experimental);
    }

    #[test]
    fn dual_ccd_x3d_with_a_high_performance_plan_is_flagged_not_already_configured() {
        let f = facts("AMD Ryzen 9 9950X3D 16-Core Processor", 16, false, 26100, GpuVendor::Nvidia);
        let theirs = run("power_plan", Some(&f), Status::Applied, false);
        assert_eq!(theirs.status, RecStatus::Unsupported);
        assert!(theirs.reasons[0].contains("Balanced") && theirs.reasons[0].contains("Power Options"));
        let ours = run("power_plan", Some(&f), Status::Applied, true);
        assert_eq!(ours.status, RecStatus::Unsupported);
        assert!(ours.reasons[0].contains("Revert"));
        // Single-CCD X3D and other CPUs are unaffected.
        let single = facts("AMD Ryzen 7 9800X3D 8-Core Processor", 8, false, 26100, GpuVendor::Amd);
        assert_eq!(run("power_plan", Some(&single), Status::Applied, false).status, RecStatus::AlreadyConfigured);
    }

    #[test]
    fn performance_experimental_is_experimental() {
        let f = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        let t = tweaks::all().into_iter().find(|t| t.id == "nic_im_off").unwrap();
        assert_eq!(t.tier, Tier::PerformanceExperimental);
        assert!(t.tier.needs_opt_in());
        assert_eq!(run("nic_im_off", Some(&f), Status::NotApplied, false).status, RecStatus::Experimental);
    }

    #[test]
    fn state_comes_before_hardware() {
        let f = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        assert_eq!(run("game_mode", Some(&f), Status::Applied, true).status, RecStatus::AlreadyConfigured);
        assert_eq!(run("game_mode", Some(&f), Status::Applied, false).status, RecStatus::AlreadyConfigured);
        assert_eq!(run("game_mode", Some(&f), Status::NotApplied, true).status, RecStatus::ConflictDetected);
        assert_eq!(run("game_mode", Some(&f), Status::Partial, false).status, RecStatus::ConflictDetected);
        assert_eq!(run("nic_eee_off", Some(&f), Status::Unsupported, false).status, RecStatus::Unsupported);
        assert_eq!(run("game_mode", Some(&f), Status::Unknown, false).status, RecStatus::Unknown);
    }

    #[test]
    fn tiers_and_classes_map_to_statuses() {
        let f = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        assert_eq!(run("game_mode", Some(&f), Status::NotApplied, false).status, RecStatus::Recommended);
        assert_eq!(run("network_throttling", Some(&f), Status::NotApplied, false).status, RecStatus::Experimental);
        assert_eq!(run("nic_im_off", Some(&f), Status::NotApplied, false).status, RecStatus::Experimental);
    }

    #[test]
    fn windows_version_and_gpu_gates() {
        let win10 = facts("Intel Core i7", 8, false, 19045, GpuVendor::Nvidia);
        assert_eq!(run("windowed_opt", Some(&win10), Status::NotApplied, false).status, RecStatus::Unsupported);
        let old = facts("Intel Core i7", 8, false, 18363, GpuVendor::Nvidia);
        assert_eq!(run("hags", Some(&old), Status::NotApplied, false).status, RecStatus::Unsupported);
        let basic = facts("Intel Core i7", 8, false, 26100, GpuVendor::MicrosoftBasic);
        assert_eq!(run("hags", Some(&basic), Status::WindowsDefault, false).status, RecStatus::Unsupported);
        let nv = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        let r = run("hags", Some(&nv), Status::WindowsDefault, false);
        assert_eq!(r.status, RecStatus::Situational);
        assert!(r.reasons[0].contains("Frame Generation"));
    }

    #[test]
    fn missing_hardware_is_unknown_not_guessed() {
        assert_eq!(run("power_plan", None, Status::NotApplied, false).status, RecStatus::Unknown);
        assert_eq!(run("game_mode", None, Status::NotApplied, false).status, RecStatus::Recommended);
    }

    #[test]
    fn laptops_get_warnings() {
        let lap = facts("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", 8, true, 26100, GpuVendor::Amd);
        assert!(run("power_plan", Some(&lap), Status::NotApplied, false).reasons[0].contains("battery"));
        assert!(run("nic_im_off", Some(&lap), Status::NotApplied, false).reasons[0].contains("Not advised"));
    }

    #[test]
    fn corrections_follow_the_problem_and_skip_laptops() {
        use crate::corrections::{BOOST, TRIM};
        let desk = facts("AMD Ryzen 7 9800X3D 8-Core Processor", 8, false, 26100, GpuVendor::Amd);
        let lap = facts("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", 8, true, 26100, GpuVendor::Amd);
        assert_eq!(run(BOOST, Some(&desk), Status::NotApplied, false).status, RecStatus::Recommended);
        assert_eq!(run(BOOST, Some(&desk), Status::Applied, false).status, RecStatus::AlreadyConfigured);
        let l = run(BOOST, Some(&lap), Status::NotApplied, false);
        assert_eq!(l.status, RecStatus::Unsupported);
        assert!(l.reasons[0].contains("laptop"));
        // Undoing Warden's own correction stays possible on a laptop.
        assert_ne!(run(BOOST, Some(&lap), Status::Applied, true).status, RecStatus::Unsupported);
        // TRIM isn't a power plan limit: laptops get it too.
        assert_eq!(run(TRIM, Some(&lap), Status::NotApplied, false).status, RecStatus::Recommended);
    }

    #[test]
    fn deterministic() {
        let f = facts("AMD Ryzen 9 7950X3D", 16, false, 26100, GpuVendor::Nvidia);
        let a = run("power_plan", Some(&f), Status::NotApplied, false);
        let b = run("power_plan", Some(&f), Status::NotApplied, false);
        assert_eq!(a, b);
    }

    fn run_hags(f: &HwFacts, st: Status, owned: bool, caps: Option<HagsCaps>) -> Recommendation {
        let t = tweaks::all().into_iter().find(|t| t.id == "hags").unwrap();
        let mut s = HashMap::new();
        s.insert("hags", st);
        let mut o = HashSet::new();
        if owned {
            o.insert("hags");
        }
        recommend_with(&t, &RecInput { facts: Some(f), statuses: &s, warden_owned: &o }, caps)
    }

    /// 0.8 (research C2): the driver-reported HAGS state decides, not a guess.
    #[test]
    fn hags_follows_what_the_driver_reports() {
        let amd = facts("AMD Ryzen 7 9800X3D 8-Core Processor", 8, false, 26100, GpuVendor::Amd);
        let caps = |s, e, d| Some(HagsCaps { supported: s, enabled: e, enabled_by_default: d, mixed: false });
        // An RX 6000 driver reports no support: tweaks::status says Unsupported.
        let r = run_hags(&amd, Status::Unsupported, false, caps(false, false, false));
        assert_eq!(r.status, RecStatus::Unsupported);
        assert!(r.reasons[0].contains("driver doesn't support"), "{:?}", r.reasons);
        // On by the driver's default: nothing to change.
        let r = run_hags(&amd, Status::WindowsDefault, false, caps(true, true, true));
        assert_eq!(r.status, RecStatus::AlreadyConfigured);
        assert!(r.reasons[0].contains("on by default") && !r.reasons[0].contains("restart"));
        let r = run_hags(&amd, Status::WindowsDefault, false, caps(true, false, true));
        assert!(r.reasons[0].contains("off until the next restart"), "{:?}", r.reasons);
        // Off by default: offered, saying so.
        let r = run_hags(&amd, Status::WindowsDefault, false, caps(true, false, false));
        assert_eq!(r.status, RecStatus::Situational);
        assert!(r.reasons[0].contains("off by default"), "{:?}", r.reasons);
        // Warden's own value removed outside Warden is still a conflict.
        let r = run_hags(&amd, Status::WindowsDefault, true, caps(true, true, true));
        assert_eq!(r.status, RecStatus::ConflictDetected);
        // Adapters that disagree: offered, saying so, never "already configured".
        let mixed = Some(HagsCaps { supported: true, enabled: false, enabled_by_default: false, mixed: true });
        let r = run_hags(&amd, Status::WindowsDefault, false, mixed);
        assert_eq!(r.status, RecStatus::Situational);
        assert!(r.reasons[0].contains("different states"), "{:?}", r.reasons);
        // No answer from the driver: as before.
        assert_eq!(run_hags(&amd, Status::WindowsDefault, false, None).status, RecStatus::Situational);
        // NVIDIA: Frame Generation needs RTX 40 or newer.
        let nv = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        assert!(run_hags(&nv, Status::WindowsDefault, false, None).reasons[0].contains("RTX 40"));
    }

    /// 0.8: offered only when background recording is on.
    #[test]
    fn game_dvr_is_offered_only_while_background_recording_is_on() {
        let f = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        let off = run("game_dvr_off", Some(&f), Status::Applied, false);
        assert_eq!(off.status, RecStatus::AlreadyConfigured);
        assert!(off.reasons[0].contains("Nothing to gain"));
        assert_eq!(run("game_dvr_off", Some(&f), Status::NotApplied, false).status, RecStatus::Recommended);
        assert!(run("game_dvr_off", Some(&f), Status::Applied, true).reasons[0].contains("Applied by Warden"));
    }

    /// 0.8: demoted tweaks, and the network corrections.
    #[test]
    fn network_and_power_plan_classes() {
        use crate::corrections::{TCP_DEFAULTS, WIFI_POWER};
        let desk = facts("Intel Core i7", 8, false, 26100, GpuVendor::Nvidia);
        let lap = facts("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", 8, true, 26100, GpuVendor::Amd);
        for id in ["power_plan", "network_throttling", "nagle_off"] {
            assert_eq!(run(id, Some(&desk), Status::NotApplied, false).status, RecStatus::Experimental, "{id}");
        }
        assert!(run("power_plan", Some(&desk), Status::NotApplied, false).reasons[0].contains("no reliable test"));
        assert_eq!(run(TCP_DEFAULTS, Some(&desk), Status::NotApplied, false).status, RecStatus::Recommended);
        assert_eq!(run(TCP_DEFAULTS, Some(&desk), Status::Applied, false).status, RecStatus::AlreadyConfigured);
        // Wi-Fi power saving: laptops are its main case, never "deliberate limit".
        assert_eq!(run(WIFI_POWER, Some(&lap), Status::NotApplied, false).status, RecStatus::Situational);
        let none = run(WIFI_POWER, Some(&desk), Status::Unsupported, false);
        assert_eq!(none.status, RecStatus::Unsupported);
        assert!(none.reasons[0].contains("Wi-Fi"));
    }
}
