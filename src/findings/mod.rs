//! Findings (v0.6): one model for everything Warden checks, whichever part
//! of Warden read it. Pure: built from readings the app already holds, so
//! every rule is tested with fixtures.
//!
//! Rules:
//! - No finding without evidence. Something that could not be read is
//!   "Unable to verify", never a problem and never healthy.
//! - Confidence says how the conclusion was reached (a direct reading, a
//!   measurement over a short period, or an inference).
//! - Healthy results are kept, so it's visible what was checked.

use crate::drivers::{DriverReport, DriverStatus};
use crate::hw::HwFacts;
use crate::platform::Platform;
use crate::probe::Reading;
use crate::readiness::{Action, Check, Report, Verdict};
use crate::sysinfo::SystemInfo;
use crate::tweaks::TweakInfo;

/// Severity classes, most urgent first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Critical,
    NeedsAttention,
    PotentialImprovement,
    UnableToVerify,
    Informational,
    Healthy,
}

impl Severity {
    pub const ALL: [Severity; 6] = [
        Severity::Critical,
        Severity::NeedsAttention,
        Severity::PotentialImprovement,
        Severity::UnableToVerify,
        Severity::Informational,
        Severity::Healthy,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Severity::Critical => "Critical issue",
            Severity::NeedsAttention => "Needs attention",
            Severity::PotentialImprovement => "Potential improvement",
            Severity::UnableToVerify => "Unable to verify",
            Severity::Informational => "Informational",
            Severity::Healthy => "Healthy",
        }
    }

    pub fn meaning(self) -> &'static str {
        match self {
            Severity::Critical => "A confirmed problem that is likely to hurt performance or stability. Fix it first.",
            Severity::NeedsAttention => {
                "Something is set up in a way that doesn't suit gaming, or a device reports a problem."
            }
            Severity::PotentialImprovement => {
                "A setting that can help on this PC. Optional: check the trade-offs first."
            }
            Severity::UnableToVerify => "Warden couldn't read this, so it can't say whether it's fine.",
            Severity::Informational => "Worth knowing. No action needed.",
            Severity::Healthy => "Checked and fine.",
        }
    }

    /// Needs action (Critical issue or Needs attention).
    pub fn needs_action(self) -> bool {
        matches!(self, Severity::Critical | Severity::NeedsAttention)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Confidence {
    /// A direct reading shows it.
    Confirmed,
    /// A measurement or strong inference supports it, but conditions can change.
    Likely,
    /// A heuristic points at it. Never more than a Potential improvement
    /// (see `cap_severity`).
    #[allow(dead_code)] // for heuristic rules; its limits are tested
    Suspected,
}

impl Confidence {
    pub fn label(self) -> &'static str {
        match self {
            Confidence::Confirmed => "Confirmed",
            Confidence::Likely => "Likely",
            Confidence::Suspected => "Suspected",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Area {
    Processor,
    Memory,
    Display,
    Storage,
    Gaming,
    Network,
    Drivers,
    Windows,
    Stability,
}

impl Area {
    pub fn label(self) -> &'static str {
        match self {
            Area::Processor => "Processor",
            Area::Memory => "Memory",
            Area::Display => "Display",
            Area::Storage => "Storage",
            Area::Gaming => "Gaming",
            Area::Network => "Network",
            Area::Drivers => "Drivers",
            Area::Windows => "Windows",
            Area::Stability => "Stability",
        }
    }
}

/// Which part of Warden produced the finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Readiness,
    DriverHealth,
    Hardware,
    Investigation,
    WindowsHealth,
    GamingSetup,
    AppliedChanges,
}

impl Origin {
    pub fn label(self) -> &'static str {
        match self {
            Origin::Readiness => "Competitive readiness",
            Origin::DriverHealth => "Driver health",
            Origin::Hardware => "Hardware checks",
            Origin::Investigation => "Investigation",
            Origin::WindowsHealth => "Windows health checks",
            Origin::GamingSetup => "Gaming setup checks",
            Origin::AppliedChanges => "Applied-changes check",
        }
    }
}

/// What Warden itself can do about a finding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fix {
    /// A catalogue setting Warden can change (the UI confirms first).
    Tweak(&'static str),
    /// A Warden page where it's handled. Ids as `readiness::Action::OpenPage`,
    /// plus "drivers".
    Open(&'static str),
    /// A Windows Settings page ("ms-settings:..."), opened only when the user
    /// clicks. Warden changes nothing there.
    Settings(&'static str),
    /// Re-apply the changes Warden applied that no longer hold (`crate::drift`);
    /// the UI previews exactly what would change first.
    Reapply,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// Stable identity ("readiness:game_mode", "driver:<key>").
    pub key: String,
    pub origin: Origin,
    pub area: Area,
    pub title: String,
    pub severity: Severity,
    /// None when there is nothing to be confident about (Unable to verify).
    pub confidence: Option<(Confidence, &'static str)>,
    /// What was found, in one or two sentences.
    pub found: String,
    /// Further readings behind it.
    pub evidence: Vec<String>,
    /// Why it matters, and its limits.
    pub why: String,
    /// What the user can do.
    pub todo: Option<String>,
    pub fix: Option<Fix>,
    /// Official page with more information or downloads.
    pub link: Option<&'static str>,
    pub tradeoffs: Option<String>,
    pub reversibility: Option<String>,
    /// How to check that a fix worked.
    pub validation: Option<String>,
}

impl Finding {
    /// With nothing said yet: the caller fills in the rest.
    pub fn new(key: String, origin: Origin, area: Area, title: String, severity: Severity) -> Finding {
        Finding {
            key,
            origin,
            area,
            title,
            severity,
            confidence: None,
            found: String::new(),
            evidence: Vec::new(),
            why: String::new(),
            todo: None,
            fix: None,
            link: None,
            tradeoffs: None,
            reversibility: None,
            validation: None,
        }
    }
}

pub struct Input<'a> {
    pub readiness: Option<&'a Report>,
    pub drivers: Reading<&'a DriverReport>,
    pub tweaks: &'a [TweakInfo],
    /// The hardware read (phase 2 checks).
    pub hardware: Reading<Hardware<'a>>,
    /// The latest investigation, when it's recent enough to describe the PC now.
    pub investigation: Option<&'a crate::investigate::Report>,
    /// The mouse polling-rate measurement, when the user ran one this session.
    pub mouse: Option<&'a crate::mouse_rate::Measurement>,
    /// The start-up check of changes Warden applied (None until it finishes).
    pub drift: Option<&'a crate::drift::Report>,
}

/// What the hardware checks read: the snapshot, the inventory and the facts
/// derived from it.
#[derive(Clone, Copy)]
pub struct Hardware<'a> {
    pub platform: &'a Platform,
    pub inventory: &'a SystemInfo,
    pub facts: &'a HwFacts,
}

#[derive(Clone, Debug, Default)]
pub struct Findings {
    /// Most severe first.
    pub items: Vec<Finding>,
    /// Checks that haven't finished yet (names).
    pub pending: Vec<String>,
}

impl Findings {
    pub fn count(&self, s: Severity) -> usize {
        self.items.iter().filter(|f| f.severity == s).count()
    }

    /// Alerts for Overview: critical issues only, so Overview never fills up
    /// with minor items. Everything else is on Diagnostics.
    pub fn alerts(&self) -> impl Iterator<Item = &Finding> {
        self.items.iter().filter(|f| f.severity == Severity::Critical)
    }

    /// Memory that runs slower than it could (Overview shows it in one line).
    pub fn slow_memory(&self) -> impl Iterator<Item = &Finding> {
        self.items.iter().filter(|f| f.severity == Severity::NeedsAttention && SLOW_MEMORY.contains(&f.key.as_str()))
    }

    /// Windows settings found away from Windows' defaults, the kind other
    /// optimizer and debloat tools leave behind (Overview sums them up in one
    /// line). Warden's own changes aren't among them: those are the drift
    /// finding. Unreadable checks don't count.
    pub fn changed_from_defaults(&self) -> impl Iterator<Item = &Finding> {
        self.items.iter().filter(|f| {
            !matches!(f.severity, Severity::Healthy | Severity::UnableToVerify)
                && CHANGED_FROM_DEFAULT.contains(&f.key.as_str())
        })
    }
}

/// The memory findings Overview sums up in one line: EXPO or XMP off, or one
/// memory channel. Both cost frame rate in CPU-heavy games and only the user
/// can fix them.
const SLOW_MEMORY: [&str; 2] = ["hw:mem_speed", "hw:mem_channels"];

/// Keys of the findings `Findings::changed_from_defaults` sums up: each one
/// reports a Windows setting or component moved away from Windows' default.
const CHANGED_FROM_DEFAULT: [&str; 18] = [
    "win:priority_separation",
    "win:network_throttling",
    "win:ipv6_disabled",
    "win:fast_send_datagram",
    "win:system_responsiveness",
    "win:timer_resolution",
    "win:platform_clock",
    "win:updates_paused",
    "win:auto_update_off",
    "win:uac_off",
    "win:uac_never_asks",
    "win:uac_secure_desktop_off",
    "win:services_disabled",
    "win:system_path",
    "win:hosts_microsoft",
    "game:store_missing",
    "game:gaming_services_broken",
    "game:gaming_services_leftover",
];

mod drift;
/// Key of the "changes Warden applied" finding (Overview links to it).
pub(crate) use drift::KEY as DRIFT_KEY;
mod events;
mod gaming;
pub(crate) mod hardware;
mod mouse;
mod stability;
pub(crate) mod windows;
pub(crate) use hardware::{channels_of, gpu_kind, GpuKind};
pub(crate) use mouse::polling_rate as mouse_finding;

const READ_DIRECTLY: &str = "Read directly from Windows.";
const MEASURED: &str = "Measured on this PC over a short period. Network conditions change over time.";
const REPORTED_BY_WINDOWS: &str = "Reported by Windows for this device.";
const REVERSIBLE: &str = "Warden saves the current value first. Revert, or Restore in History, puts it back.";
const RECHECK: &str = "After the change, press Refresh. The finding should move to Healthy.";
const RECHECK_NETWORK: &str =
    "After the change, start the latency monitor (DNS and latency) and let it run for a few minutes, then press Refresh and compare.";

pub fn evaluate(input: &Input<'_>) -> Findings {
    let mut out = Findings::default();
    match input.readiness {
        Some(report) => {
            for c in &report.checks {
                match c.verdict {
                    Verdict::Running | Verdict::NotChecked => out.pending.push(c.name.to_string()),
                    _ => out.items.extend(from_check(c, input.tweaks)),
                }
            }
        }
        None => out.pending.push(Origin::Readiness.label().to_string()),
    }
    match &input.drivers {
        Reading::Pending => out.pending.push(Origin::DriverHealth.label().to_string()),
        Reading::Unavailable(why) => out.items.push(drivers_unreadable(vec![why.clone()])),
        Reading::Ok(report) => out.items.extend(from_drivers(report)),
    }
    match &input.hardware {
        Reading::Pending => out.pending.push(Origin::Hardware.label().to_string()),
        Reading::Unavailable(why) => out.items.push(hardware::unreadable(why)),
        Reading::Ok(h) => out.items.extend(hardware::evaluate(h)),
    }
    if let Some(r) = input.investigation {
        let when = format!("From the investigation on {}.", crate::civil::local_stamp(r.started));
        out.items.extend(crate::investigate::analyse(r).into_iter().map(|mut f| {
            f.evidence.insert(0, when.clone());
            f.fix = Some(Fix::Open("investigate"));
            f
        }));
    }
    if let Some(m) = input.mouse {
        out.items.push(mouse::polling_rate(m));
    }
    if let Some(r) = input.drift {
        out.items.extend(drift::evaluate(r, input.tweaks));
    }
    // The checklist's row judges the same setting, and follows what the user
    // expects or marked as intended: one row, not two that can disagree.
    let judged = |f: &Finding| f.key == "readiness:game_dvr" && f.severity != Severity::UnableToVerify;
    if out.items.iter().any(judged) {
        out.items.retain(|f| f.key != "game:background_recording");
    }
    out.items.iter_mut().for_each(cap_severity);
    out.items.sort_by(|a, b| (a.severity, a.area, &a.title).cmp(&(b.severity, b.area, &b.title)));
    out
}

fn check_area(id: &str) -> Area {
    match id {
        "power_plan" | "x3d_driver" => Area::Processor,
        "memory" => Area::Memory,
        "display_refresh" | "display_hdr_vrr" => Area::Display,
        "game_mode" | "game_dvr" | "game_dvr_off" | "notifications" | "hags" | "windowed_opt" => Area::Gaming,
        "dns" | "network_stability" => Area::Network,
        _ => Area::Windows,
    }
}

fn is_measured(id: &str) -> bool {
    matches!(id, "dns" | "network_stability")
}

/// One readiness check as a finding. None for checks that don't apply here.
fn from_check(c: &Check, tweaks: &[TweakInfo]) -> Option<Finding> {
    let tweak = match &c.action {
        Some(Action::ApplyTweak(id)) => tweaks.iter().find(|t| t.id == *id),
        _ => None,
    };
    let severity = match c.verdict {
        Verdict::NotApplicable | Verdict::Running | Verdict::NotChecked => return None,
        Verdict::Optimized => Severity::Healthy,
        Verdict::Informational => Severity::Informational,
        Verdict::Unavailable => Severity::UnableToVerify,
        // A setting Warden can switch is an opportunity; anything else is a
        // configuration that doesn't suit gaming.
        Verdict::NeedsAttention if tweak.is_some() => Severity::PotentialImprovement,
        Verdict::NeedsAttention => Severity::NeedsAttention,
    };
    let measured = is_measured(c.id);
    let confidence = (severity != Severity::UnableToVerify).then_some(if measured {
        (Confidence::Likely, MEASURED)
    } else {
        (Confidence::Confirmed, READ_DIRECTLY)
    });
    let acting = matches!(severity, Severity::NeedsAttention | Severity::PotentialImprovement);
    let fix = match &c.action {
        Some(Action::ApplyTweak(id)) if acting => Some(Fix::Tweak(id)),
        Some(Action::OpenPage(p)) if acting => Some(Fix::Open(p)),
        _ => None,
    };
    Some(Finding {
        key: format!("readiness:{}", c.id),
        origin: Origin::Readiness,
        area: check_area(c.id),
        title: c.name.to_string(),
        severity,
        confidence,
        found: c.detail.clone(),
        evidence: Vec::new(),
        why: c.explanation.to_string(),
        todo: if acting { c.recommendation.clone() } else { None },
        fix,
        link: None,
        tradeoffs: tweak.filter(|_| acting).map(|t| t.downsides.to_string()).filter(|s| !s.is_empty()),
        reversibility: tweak.filter(|_| acting).map(|_| REVERSIBLE.to_string()),
        validation: acting.then(|| if measured { RECHECK_NETWORK } else { RECHECK }.to_string()),
    })
}

fn drivers_unreadable(evidence: Vec<String>) -> Finding {
    let (origin, area) = (Origin::DriverHealth, Area::Drivers);
    Finding {
        found: "Warden couldn't read which devices Windows reports problems for.".into(),
        evidence,
        why: "Device errors and missing drivers are found from this list. Without it, driver health can't be checked."
            .into(),
        todo: Some("Press Refresh to try again.".into()),
        ..Finding::new("driver:read".into(), origin, area, "Device problems".into(), Severity::UnableToVerify)
    }
}

fn from_drivers(report: &DriverReport) -> Vec<Finding> {
    let mut out = Vec::new();
    if !report.problems_read {
        out.push(drivers_unreadable(report.errors.clone()));
    }
    for a in &report.items {
        let severity = match a.status {
            // Disabled on purpose is a choice, not a problem.
            _ if a.disabled => Severity::Informational,
            DriverStatus::CriticalAttention => Severity::Critical,
            DriverStatus::WorthReviewing => Severity::NeedsAttention,
            DriverStatus::Unknown => Severity::UnableToVerify,
            DriverStatus::NoActionNeeded => Severity::Healthy,
        };
        let acting = severity.needs_action();
        let mut evidence = Vec::new();
        if let Some(v) = &a.installed_version {
            evidence.push(format!("Installed driver: {v}"));
        }
        if let Some(p) = &a.provider {
            evidence.push(format!("Provider: {p}"));
        }
        // The advice is the "what to do" line.
        evidence.extend(a.reasoning.iter().skip(1).filter(|r| !acting || a.advice != Some(r.as_str())).cloned());
        let driver_fix = a.advice.is_none_or(|x| x.contains("driver"));
        out.push(Finding {
            key: format!("driver:{}", a.key),
            origin: Origin::DriverHealth,
            area: Area::Drivers,
            title: format!("{}: {}", a.component.label(), a.device),
            severity,
            confidence: (severity != Severity::UnableToVerify).then_some((Confidence::Confirmed, REPORTED_BY_WINDOWS)),
            found: a.reasoning.first().cloned().unwrap_or_else(|| a.status.meaning().to_string()),
            evidence,
            why: if a.disabled {
                "A disabled device doesn't run, so it doesn't affect performance. If you didn't turn it off, \
                 enable it again in Device Manager."
                    .to_string()
            } else {
                a.status.meaning().to_string()
            },
            todo: acting.then(|| match a.advice {
                Some(x) if driver_fix => format!("{x} Warden never installs drivers itself."),
                Some(x) => x.to_string(),
                None => "Install the driver from the manufacturer's page, or open the device in Device Manager to see \
                         the error. Warden never installs drivers itself."
                    .to_string(),
            }),
            fix: acting.then_some(Fix::Open("drivers")),
            link: a.source,
            tradeoffs: None,
            reversibility: (acting && driver_fix).then(|| {
                "Device Manager can roll a driver back to the previous version if the new one causes problems."
                    .to_string()
            }),
            validation: acting.then(|| {
                "Afterwards, press Refresh. Windows should no longer report a problem for this device.".to_string()
            }),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivers::{Assessment, Component};

    fn check(id: &'static str, verdict: Verdict, action: Option<Action>) -> Check {
        Check {
            id,
            name: "A check",
            verdict,
            detail: "What was read".into(),
            recommendation: Some("Do this".into()),
            explanation: "Why it matters",
            action,
            acknowledgeable: false,
            progress: None,
        }
    }

    fn report(checks: Vec<Check>) -> Report {
        Report { checks, ..Default::default() }
    }

    fn driver(status: DriverStatus) -> Assessment {
        Assessment {
            key: "gpu".into(),
            component: Component::Gpu,
            device: "Graphics card".into(),
            status,
            installed_version: Some("1.2.3".into()),
            provider: Some("Vendor".into()),
            reasoning: vec!["Windows reports error 43.".into(), "Second line".into()],
            source: Some("https://example.invalid/drivers"),
            advice: None,
            disabled: false,
        }
    }

    fn eval(r: Option<&Report>, d: Reading<&DriverReport>) -> Findings {
        evaluate(&Input {
            readiness: r,
            drivers: d,
            tweaks: &crate::tweaks::all(),
            hardware: Reading::Pending,
            investigation: None,
            mouse: None,
            drift: None,
        })
    }

    #[test]
    fn readiness_verdicts_map_to_severities() {
        let r = report(vec![
            check("game_mode", Verdict::NeedsAttention, Some(Action::ApplyTweak("game_mode"))),
            check("display_refresh", Verdict::NeedsAttention, Some(Action::OpenPage("display"))),
            check("memory", Verdict::Optimized, None),
            check("notifications", Verdict::Informational, None),
            check("startup", Verdict::Unavailable, None),
            check("hags", Verdict::NotApplicable, None),
        ]);
        let f = eval(Some(&r), Reading::Pending);
        let sev = |k: &str| f.items.iter().find(|x| x.key == format!("readiness:{k}")).map(|x| x.severity);
        assert_eq!(sev("game_mode"), Some(Severity::PotentialImprovement));
        assert_eq!(sev("display_refresh"), Some(Severity::NeedsAttention));
        assert_eq!(sev("memory"), Some(Severity::Healthy));
        assert_eq!(sev("notifications"), Some(Severity::Informational));
        assert_eq!(sev("startup"), Some(Severity::UnableToVerify));
        assert_eq!(sev("hags"), None, "not applicable checks are left out");
        // Most severe first.
        assert!(f.items.windows(2).all(|w| w[0].severity <= w[1].severity));
    }

    #[test]
    fn a_fixable_check_carries_the_fix_tradeoffs_and_validation() {
        let r = report(vec![check("game_mode", Verdict::NeedsAttention, Some(Action::ApplyTweak("game_mode")))]);
        let f = eval(Some(&r), Reading::Pending);
        let g = &f.items[0];
        assert_eq!(g.fix, Some(Fix::Tweak("game_mode")));
        assert_eq!(g.confidence.map(|c| c.0), Some(Confidence::Confirmed));
        assert!(g.reversibility.is_some());
        assert!(g.validation.is_some());
        assert_eq!(g.todo.as_deref(), Some("Do this"));
    }

    #[test]
    fn healthy_and_unverifiable_checks_offer_no_action() {
        let r = report(vec![
            check("game_mode", Verdict::Optimized, Some(Action::ApplyTweak("game_mode"))),
            check("startup", Verdict::Unavailable, Some(Action::OpenPage("system"))),
        ]);
        for f in eval(Some(&r), Reading::Pending).items {
            assert_eq!(f.fix, None, "{}", f.key);
            assert_eq!(f.todo, None, "{}", f.key);
            assert_eq!(f.validation, None, "{}", f.key);
        }
        let startup = eval(Some(&r), Reading::Pending).items.into_iter().find(|f| f.key == "readiness:startup");
        assert_eq!(startup.and_then(|f| f.confidence), None);
    }

    #[test]
    fn network_measurements_are_likely_not_confirmed() {
        let r = report(vec![check("network_stability", Verdict::NeedsAttention, Some(Action::OpenPage("network")))]);
        let f = eval(Some(&r), Reading::Pending);
        assert_eq!(f.items[0].confidence.map(|c| c.0), Some(Confidence::Likely));
        assert_eq!(f.items[0].area, Area::Network);
    }

    #[test]
    fn unfinished_checks_are_pending_not_findings() {
        let r = report(vec![check("dns", Verdict::Running, None), check("memory", Verdict::NotChecked, None)]);
        let f = eval(Some(&r), Reading::Pending);
        assert!(f.items.is_empty());
        assert_eq!(f.pending.len(), 4, "two checks, driver health and hardware checks");
        let none = eval(None, Reading::Pending);
        assert_eq!(
            none.pending,
            vec!["Competitive readiness".to_string(), "Driver health".to_string(), "Hardware checks".to_string()]
        );
    }

    #[test]
    fn driver_statuses_map_and_only_critical_issues_are_alerts() {
        let rep = DriverReport {
            items: vec![
                driver(DriverStatus::CriticalAttention),
                driver(DriverStatus::WorthReviewing),
                driver(DriverStatus::Unknown),
                driver(DriverStatus::NoActionNeeded),
            ],
            problems_read: true,
            errors: vec![],
        };
        let f = eval(None, Reading::Ok(&rep));
        let sevs: Vec<Severity> = f.items.iter().map(|x| x.severity).collect();
        assert_eq!(
            sevs,
            vec![Severity::Critical, Severity::NeedsAttention, Severity::UnableToVerify, Severity::Healthy]
        );
        assert_eq!(f.alerts().count(), 1);
        let c = &f.items[0];
        assert_eq!(c.found, "Windows reports error 43.");
        assert_eq!(c.evidence, vec!["Installed driver: 1.2.3", "Provider: Vendor", "Second line"]);
        assert_eq!(c.fix, Some(Fix::Open("drivers")));
        assert_eq!(c.link, Some("https://example.invalid/drivers"));
        // Healthy drivers offer nothing to do.
        assert_eq!(f.items[3].todo, None);
    }

    #[test]
    fn a_device_that_needs_a_restart_isnt_told_to_install_a_driver() {
        let mut d = driver(DriverStatus::WorthReviewing);
        d.advice = Some("Restart the PC.");
        d.reasoning = vec!["Needs a restart.".into(), "Restart the PC.".into()];
        let rep = DriverReport { items: vec![d], problems_read: true, errors: vec![] };
        let f = eval(None, Reading::Ok(&rep));
        let f = &f.items[0];
        assert_eq!(f.todo.as_deref(), Some("Restart the PC."));
        assert_eq!(f.reversibility, None, "no driver to roll back");
        assert!(!f.evidence.iter().any(|e| e == "Restart the PC."), "said once");
    }

    #[test]
    fn a_disabled_device_is_informational_not_a_problem() {
        let mut d = driver(DriverStatus::WorthReviewing);
        d.disabled = true;
        let rep = DriverReport { items: vec![d], problems_read: true, errors: vec![] };
        let f = eval(None, Reading::Ok(&rep));
        assert_eq!(f.items[0].severity, Severity::Informational);
        assert_eq!(f.items[0].fix, None);
        assert_eq!(f.items[0].todo, None);
    }

    #[test]
    fn unreadable_driver_data_is_unable_to_verify_never_healthy() {
        let rep = DriverReport { items: vec![], problems_read: false, errors: vec!["CIM timed out".into()] };
        let f = eval(None, Reading::Ok(&rep));
        assert_eq!(f.items.len(), 1);
        assert_eq!(f.items[0].severity, Severity::UnableToVerify);
        assert_eq!(f.items[0].evidence, vec!["CIM timed out"]);
        let failed = eval(None, Reading::Unavailable("thread failed".into()));
        assert_eq!(failed.items[0].severity, Severity::UnableToVerify);
        assert_eq!(failed.alerts().count(), 0);
    }

    #[test]
    fn readiness_problems_are_not_repeated_as_overview_alerts() {
        let r = report(vec![check("display_refresh", Verdict::NeedsAttention, Some(Action::OpenPage("display")))]);
        let f = eval(Some(&r), Reading::Pending);
        assert_eq!(f.count(Severity::NeedsAttention), 1);
        assert_eq!(f.alerts().count(), 0);
    }

    #[test]
    fn readiness_never_raises_a_critical_issue() {
        // Overview relies on this: its alerts card skips readiness.
        for v in [
            Verdict::Optimized,
            Verdict::NeedsAttention,
            Verdict::Informational,
            Verdict::NotApplicable,
            Verdict::Running,
            Verdict::NotChecked,
            Verdict::Unavailable,
        ] {
            for a in [None, Some(Action::ApplyTweak("game_mode")), Some(Action::OpenPage("display"))] {
                let r = report(vec![check("x", v, a)]);
                assert_eq!(eval(Some(&r), Reading::Pending).alerts().count(), 0, "{v:?}");
            }
        }
    }

    #[test]
    fn every_severity_has_a_label_and_meaning() {
        for s in Severity::ALL {
            assert!(!s.label().is_empty() && !s.meaning().is_empty());
        }
    }
}

/// Evidence rules that hold whatever produced a finding (design section 5):
/// a heuristic (Suspected) is never more than a Potential improvement, and a
/// finding with no confidence at all can't claim a problem.
fn cap_severity(f: &mut Finding) {
    let weak = match f.confidence {
        Some((Confidence::Suspected, _)) => true,
        None => f.severity.needs_action(),
        _ => false,
    };
    if weak && f.severity < Severity::PotentialImprovement {
        f.severity = Severity::PotentialImprovement;
    }
}

#[cfg(test)]
mod cap_tests {
    use super::*;

    fn finding(severity: Severity, confidence: Option<Confidence>) -> Finding {
        let mut f = hardware::unreadable("x");
        f.severity = severity;
        f.confidence = confidence.map(|c| (c, "test"));
        f
    }

    #[test]
    fn suspected_or_unbacked_findings_never_claim_a_problem() {
        for s in [Severity::Critical, Severity::NeedsAttention] {
            for c in [Some(Confidence::Suspected), None] {
                let mut f = finding(s, c);
                cap_severity(&mut f);
                assert_eq!(f.severity, Severity::PotentialImprovement, "{s:?} {c:?}");
            }
            for c in [Confidence::Confirmed, Confidence::Likely] {
                let mut f = finding(s, Some(c));
                cap_severity(&mut f);
                assert_eq!(f.severity, s, "backed findings keep their severity");
            }
        }
        for s in [Severity::PotentialImprovement, Severity::UnableToVerify, Severity::Informational, Severity::Healthy]
        {
            let mut f = finding(s, Some(Confidence::Suspected));
            cap_severity(&mut f);
            assert_eq!(f.severity, s, "lower severities are untouched");
        }
        assert_eq!(Confidence::Suspected.label(), "Suspected");
    }
}
