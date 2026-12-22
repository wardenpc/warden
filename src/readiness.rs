//! Competitive Readiness: configuration checks, NOT an FPS prediction.
//!
//! `evaluate` is pure: the UI gathers inputs (tweak status, ping stats, DNS
//! benchmark, startup count, memory, notifications, display findings) and this
//! module turns them into checks.
//!
//! Scoring rules (every scored check has the same weight):
//! - Required checks are the ones that apply to this system: Optimized,
//!   NeedsAttention, Running, NotChecked and Unavailable.
//! - Score = Optimized / required. A required check that has not finished
//!   (Running, NotChecked) or could not be verified (Unavailable) stays in
//!   the total but earns nothing, so it can never be counted as a pass and
//!   100 means every required check finished and passed.
//! - NotApplicable (unsupported on this hardware) and Informational checks
//!   are left out of the total: they never add or remove points.
//! - Acknowledged checks become Informational and never lower the score.
//! - Fewer than `MIN_VERIFIED` finished checks => no score at all.
//! - While any required check is unfinished or unverified the report is
//!   `provisional`, and the score stays below 100.

//!
//! Expectations (optional, set by the user):
//! - Only expectations the user set are checked; unset ones are never counted
//!   for or against.
//! - A set expectation decides its check: match => Optimized, mismatch =>
//!   NeedsAttention ("expected X, found Y"), unreadable => Unavailable, not
//!   checked yet => NotChecked. "I use this intentionally" still applies on top.
//! - Nothing is ever applied from here; checks only link to the relevant page.

use std::collections::{HashMap, HashSet};

use crate::audit::{self, AuditRaw, ConfigState, PowerPlan};
use crate::display::{self, DisplayReport, FeatureState, Finding, Level, Monitor};
use crate::hw::CpuFacts;
use crate::net_ping::PingStats;
use crate::probe::gaming::{PlanReading, ServiceState};
use crate::settings::Expectations;
use crate::tweaks::Status;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Optimized,
    NeedsAttention,
    Informational,
    /// Unsupported on this hardware / setup: left out of the score.
    NotApplicable,
    /// A diagnostic is collecting data right now (see `Check::progress`).
    Running,
    /// No data yet (still loading, not measured yet).
    NotChecked,
    /// A read was attempted but the value could not be determined.
    Unavailable,
}

impl Verdict {
    /// Counts towards the score.
    pub fn is_verified(self) -> bool {
        matches!(self, Verdict::Optimized | Verdict::NeedsAttention)
    }

    /// Relevant to this system but not (yet) verified.
    pub fn is_unverified(self) -> bool {
        matches!(self, Verdict::Running | Verdict::NotChecked | Verdict::Unavailable)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Apply a tweak by id (UI confirms first).
    ApplyTweak(&'static str),
    /// Navigate: "performance", "network", "system", "games", "display".
    OpenPage(&'static str),
}

#[derive(Clone, Debug)]
pub struct Check {
    pub id: &'static str,
    pub name: &'static str,
    pub verdict: Verdict,
    /// What was measured / found.
    pub detail: String,
    pub recommendation: Option<String>,
    /// Why this check matters (and its limits).
    pub explanation: &'static str,
    pub action: Option<Action>,
    /// User can mark "I use this intentionally" (moves it to Informational).
    pub acknowledgeable: bool,
    /// While Running: (done, needed) samples.
    pub progress: Option<(usize, usize)>,
}

/// Display data for the readiness checks: the report plus its findings
/// (computed by `display::findings`, kept separate so tests can inject them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayInput {
    pub report: DisplayReport,
    pub findings: Vec<Finding>,
}

impl DisplayInput {
    /// Build from a finished Display Diagnostics report.
    pub fn from_report(report: &DisplayReport) -> Self {
        DisplayInput { report: report.clone(), findings: display::findings(report) }
    }
}

#[derive(Clone, Debug, Default)]
pub struct ReadinessInput {
    /// False until the first tweak-status read has finished (=> NotChecked).
    pub tweaks_loaded: bool,
    pub tweak_status: HashMap<String, Status>,
    pub ping: Option<PingStats>,
    pub ping_target: String,
    pub current_dns: Vec<String>,
    /// From a finished DNS benchmark: (best name, best score, current score).
    pub dns_bench: Option<(String, f64, Option<f64>)>,
    /// What may stop working when the DNS servers in use now are replaced.
    pub dns_replaced: Option<String>,
    /// A DNS benchmark is running now: (servers done, servers total).
    pub dns_progress: Option<(usize, usize)>,
    /// False until the startup / memory / notification reads have finished.
    pub system_loaded: bool,
    pub enabled_startup_count: Option<usize>,
    /// (total, available) bytes.
    pub memory: Option<(u64, u64)>,
    /// Check ids the user marked as intentional.
    pub acknowledged: HashSet<String>,
    /// Result of `read_notifications()` (toasts enabled?).
    pub notifications_enabled: Option<bool>,
    /// None until Display Diagnostics has produced a report.
    pub display: Option<DisplayInput>,
    /// The ping monitor is running now. When false, ping stats are stale and ignored.
    pub ping_running: bool,
    /// Live ping is turned off (its default until the user presses Start).
    pub ping_off: bool,
    /// The user's expectations (unset fields are ignored).
    pub expectations: Expectations,
    /// Read by the last "Run checklist" (None = not run yet).
    pub facts: Option<SessionFacts>,
    /// Processor facts (the one canonical `hw::CpuFacts`). None when unknown
    /// (then the generic power-plan advice applies).
    pub cpu: Option<CpuFacts>,
    /// AMD's 3D V-Cache Performance Optimizer driver, the same reading as the
    /// Diagnostics V-Cache audit (judged on a dual-CCD X3D only). None = not read.
    pub vcache_driver: Option<ServiceState>,
    /// Xbox Game Bar was read and isn't installed: that driver can't tell when
    /// a game runs (the same reading as the audit).
    pub game_bar_missing: bool,
    /// A laptop running on battery now: many lower the screen's refresh rate
    /// then.
    pub on_battery: bool,
    /// The hardware is still being read: the power-plan check waits for it, so a
    /// dual-CCD X3D never shows the generic advice first.
    pub cpu_loading: bool,
    /// The active power plan and its core-parking minimum, read the same way as
    /// the Diagnostics V-Cache audit. None until the system read has finished.
    pub plan: Option<Result<PlanReading, String>>,
}

// ---------------------------------------------------------------------------
// Expectations
// ---------------------------------------------------------------------------

/// Settings read by "Run checklist" (read-only), compared with expectations.
#[derive(Clone, Debug, PartialEq)]
pub struct SessionFacts {
    pub game_mode: ConfigState,
    /// Background recording (HistoricalCaptureEnabled), the setting
    /// `game_dvr_off` changes.
    pub background_recording: ConfigState,
    pub power_plans: Result<Vec<PowerPlan>, String>,
}

impl SessionFacts {
    /// Pure: from an audit read (same state rules as the audit rows).
    pub fn from_raw(raw: &AuditRaw) -> Self {
        let game_mode = match &raw.game_mode {
            Ok(v) => audit::game_mode_state(v, raw.windows_build).0,
            Err(_) => ConfigState::UnableToVerify,
        };
        let background_recording = match &raw.background_recording {
            Ok(v) => audit::background_recording_state(*v).0,
            Err(_) => ConfigState::UnableToVerify,
        };
        SessionFacts { game_mode, background_recording, power_plans: raw.power_plans.clone() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    Met,
    Mismatch,
    /// Read, but the value could not be determined (or the monitor is not connected).
    UnableToVerify,
    /// Not read yet (checklist not run / display not read).
    NotChecked,
}

/// One user expectation compared with what was found.
#[derive(Clone, Debug, PartialEq)]
pub struct ExpectationResult {
    /// "game_mode", "game_dvr", "power_plan", "display_res:<monitor>", "display_hz:<monitor>"
    /// (see `monitor_key`).
    pub key: String,
    /// What is compared, e.g. "Game Mode", "AW2524HF refresh rate".
    pub what: String,
    pub expected: String,
    pub found: String,
    pub outcome: Outcome,
    /// Page id to open (never an action that changes anything).
    pub page: &'static str,
}

impl ExpectationResult {
    /// Plain-language line: always says what was expected and what was found.
    pub fn message(&self) -> String {
        let (what, exp, found) = (&self.what, &self.expected, &self.found);
        match self.outcome {
            Outcome::Met => format!("{what}: {found}, as you expect"),
            Outcome::Mismatch => format!("{what}: expected {exp}, found {found}"),
            Outcome::UnableToVerify => format!("{what}: expected {exp}; unable to verify ({found})"),
            Outcome::NotChecked => format!("{what}: expected {exp}; not checked yet ({found})"),
        }
    }
}

/// Counts over the expectations the user set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChecklistSummary {
    pub met: usize,
    pub mismatched: usize,
    pub unverified: usize,
    pub not_checked: usize,
}

impl ChecklistSummary {
    pub fn of(results: &[ExpectationResult]) -> Self {
        let n = |o: Outcome| results.iter().filter(|r| r.outcome == o).count();
        ChecklistSummary {
            met: n(Outcome::Met),
            mismatched: n(Outcome::Mismatch),
            unverified: n(Outcome::UnableToVerify),
            not_checked: n(Outcome::NotChecked),
        }
    }

    pub fn total(&self) -> usize {
        self.met + self.mismatched + self.unverified + self.not_checked
    }

    pub fn text(&self) -> String {
        if self.total() == 0 {
            return "No expectations set".to_string();
        }
        let mut parts = vec![format!("{} of {} as expected", self.met, self.total())];
        if self.mismatched > 0 {
            parts.push(format!("{} different", self.mismatched));
        }
        if self.unverified > 0 {
            parts.push(format!("{} unable to verify", self.unverified));
        }
        if self.not_checked > 0 {
            parts.push(format!("{} not checked yet", self.not_checked));
        }
        parts.join(" · ")
    }
}

/// Refresh rates match when they differ by at most `display::REFRESH_TOLERANCE_HZ`
/// (1 Hz, the same rule Display Diagnostics uses). So 59.94 matches 60,
/// 119.88 matches 120 and 143.98 matches 144 (Windows lists NTSC-style
/// fractional rates next to the rounded ones, and drivers report either),
/// while 75 vs 60 or 120 vs 144 are different rates.
pub fn refresh_matches(expected: f64, found: f64) -> bool {
    expected.is_finite() && found.is_finite() && (expected - found).abs() <= display::REFRESH_TOLERANCE_HZ
}

/// Resolutions match exactly, or with width/height swapped (a rotated panel
/// reports its mode that way; rotation is a separate choice).
pub fn resolution_matches(expected: (u32, u32), found: (u32, u32)) -> bool {
    expected == found || (expected.0 == found.1 && expected.1 == found.0)
}

fn on_off(b: bool) -> &'static str {
    if b {
        "on"
    } else {
        "off"
    }
}

fn state_found(s: ConfigState) -> String {
    match s {
        ConfigState::Enabled => "on".into(),
        ConfigState::Disabled => "off".into(),
        other => other.label().to_lowercase(),
    }
}

fn compare_flag(
    key: &str,
    what: &str,
    expected: Option<bool>,
    found: Option<ConfigState>,
    out: &mut Vec<ExpectationResult>,
) {
    let Some(want) = expected else { return };
    let (outcome, found) = match found {
        None => (Outcome::NotChecked, "press Run checklist".to_string()),
        Some(s @ (ConfigState::Enabled | ConfigState::Disabled)) => {
            let is_on = s == ConfigState::Enabled;
            (if is_on == want { Outcome::Met } else { Outcome::Mismatch }, state_found(s))
        }
        Some(s) => (Outcome::UnableToVerify, state_found(s)),
    };
    out.push(ExpectationResult {
        key: key.into(),
        what: what.into(),
        expected: on_off(want).into(),
        found,
        outcome,
        page: "performance",
    });
}

/// Tells the connected monitors apart. Duplicated displays share a device name.
fn monitor_key(m: &Monitor) -> &str {
    m.device_path.as_deref().unwrap_or(&m.device_name)
}

/// Pure: compare every *set* expectation with what was found. Unset
/// expectations produce no result at all. Each belongs to one monitor
/// (`settings::expectation_for`); a saved monitor that is not connected is
/// "unable to verify", never a mismatch.
pub fn check_expectations(
    exp: &Expectations,
    display: Option<&DisplayReport>,
    facts: Option<&SessionFacts>,
) -> Vec<ExpectationResult> {
    let mut out = Vec::new();

    for (i, d) in exp.displays.iter().enumerate() {
        let name = d
            .friendly_name
            .clone()
            .filter(|n| !n.trim().is_empty())
            .unwrap_or_else(|| d.device_name.trim_start_matches(r"\\.\").to_string());
        let own = |m: &&Monitor, all: &[Monitor]| crate::settings::expectation_for(&exp.displays, m, all) == Some(i);
        let monitor = display.map(|r| r.monitors.iter().find(|m| own(m, &r.monitors)));
        let key = match monitor.flatten() {
            Some(m) => monitor_key(m).to_string(),
            // Never the key of a connected monitor.
            None => format!("not connected:{}", d.device_path.as_deref().unwrap_or(&d.device_name)),
        };
        // (outcome, found) when the monitor itself is missing / unread.
        let missing = || -> Option<(Outcome, String)> {
            match monitor {
                None => Some((Outcome::NotChecked, "display settings not read yet".into())),
                Some(None) => Some((Outcome::UnableToVerify, "this monitor isn't connected right now".into())),
                Some(Some(_)) => None,
            }
        };
        if let Some(want) = d.resolution {
            let (outcome, found) = missing().unwrap_or_else(|| match monitor.flatten().and_then(|m| m.resolution) {
                Some(f) => {
                    (if resolution_matches(want, f) { Outcome::Met } else { Outcome::Mismatch }, display::fmt_res(f))
                }
                None => (Outcome::UnableToVerify, "Windows didn't report the resolution".into()),
            });
            out.push(ExpectationResult {
                key: format!("display_res:{key}"),
                what: format!("{name} resolution"),
                expected: display::fmt_res(want),
                found,
                outcome,
                page: "display",
            });
        }
        if let Some(want) = d.refresh_hz {
            let valid = want.is_finite() && want > 0.0;
            let expected = if valid { display::fmt_hz(want) } else { "an invalid rate".to_string() };
            let (outcome, found) = if !valid {
                (Outcome::UnableToVerify, "the saved expectation isn't a valid rate".to_string())
            } else {
                missing().unwrap_or_else(|| match monitor.flatten().and_then(|m| m.refresh_hz) {
                    Some(f) => {
                        (if refresh_matches(want, f) { Outcome::Met } else { Outcome::Mismatch }, display::fmt_hz(f))
                    }
                    None => (Outcome::UnableToVerify, "Windows didn't report the refresh rate".into()),
                })
            };
            out.push(ExpectationResult {
                key: format!("display_hz:{key}"),
                what: format!("{name} refresh rate"),
                expected,
                found,
                outcome,
                page: "display",
            });
        }
    }

    if let Some(want) = exp.power_plan.as_deref().map(str::trim).filter(|g| !g.is_empty()) {
        let plans = facts.map(|f| &f.power_plans);
        let listed =
            plans.and_then(|p| p.as_ref().ok()).and_then(|l| l.iter().find(|p| p.guid.eq_ignore_ascii_case(want)));
        let expected = match (listed, plans) {
            (Some(p), _) => p.label(),
            (None, Some(Ok(_))) => format!("plan {want} (no longer listed)"),
            (None, _) => format!("plan {want}"),
        };
        let (outcome, found) = match plans {
            None => (Outcome::NotChecked, "press Run checklist".to_string()),
            Some(Err(e)) => (Outcome::UnableToVerify, e.clone()),
            Some(Ok(list)) => match list.iter().find(|p| p.active) {
                None => (Outcome::UnableToVerify, "the active plan wasn't marked".to_string()),
                Some(a) if a.guid.eq_ignore_ascii_case(want) => (Outcome::Met, a.label()),
                Some(a) => (Outcome::Mismatch, a.label()),
            },
        };
        out.push(ExpectationResult {
            key: "power_plan".into(),
            what: "Power plan".into(),
            expected,
            found,
            outcome,
            page: "performance",
        });
    }

    compare_flag("game_mode", "Game Mode", exp.game_mode, facts.map(|f| f.game_mode), &mut out);
    compare_flag(
        "game_dvr",
        "Background recording",
        exp.background_recording,
        facts.map(|f| f.background_recording),
        &mut out,
    );
    out
}

/// A set expectation decides the check (see module docs). Never applies anything.
fn judge_by_expectation(c: &mut Check, r: &ExpectationResult) {
    c.detail = r.message();
    c.action = Some(Action::OpenPage(r.page));
    c.recommendation = None;
    c.verdict = match r.outcome {
        Outcome::Met => Verdict::Optimized,
        Outcome::Mismatch => {
            c.recommendation = Some(
                "Change it in Windows if this isn't what you want, or update your expectation. \
                 Warden doesn't change it from here."
                    .into(),
            );
            Verdict::NeedsAttention
        }
        Outcome::UnableToVerify => Verdict::Unavailable,
        Outcome::NotChecked => {
            c.recommendation = Some("Press Run checklist to compare with your expectation.".into());
            Verdict::NotChecked
        }
    };
}

const DVR_TURN_OFF: &str = "Turn off background recording unless you use instant replay.";

/// Background recording differs from the user's expectation: point at what
/// can actually change it, never at a switch that is already on.
/// - Expected off, found on, and Warden's switch is offered: Apply it here.
/// - Expected off but the switch can't be applied (only with a backup from
///   an older version of Warden): say where Windows keeps it.
/// - Expected on, found off: Warden doesn't turn recording on, so it says
///   where to do that.
/// - Unable to verify: nothing recommended and no action.
fn dvr_expectation_action(c: &mut Check, r: &ExpectationResult, input: &ReadinessInput) {
    if r.outcome == Outcome::UnableToVerify {
        c.action = None;
    }
    if r.outcome != Outcome::Mismatch {
        return;
    }
    let status = input.tweak_status.get("game_dvr_off").copied().unwrap_or(Status::Unknown);
    let (action, text) = if r.expected == on_off(false) {
        if input.tweaks_loaded && matches!(status, Status::NotApplied | Status::Partial) {
            (Some(Action::ApplyTweak("game_dvr_off")), DVR_TURN_OFF)
        } else {
            (None, "Turn off \"Record what happened\" in Settings > Gaming > Captures, or change your expectation.")
        }
    } else {
        (
            None,
            "Turn on \"Record what happened\" in Settings > Gaming > Captures if you use instant replay, or change \
             your expectation.",
        )
    };
    c.action = action;
    c.recommendation = Some(text.into());
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    /// 0–100: Optimized / required checks; None when fewer than `MIN_VERIFIED` finished.
    pub score: Option<u8>,
    /// (finished checks, required checks). Required = finished + Running + NotChecked + Unavailable.
    pub coverage: (usize, usize),
    /// True when any relevant check is NotChecked / Unavailable.
    pub provisional: bool,
    pub checks: Vec<Check>,
}

impl Report {
    /// Text for the score headline. A provisional score always carries the
    /// label, so an unverified "100" is never shown as a clean result.
    pub fn score_text(&self) -> String {
        match self.score {
            None => "Not enough verified data yet".to_string(),
            Some(v) if self.provisional => format!("{v} (provisional)"),
            Some(v) => v.to_string(),
        }
    }

    /// Why some required checks are not verified: "1 running, 2 not checked".
    pub fn unverified_text(&self) -> String {
        let count = |v: Verdict| self.checks.iter().filter(|c| c.verdict == v).count();
        let parts: Vec<String> = [
            (count(Verdict::Running), "running"),
            (count(Verdict::NotChecked), "not checked"),
            (count(Verdict::Unavailable), "unable to verify"),
        ]
        .into_iter()
        .filter(|(n, _)| *n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        parts.join(", ")
    }

    /// "Based on N of M checks".
    pub fn coverage_text(&self) -> String {
        let (n, m) = self.coverage;
        format!("Based on {n} of {m} check{}", if m == 1 { "" } else { "s" })
    }
}

/// Blocking registry read: are Windows toast notifications enabled?
pub fn read_notifications() -> Option<bool> {
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;
    let key = match RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags(r"Software\Microsoft\Windows\CurrentVersion\PushNotifications", KEY_READ)
    {
        Ok(k) => k,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(true),
        Err(_) => return None,
    };
    match key.get_value::<u32, _>("ToastEnabled") {
        Ok(v) => Some(v != 0),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(true),
        Err(_) => None,
    }
}

/// Shown instead of stale numbers when the ping monitor is not running or has no samples.
pub const NETWORK_NOT_MEASURED: &str = "Network stability: not measured right now";

/// Shown while live ping is turned off.
pub const NETWORK_PING_OFF: &str = "Live ping is off, so this isn't checked (not scored)";

/// Minimum ping samples before network stability is judged.
const MIN_PING_SAMPLES: usize = 20;
const MAX_LOSS_PCT: f64 = 1.0;
const MAX_JITTER_MS: f64 = 5.0;
/// One lost ping is over [`MAX_LOSS_PCT`] until 100 samples are in, and
/// happens on a healthy line, so loss takes at least this many.
const MIN_LOST_PINGS: usize = 2;
const LOW_MEMORY_PCT: f64 = 15.0;
const MAX_STARTUP_APPS: usize = 15;
/// Fewer verified checks than this => no score.
pub const MIN_VERIFIED: usize = 3;

fn startup_apps(n: usize) -> String {
    match n {
        1 => "1 app starts with Windows".into(),
        _ => format!("{n} apps start with Windows"),
    }
}

fn check(
    id: &'static str,
    name: &'static str,
    verdict: Verdict,
    detail: impl Into<String>,
    explanation: &'static str,
) -> Check {
    Check {
        id,
        name,
        verdict,
        detail: detail.into(),
        recommendation: None,
        explanation,
        action: None,
        acknowledgeable: false,
        progress: None,
    }
}

/// Shared logic for checks backed by a single tweak.
#[allow(clippy::too_many_arguments)]
fn tweak_check(
    input: &ReadinessInput,
    id: &'static str,
    name: &'static str,
    tweak: &'static str,
    good: &str,
    bad: &str,
    recommendation: &str,
    explanation: &'static str,
) -> Check {
    if !input.tweaks_loaded {
        return check(id, name, Verdict::NotChecked, "Reading the current setting…", explanation);
    }
    let status = input.tweak_status.get(tweak).copied().unwrap_or(Status::Unknown);
    match status {
        Status::Applied => check(id, name, Verdict::Optimized, good, explanation),
        // Not offered by this hardware: not a failure, left out of the score.
        Status::Unsupported => check(
            id,
            name,
            Verdict::NotApplicable,
            "Not available on this system, so it is left out of the score",
            explanation,
        ),
        // WindowsDefault only occurs for HAGS, which readiness doesn't check;
        // treated like "not Warden's value" for safety.
        Status::NotApplied | Status::Partial | Status::WindowsDefault => {
            let mut c = check(id, name, Verdict::NeedsAttention, bad, explanation);
            if status == Status::Partial {
                c.detail.push_str(" (partially configured)");
            }
            c.recommendation = Some(recommendation.to_string());
            c.action = Some(Action::ApplyTweak(tweak));
            c
        }
        Status::Unknown => check(id, name, Verdict::Unavailable, "Couldn't read the current setting", explanation),
    }
}

const POWER_EXPLANATION: &str = "AMD and Intel tune current processors for the Balanced plan, and Intel says \
     Core Ultra 200S processors get full performance on Balanced with an up-to-date Windows. (Before Intel's \
     update, Windows earlier than 26100.2314 or old microcode, Balanced measurably cost them application \
     performance; the fix is Windows Update and a BIOS update, not a high-performance plan.) High-performance \
     plans keep the processor at a higher minimum speed and stop core parking, so clocks respond faster to sudden \
     load, but no controlled test of game frame times on current Windows shows a gain. They cost idle power, heat \
     and fan noise, and battery life on laptops. So Warden shows which plan is active but leaves it out of the \
     score, unless you set an expected power plan.";

/// Power plan on any CPU except a dual-CCD X3D. Warden's high-performance plan
/// is an Experimental setting (no measured game gain, and vendors tune for
/// Balanced), so the plan is shown but never scored either way. An
/// expectation the user set still decides the check.
fn power_check(input: &ReadinessInput) -> Check {
    let detail = if !input.tweaks_loaded {
        "Reading the current setting…"
    } else {
        match input.tweak_status.get("power_plan").copied().unwrap_or(Status::Unknown) {
            Status::Applied => "A high-performance plan is active (not scored)",
            Status::NotApplied | Status::Partial | Status::WindowsDefault => {
                "Warden's high-performance plan is off. That's fine: it's optional (not scored)"
            }
            Status::Unsupported => "A high-performance plan doesn't suit this PC (not scored)",
            Status::Unknown => "Couldn't read the current setting (not scored)",
        }
    };
    check("power_plan", "Power plan", Verdict::Informational, detail, POWER_EXPLANATION)
}

const X3D_POWER_EXPLANATION: &str = "On dual-CCD X3D processors only one CCD has the extra 3D V-Cache. AMD's \
     driver keeps games on it by parking the other CCD's cores while a game runs, which needs the Balanced plan's \
     core parking and Windows Game Mode. High-performance plans turn core parking off, so games can spread onto \
     the cores without the cache. Reviewers measured cache-sensitive games running faster on the V-Cache \
     cores (about 20% in one game in one test; far less in most). AMD recommends the Balanced plan for these \
     processors.";

/// Power plan on a dual-CCD X3D: the generic advice is reversed. Judged by the
/// same rule as the Diagnostics V-Cache audit (`findings::gaming::x3d_audit`):
/// Windows' Balanced plan with core parking allowed. Core parking is read from
/// the active plan, never inferred from the plan type.
fn dual_x3d_power_check(input: &ReadinessInput, cpu: &CpuFacts) -> Check {
    let (id, name) = ("power_plan", "Power plan");
    let plan = match &input.plan {
        None => {
            return check(id, name, Verdict::NotChecked, "Reading the active power plan…", X3D_POWER_EXPLANATION);
        }
        Some(Err(_)) => {
            return check(
                id,
                name,
                Verdict::Unavailable,
                "Unable to verify the active power plan and core parking",
                X3D_POWER_EXPLANATION,
            );
        }
        Some(Ok(p)) => p,
    };
    let balanced = plan.is_balanced();
    let plan_name = plan.name.clone().unwrap_or_else(|| plan.guid.clone());
    let cpu_name = short_cpu(&cpu.model);
    // Warden's own plan is active: Revert restores the previous one.
    let warden_hint = if input.tweak_status.get("power_plan") == Some(&Status::Applied) {
        " If Warden set the plan, Revert on Optimize > Tweaks restores the one you had."
    } else {
        ""
    };
    let attention = |detail: String, rec: String| {
        let mut c = check(id, name, Verdict::NeedsAttention, detail, X3D_POWER_EXPLANATION);
        c.recommendation = Some(rec);
        // Only Warden's own plan can be undone there; the fix is in Windows.
        if !warden_hint.is_empty() {
            c.action = Some(Action::OpenPage("performance"));
        }
        c
    };
    match plan.core_parking_allowed() {
        Some(false) => attention(
            format!(
                "Core parking is off in \"{plan_name}\", which stops AMD's driver keeping games on the V-Cache cores"
            ),
            format!(
                "{cpu_name} is a dual-CCD X3D processor: choose Windows' Balanced plan in Control Panel > Power \
                 Options, or set \"Processor performance core parking min cores\" back to its default.{warden_hint}"
            ),
        ),
        _ if !balanced => attention(
            format!("\"{plan_name}\" is active, not Windows' Balanced plan that AMD recommends for these processors"),
            format!(
                "{cpu_name} is a dual-CCD X3D processor: choose the Balanced plan in Control Panel > Power \
                 Options.{warden_hint}"
            ),
        ),
        Some(true) => check(
            id,
            name,
            Verdict::Optimized,
            "Windows' Balanced plan with core parking allowed (AMD's recommended setup for dual-CCD X3D)",
            X3D_POWER_EXPLANATION,
        ),
        None => check(
            id,
            name,
            Verdict::Unavailable,
            "Balanced plan is active; core parking: unable to verify (the plan didn't report it)",
            X3D_POWER_EXPLANATION,
        ),
    }
}

const VCACHE_EXPLANATION: &str = "AMD's 3D V-Cache Performance Optimizer driver, part of the AMD chipset driver \
     package, is what steers games to the V-Cache CCD on dual-CCD X3D processors. It relies on Windows Game Mode \
     and Xbox Game Bar's game detection, so keep both on. Without the driver, Windows schedules games on either \
     CCD.";

/// What to do when AMD's V-Cache driver is installed but not running. Shared
/// with the Diagnostics V-Cache audit.
pub(crate) const VCACHE_NOT_RUNNING_FIX: &str =
    "Restart the PC. If the driver still doesn't run, set CPPC Dynamic Preferred Cores to Auto or Driver in the \
     BIOS (System > BIOS guide shows where), then reinstall the AMD chipset driver.";

/// Dual-CCD X3D only: is AMD's V-Cache driver installed and running?
fn vcache_driver_check(cpu: &CpuFacts, driver: Option<&ServiceState>, game_bar_missing: bool) -> Check {
    let (id, name) = ("x3d_driver", "3D V-Cache driver");
    match driver {
        Some(ServiceState::Running) if game_bar_missing => {
            let mut c = check(
                id,
                name,
                Verdict::NeedsAttention,
                "AMD's driver is running, but Xbox Game Bar isn't installed, so it can't tell when a game is running",
                VCACHE_EXPLANATION,
            );
            c.recommendation = Some("Install Xbox Game Bar from the Microsoft Store and keep it updated.".into());
            c
        }
        Some(ServiceState::Running) => check(
            id,
            name,
            Verdict::Optimized,
            "AMD 3D V-Cache Performance Optimizer is installed and running",
            VCACHE_EXPLANATION,
        ),
        Some(ServiceState::NotRunning(_)) => {
            let mut c = check(
                id,
                name,
                Verdict::NeedsAttention,
                "AMD's 3D V-Cache Performance Optimizer driver is installed but not running",
                VCACHE_EXPLANATION,
            );
            c.recommendation = Some(VCACHE_NOT_RUNNING_FIX.into());
            c
        }
        Some(ServiceState::NotInstalled) => {
            let mut c = check(
                id,
                name,
                Verdict::NeedsAttention,
                "AMD's 3D V-Cache Performance Optimizer driver isn't installed",
                VCACHE_EXPLANATION,
            );
            c.recommendation = Some(format!(
                "Install the latest AMD chipset driver for {} from AMD's website, then restart.",
                short_cpu(&cpu.model)
            ));
            c
        }
        None => {
            check(id, name, Verdict::Unavailable, "Couldn't check whether the driver is installed", VCACHE_EXPLANATION)
        }
    }
}

/// "AMD Ryzen 9 9950X3D 16-Core Processor" -> "Ryzen 9 9950X3D".
fn short_cpu(model: &str) -> String {
    let words: Vec<&str> = model.split_whitespace().filter(|w| *w != "AMD").collect();
    let end = words.iter().position(|w| w.ends_with("X3D")).map(|i| i + 1).unwrap_or(words.len());
    words[..end].join(" ")
}

/// Move an acknowledgeable NeedsAttention check to Informational.
fn acknowledge(c: &mut Check, input: &ReadinessInput, detail: &str) {
    c.acknowledgeable = c.verdict == Verdict::NeedsAttention;
    if c.acknowledgeable && input.acknowledged.contains(c.id) {
        c.verdict = Verdict::Informational;
        c.detail = detail.to_string();
        c.recommendation = None;
        c.action = None;
    }
}

fn feature_word(s: FeatureState) -> &'static str {
    match s {
        FeatureState::On => "on",
        FeatureState::Off => "off (supported)",
        FeatureState::NotSupported => "not supported",
        FeatureState::Unknown => "unknown",
    }
}

fn monitor_label(m: &Monitor) -> String {
    m.friendly_name.clone().or_else(|| m.model.clone()).unwrap_or_else(|| "Primary monitor".to_string())
}

const REFRESH_EXPLANATION: &str = "A monitor running below the refresh rate it supports shows fewer, \
    older frames and makes motion look less smooth. Windows sometimes falls back to 60 Hz after a driver \
    update, a cable change or a new monitor. This checks the primary monitor only.";
const HDR_VRR_EXPLANATION: &str = "HDR and variable refresh rate depend on the monitor, cable, GPU driver \
    and game. Neither is universally better for competitive play, so this is shown for information only \
    and never affects the score.";

fn display_checks(input: &ReadinessInput, expected: &[ExpectationResult]) -> (Check, Check) {
    let open = Some(Action::OpenPage("display"));
    let Some(d) = &input.display else {
        let mut r = check(
            "display_refresh",
            "Monitor refresh rate",
            Verdict::NotChecked,
            "Display settings not read yet",
            REFRESH_EXPLANATION,
        );
        r.action = open.clone();
        let mut h = check(
            "display_hdr_vrr",
            "HDR and variable refresh",
            Verdict::Informational,
            "Display settings not read yet",
            HDR_VRR_EXPLANATION,
        );
        h.action = open;
        return (r, h);
    };

    let primary_idx =
        d.report.monitors.iter().position(|m| m.primary).or(if d.report.monitors.is_empty() { None } else { Some(0) });
    let primary = primary_idx.and_then(|i| d.report.monitors.get(i));

    // --- Refresh rate (from display::findings) ---------------------------------
    let finding = d
        .findings
        .iter()
        .find(|f| f.id == "refresh_rate" && f.monitor.is_some() && f.monitor == primary_idx)
        .or_else(|| d.findings.iter().find(|f| f.id == "refresh_rate" && f.monitor.is_none()));
    let mut refresh = match (finding, primary) {
        (_, None) => check(
            "display_refresh",
            "Monitor refresh rate",
            Verdict::Unavailable,
            "No active monitor was reported",
            REFRESH_EXPLANATION,
        ),
        (Some(f), Some(_)) => {
            let verdict = match f.level {
                Level::Optimal => Verdict::Optimized,
                Level::NeedsAttention => Verdict::NeedsAttention,
                Level::Informational => Verdict::Informational,
                Level::Unavailable => Verdict::Unavailable,
            };
            let mut c =
                check("display_refresh", "Monitor refresh rate", verdict, f.detail.clone(), REFRESH_EXPLANATION);
            if verdict == Verdict::NeedsAttention {
                c.recommendation = Some(f.how_to_fix.clone().unwrap_or_else(|| {
                    "Settings > System > Display > Advanced display > Choose a refresh rate.".to_string()
                }));
            }
            c
        }
        // No refresh finding for the primary monitor: show what Windows reports, unjudged.
        (None, Some(m)) => match m.refresh_hz {
            Some(hz) => check(
                "display_refresh",
                "Monitor refresh rate",
                Verdict::Informational,
                format!("{}: {hz:.0} Hz (not judged)", monitor_label(m)),
                REFRESH_EXPLANATION,
            ),
            None => check(
                "display_refresh",
                "Monitor refresh rate",
                Verdict::Unavailable,
                format!("{}: refresh rate couldn't be read", monitor_label(m)),
                REFRESH_EXPLANATION,
            ),
        },
    };
    if input.on_battery && refresh.verdict == Verdict::NeedsAttention {
        refresh.verdict = Verdict::Informational;
        refresh.detail.push_str(" The laptop runs on battery, and many lower the rate then: check again plugged in.");
        refresh.recommendation = None;
    }
    // A refresh-rate expectation for the primary monitor replaces Warden's own judgement.
    if let Some(m) = primary {
        let key = format!("display_hz:{}", monitor_key(m));
        if let Some(r) = expected.iter().find(|r| r.key.eq_ignore_ascii_case(&key)) {
            judge_by_expectation(&mut refresh, r);
        }
    }
    acknowledge(&mut refresh, input, "You run this refresh rate intentionally");
    // Opening Display Diagnostics is harmless, so keep the link even when acknowledged.
    refresh.action = open.clone();

    // --- HDR / VRR summary (never penalised) -----------------------------------
    let detail = match primary {
        Some(m) => {
            let mut s =
                format!("{}: HDR {}, variable refresh {}", monitor_label(m), feature_word(m.hdr), feature_word(m.vrr));
            if d.report.monitors.len() > 1 {
                s.push_str(&format!(" ({} monitors connected)", d.report.monitors.len()));
            }
            s
        }
        None => "No active monitor was reported".to_string(),
    };
    let mut hdr_vrr =
        check("display_hdr_vrr", "HDR and variable refresh", Verdict::Informational, detail, HDR_VRR_EXPLANATION);
    hdr_vrr.action = open;
    (refresh, hdr_vrr)
}

/// Pure: no I/O.
pub fn evaluate(input: &ReadinessInput) -> Report {
    let mut checks = Vec::new();
    let expected =
        check_expectations(&input.expectations, input.display.as_ref().map(|d| &d.report), input.facts.as_ref());
    let by_key = |key: &str| expected.iter().find(|r| r.key == key);

    // --- Display -------------------------------------------------------------
    // First: of everything on this list, a monitor below its refresh rate
    // costs a player the most.
    let (refresh, hdr_vrr) = display_checks(input, &expected);
    checks.push(refresh);

    // --- Game Mode -------------------------------------------------------
    let mut game_mode = tweak_check(
        input,
        "game_mode",
        "Windows Game Mode",
        "game_mode",
        "Game Mode is on",
        "Game Mode is off",
        "Turn Game Mode back on (Microsoft's default).",
        "Game Mode is Windows' own gaming setting. It prioritises the foreground game and holds back \
         Windows Update work and some notifications while you play. It reduces interruptions. It isn't \
         an FPS booster.",
    );
    // Partial means conflicting stored values (see `tweaks::game_mode_status_from`),
    // not "half on": say so, as Gaming configuration does.
    if input.tweaks_loaded && input.tweak_status.get("game_mode") == Some(&Status::Partial) {
        game_mode.detail = "Game Mode's stored values conflict, so it may be off".into();
    }
    if let Some(r) = by_key("game_mode") {
        judge_by_expectation(&mut game_mode, r);
    }
    checks.push(game_mode);

    // --- Background recording ---------------------------------------------
    // Judged, with or without an expectation, by the value the
    // `game_dvr_off` switch changes (audit::read_background_recording).
    let mut dvr = tweak_check(
        input,
        "game_dvr",
        "Background recording",
        "game_dvr_off",
        "Background recording is off",
        "Background recording is on",
        DVR_TURN_OFF,
        "Background recording (\"Record what happened\" in Game Bar) keeps a video encoder running for the \
         whole game session. On GPUs with a hardware encoder the cost is usually small, but it is still work \
         you may not need.",
    );
    if let Some(r) = by_key("game_dvr") {
        judge_by_expectation(&mut dvr, r);
        dvr_expectation_action(&mut dvr, r, input);
    }
    acknowledge(&mut dvr, input, "You use background recording intentionally");
    checks.push(dvr);

    // --- Power plan --------------------------------------------------------
    let dual_x3d = input.cpu.as_ref().filter(|c| c.dual_ccd_x3d());
    let mut power = if input.cpu_loading {
        check("power_plan", "Power plan", Verdict::NotChecked, "Reading the processor…", POWER_EXPLANATION)
    } else if let Some(cpu) = dual_x3d {
        dual_x3d_power_check(input, cpu)
    } else {
        power_check(input)
    };
    if let Some(r) = by_key("power_plan") {
        judge_by_expectation(&mut power, r);
    }
    acknowledge(&mut power, input, "You keep your current power plan intentionally");
    checks.push(power);

    // --- 3D V-Cache driver (dual-CCD X3D only) -------------------------------
    if let Some(cpu) = dual_x3d {
        checks.push(vcache_driver_check(cpu, input.vcache_driver.as_ref(), input.game_bar_missing));
    }

    checks.push(hdr_vrr);

    // --- Memory --------------------------------------------------------------
    const MEM_EXPLANATION: &str = "When available memory runs low, Windows pages data to disk, which \
        can cause stutter or long loads. This is a snapshot of the moment the check ran.";
    checks.push(match input.memory {
        Some((total, avail)) if total > 0 => {
            let pct = avail as f64 * 100.0 / total as f64;
            let gb = |b: u64| b as f64 / (1024.0 * 1024.0 * 1024.0);
            let detail = format!("{:.1} GB of {:.1} GB available ({pct:.0}%)", gb(avail), gb(total));
            if pct < LOW_MEMORY_PCT {
                let mut c = check("memory", "Available memory", Verdict::NeedsAttention, detail, MEM_EXPLANATION);
                c.recommendation =
                    Some("Close background apps (browsers, launchers, recorders) before playing.".into());
                c
            } else {
                check("memory", "Available memory", Verdict::Optimized, detail, MEM_EXPLANATION)
            }
        }
        _ if !input.system_loaded => {
            check("memory", "Available memory", Verdict::NotChecked, "Reading memory status…", MEM_EXPLANATION)
        }
        _ => {
            check("memory", "Available memory", Verdict::Unavailable, "Memory status couldn't be read", MEM_EXPLANATION)
        }
    });

    // --- Startup apps ------------------------------------------------------
    const STARTUP_EXPLANATION: &str = "Apps that start with Windows keep running in the background and \
        use memory and CPU time. Fewer startup apps mainly means a quicker, quieter system; review what \
        you actually need.";
    checks.push(match input.enabled_startup_count {
        Some(n) if n > MAX_STARTUP_APPS => {
            let mut c = check("startup", "Startup apps", Verdict::NeedsAttention, startup_apps(n), STARTUP_EXPLANATION);
            c.recommendation = Some("Disable startup apps you don't need (they can be re-enabled any time).".into());
            c.action = Some(Action::OpenPage("system"));
            c
        }
        Some(n) => check("startup", "Startup apps", Verdict::Optimized, startup_apps(n), STARTUP_EXPLANATION),
        None if !input.system_loaded => {
            check("startup", "Startup apps", Verdict::NotChecked, "Reading the startup list…", STARTUP_EXPLANATION)
        }
        None => {
            check("startup", "Startup apps", Verdict::Unavailable, "Startup list couldn't be read", STARTUP_EXPLANATION)
        }
    });

    // --- Network stability -----------------------------------------------
    const NET_EXPLANATION: &str = "Packet loss and jitter on your connection cause rubber-banding and \
        hit-registration problems. This measures ICMP ping to the chosen endpoint only. It isn't a \
        game-server measurement, and game servers can behave differently.";
    let target = if input.ping_target.trim().is_empty() { "the ping target" } else { input.ping_target.trim() };
    // Samples kept from before the monitor stopped are stale: never judged.
    let ping = input.ping.filter(|p| input.ping_running && p.count > 0);
    checks.push(match ping {
        // Many work, school and hotel networks and VPNs block ping, so no
        // answer at all doesn't show a bad connection.
        Some(p) if p.count >= MIN_PING_SAMPLES && p.loss_pct >= 100.0 => {
            let mut c = check(
                "network_stability",
                "Network stability",
                Verdict::Unavailable,
                format!(
                    "None of {} pings to {target} got an answer. The network may block ping, or the connection may be \
                     down",
                    p.count
                ),
                NET_EXPLANATION,
            );
            c.action = Some(Action::OpenPage("network"));
            c
        }
        Some(p) if p.count >= MIN_PING_SAMPLES => {
            let lost = (p.loss_pct * p.count as f64 / 100.0).round() as usize;
            let detail = format!(
                "{} samples to {target}: avg {:.0} ms, jitter {:.1} ms, loss {:.1}% (endpoint ping, not a game-server measurement)",
                p.count, p.avg, p.jitter, p.loss_pct
            );
            if (p.loss_pct > MAX_LOSS_PCT && lost >= MIN_LOST_PINGS) || p.jitter > MAX_JITTER_MS {
                let mut c = check("network_stability", "Network stability", Verdict::NeedsAttention, detail, NET_EXPLANATION);
                c.recommendation = Some(
                    "Prefer a wired connection, pause downloads/streams on the network, and check Wi-Fi signal or router load."
                        .into(),
                );
                c.action = Some(Action::OpenPage("network"));
                c
            } else {
                check("network_stability", "Network stability", Verdict::Optimized, detail, NET_EXPLANATION)
            }
        }
        Some(p) => {
            // Still collecting: Running, never a pass until the samples are in.
            let mut c = check(
                "network_stability",
                "Network stability",
                Verdict::Running,
                format!(
                    "Testing: {} of {MIN_PING_SAMPLES} samples to {target} so far. Keep Overview or Network > DNS and \
                     latency open",
                    p.count
                ),
                NET_EXPLANATION,
            );
            c.progress = Some((p.count, MIN_PING_SAMPLES));
            c
        }
        // The user's choice, so it never costs points.
        None if input.ping_off => {
            let mut c = check(
                "network_stability",
                "Network stability",
                Verdict::Informational,
                NETWORK_PING_OFF,
                NET_EXPLANATION,
            );
            c.recommendation = Some("Press Start on Network > DNS and latency to include it.".into());
            c.action = Some(Action::OpenPage("network"));
            c
        }
        None => {
            let mut c = check(
                "network_stability",
                "Network stability",
                Verdict::NotChecked,
                NETWORK_NOT_MEASURED,
                NET_EXPLANATION,
            );
            c.recommendation = Some(format!(
                "Latency to {target} is measured only while Overview or Network > DNS and latency is open. Results \
                 appear after a few seconds."
            ));
            c.action = Some(Action::OpenPage("network"));
            c
        }
    });

    // --- DNS -----------------------------------------------------------------
    const DNS_EXPLANATION: &str = "DNS speed affects name lookups and how quickly connections are set up \
        (launchers, matchmaking, web). It doesn't change your in-game ping once you are connected.";
    let current_desc = if input.current_dns.is_empty() { "unknown".to_string() } else { input.current_dns.join(", ") };
    checks.push(match &input.dns_bench {
        // A benchmark in progress: its result is not known yet, so it is Running
        // (no points) rather than the "not benchmarked" information.
        _ if input.dns_progress.is_some() => {
            let (done, total) = input.dns_progress.unwrap_or_default();
            let mut c = check(
                "dns",
                "DNS resolver",
                Verdict::Running,
                format!("Benchmarking DNS servers: {done} of {total} done. Current DNS: {current_desc}"),
                DNS_EXPLANATION,
            );
            c.progress = Some((done, total));
            c.action = Some(Action::OpenPage("network"));
            c
        }
        Some((best_name, best, Some(current))) if best.is_finite() => {
            if crate::net_dns::clearly_slower(*current, *best) {
                let cur_txt = if current.is_finite() { format!("{current:.0}") } else { "unreachable".into() };
                let mut c = check(
                    "dns",
                    "DNS resolver",
                    Verdict::NeedsAttention,
                    format!(
                        "Current DNS ({current_desc}) scored {cur_txt}; {best_name} scored {best:.0} (lower is better)"
                    ),
                    DNS_EXPLANATION,
                );
                let mut advice =
                    format!("Consider switching to {best_name} on Network > DNS and latency (fully reversible).");
                if let Some(note) = &input.dns_replaced {
                    advice += &format!(" {note}");
                }
                c.recommendation = Some(advice);
                c.action = Some(Action::OpenPage("network"));
                c
            } else {
                check(
                    "dns",
                    "DNS resolver",
                    Verdict::Optimized,
                    format!("Current DNS ({current_desc}) is within range of the fastest tested ({best_name})"),
                    DNS_EXPLANATION,
                )
            }
        }
        Some((best_name, _, _)) => {
            let mut c = check(
                "dns",
                "DNS resolver",
                Verdict::Informational,
                format!("Current DNS ({current_desc}) wasn't measured. Fastest tested: {best_name}"),
                DNS_EXPLANATION,
            );
            c.action = Some(Action::OpenPage("network"));
            c
        }
        None => {
            let mut c = check(
                "dns",
                "DNS resolver",
                Verdict::Informational,
                format!("Current DNS: {current_desc}. Not benchmarked yet"),
                DNS_EXPLANATION,
            );
            c.recommendation = Some("Run the DNS benchmark on Network > DNS and latency.".into());
            c.action = Some(Action::OpenPage("network"));
            c
        }
    });

    // --- Notifications -----------------------------------------------------
    const NOTIF_EXPLANATION: &str = "Toast notifications can pop up over a game and steal focus or \
        attention. Do Not Disturb / Focus silences them while you play without turning them off for good.";
    checks.push(match input.notifications_enabled {
        Some(true) => {
            let mut c = check(
                "notifications",
                "Notifications",
                Verdict::Informational,
                "Windows notifications are on",
                NOTIF_EXPLANATION,
            );
            c.acknowledgeable = true;
            if input.acknowledged.contains("notifications") {
                c.detail = "Windows notifications are on (you keep them on intentionally)".into();
            } else {
                c.recommendation = Some("Turn on Do Not Disturb (or a Focus session) while playing.".into());
            }
            c
        }
        Some(false) => check(
            "notifications",
            "Notifications",
            Verdict::Optimized,
            "Windows notifications are off",
            NOTIF_EXPLANATION,
        ),
        None if !input.system_loaded => check(
            "notifications",
            "Notifications",
            Verdict::NotChecked,
            "Reading the notification setting…",
            NOTIF_EXPLANATION,
        ),
        None => check(
            "notifications",
            "Notifications",
            Verdict::Unavailable,
            "Couldn't read the notification setting",
            NOTIF_EXPLANATION,
        ),
    });

    score(checks)
}

/// Pure scoring over finished checks (see the rules at the top).
fn score(checks: Vec<Check>) -> Report {
    let optimized = checks.iter().filter(|c| c.verdict == Verdict::Optimized).count();
    let verified = checks.iter().filter(|c| c.verdict.is_verified()).count();
    let unverified = checks.iter().filter(|c| c.verdict.is_unverified()).count();
    let required = verified + unverified;
    let provisional = unverified > 0;
    let score = (verified >= MIN_VERIFIED).then(|| {
        let v = (100.0 * optimized as f64 / required as f64).round() as u8;
        // Rounding must never turn an incomplete result into a perfect one.
        if optimized < required {
            v.min(99)
        } else {
            v
        }
    });
    Report { score, coverage: (verified, required), provisional, checks }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::DisplayExpectation;

    fn monitor(primary: bool, hz: Option<f64>) -> Monitor {
        Monitor {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: Some("TestMon".into()),
            primary,
            refresh_hz: hz,
            hdr: FeatureState::Off,
            vrr: FeatureState::On,
            ..Default::default()
        }
    }

    fn refresh_finding(level: Level) -> Finding {
        Finding {
            id: "refresh_rate",
            monitor: Some(0),
            level,
            title: "Refresh rate".into(),
            detail: "TestMon runs at 60 Hz; 144 Hz is available".into(),
            how_to_fix: Some("Settings > System > Display > Advanced display".into()),
        }
    }

    fn display_input(level: Option<Level>) -> DisplayInput {
        DisplayInput {
            report: DisplayReport { monitors: vec![monitor(true, Some(144.0))], errors: vec![] },
            findings: level.map(refresh_finding).into_iter().collect(),
        }
    }

    fn good_input() -> ReadinessInput {
        let mut ts = HashMap::new();
        for id in ["game_mode", "game_dvr_off", "power_plan"] {
            ts.insert(id.to_string(), Status::Applied);
        }
        ReadinessInput {
            tweaks_loaded: true,
            tweak_status: ts,
            ping: Some(PingStats { avg: 12.0, jitter: 1.0, loss_pct: 0.0, count: 60, ..Default::default() }),
            ping_target: "1.1.1.1".into(),
            current_dns: vec!["1.1.1.1".into()],
            dns_bench: Some(("Cloudflare".into(), 20.0, Some(22.0))),
            dns_replaced: None,
            dns_progress: None,
            system_loaded: true,
            enabled_startup_count: Some(5),
            memory: Some((16 << 30, 8 << 30)),
            acknowledged: HashSet::new(),
            notifications_enabled: Some(false),
            display: Some(display_input(Some(Level::Optimal))),
            ping_running: true,
            ping_off: false,
            expectations: Expectations::default(),
            facts: None,
            cpu: None,
            vcache_driver: None,
            game_bar_missing: false,
            on_battery: false,
            cpu_loading: false,
            plan: None,
        }
    }

    fn facts(game_mode: ConfigState, background_recording: ConfigState) -> SessionFacts {
        SessionFacts {
            game_mode,
            background_recording,
            power_plans: Ok(vec![
                PowerPlan { guid: BALANCED.into(), name: Some("Balanced".into()), active: true },
                PowerPlan { guid: HIGH.into(), name: Some("High performance".into()), active: false },
            ]),
        }
    }

    const BALANCED: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";
    const HIGH: &str = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";

    fn disp_exp(dev: &str, res: Option<(u32, u32)>, hz: Option<f64>) -> DisplayExpectation {
        DisplayExpectation {
            device_name: dev.into(),
            friendly_name: Some("TestMon".into()),
            device_path: None,
            resolution: res,
            refresh_hz: hz,
        }
    }

    fn report_with(res: (u32, u32), hz: f64) -> DisplayReport {
        let mut m = monitor(true, Some(hz));
        m.resolution = Some(res);
        DisplayReport { monitors: vec![m], errors: vec![] }
    }

    /// Two identical monitors whose numbers Windows swapped: each is still
    /// compared with its own expectation.
    #[test]
    fn expectations_follow_the_monitor_when_windows_renumbers_displays() {
        let at = |dev: &str, path: &str, primary: bool, hz: f64| Monitor {
            device_name: dev.into(),
            device_path: Some(path.into()),
            ..monitor(primary, Some(hz))
        };
        let saved = |dev: &str, path: &str, hz: f64| DisplayExpectation {
            device_path: Some(path.into()),
            ..disp_exp(dev, None, Some(hz))
        };
        let mut i = good_input();
        i.expectations.displays = vec![saved(r"\\.\DISPLAY1", "A", 360.0), saved(r"\\.\DISPLAY2", "B", 60.0)];
        i.display = Some(display_input(Some(Level::Optimal)));
        let report = |v| DisplayReport { monitors: v, errors: vec![] };
        let swapped = report(vec![at(r"\\.\DISPLAY2", "A", true, 360.0), at(r"\\.\DISPLAY1", "B", false, 60.0)]);
        let r = check_expectations(&i.expectations, Some(&swapped), None);
        assert_eq!(r.iter().map(|r| r.outcome).collect::<Vec<_>>(), vec![Outcome::Met; 2], "{r:?}");
        i.display.as_mut().unwrap().report = swapped;
        assert_eq!(get(&evaluate(&i), "display_refresh").verdict, Verdict::Optimized);

        // A unplugged, B now on its number: A isn't connected, and B isn't judged by A's rate.
        let only_b = report(vec![at(r"\\.\DISPLAY1", "B", true, 60.0)]);
        i.expectations.displays.pop();
        let r = check_expectations(&i.expectations, Some(&only_b), None);
        assert_eq!(r[0].outcome, Outcome::UnableToVerify);
        assert!(r[0].found.contains("isn't connected"));
        i.display.as_mut().unwrap().report = only_b.clone();
        let base = get(&evaluate(&good_input()), "display_refresh").verdict;
        assert_eq!(get(&evaluate(&i), "display_refresh").verdict, base, "Warden's own judgement");

        // Saved before 0.9.1: by number, only while the same monitor is on it.
        let old = |name: &str| Expectations {
            displays: vec![DisplayExpectation {
                friendly_name: Some(name.into()),
                ..disp_exp(r"\\.\DISPLAY1", None, Some(60.0))
            }],
            ..Default::default()
        };
        assert_eq!(check_expectations(&old("TestMon"), Some(&only_b), None)[0].outcome, Outcome::Met);
        assert_eq!(check_expectations(&old("Other"), Some(&only_b), None)[0].outcome, Outcome::UnableToVerify);
    }

    #[test]
    fn unset_expectations_change_nothing() {
        let base = evaluate(&good_input());
        let mut i = good_input();
        i.facts = Some(facts(ConfigState::Disabled, ConfigState::Enabled));
        // A display entry with nothing set is not an expectation either.
        i.expectations.displays.push(disp_exp(r"\\.\DISPLAY1", None, None));
        assert!(check_expectations(&i.expectations, Some(&report_with((1, 1), 60.0)), i.facts.as_ref()).is_empty());
        let r = evaluate(&i);
        assert_eq!(r.score, base.score);
        assert_eq!(r.coverage, base.coverage);
        for (a, b) in r.checks.iter().zip(&base.checks) {
            assert_eq!((a.id, a.verdict, &a.detail), (b.id, b.verdict, &b.detail));
        }
        assert_eq!(ChecklistSummary::of(&[]).text(), "No expectations set");
    }

    #[test]
    fn partial_expectations_only_judge_what_is_set() {
        let mut i = good_input();
        i.expectations.background_recording = Some(true); // the user records clips
        i.facts = Some(facts(ConfigState::Disabled, ConfigState::Enabled));
        let res = check_expectations(&i.expectations, None, i.facts.as_ref());
        assert_eq!(res.len(), 1);
        assert_eq!(res[0].outcome, Outcome::Met);
        let r = evaluate(&i);
        // DVR on is what the user expects: counted as fine, not as a problem.
        assert_eq!(get(&r, "game_dvr").verdict, Verdict::Optimized);
        assert!(get(&r, "game_dvr").detail.contains("as you expect"));
        // Game Mode has no expectation: Warden's own judgement (tweak status) stays.
        assert_eq!(get(&r, "game_mode").verdict, Verdict::Optimized);
        assert_eq!(get(&r, "game_mode").detail, "Game Mode is on");
    }

    #[test]
    fn flag_expectations() {
        let mut i = good_input();
        i.expectations.game_mode = Some(true);
        // Not run yet => not checked, never counted.
        let r = evaluate(&i);
        let c = get(&r, "game_mode");
        assert_eq!(c.verdict, Verdict::NotChecked);
        assert!(c.recommendation.as_deref().unwrap().contains("Run checklist"));
        assert!(r.provisional);

        i.facts = Some(facts(ConfigState::Disabled, ConfigState::Enabled));
        let r = evaluate(&i);
        let c = get(&r, "game_mode");
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert_eq!(c.detail, "Game Mode: expected on, found off");
        // Only a link, never an Apply.
        assert_eq!(c.action, Some(Action::OpenPage("performance")));

        i.facts = Some(facts(ConfigState::Enabled, ConfigState::Enabled));
        assert_eq!(get(&evaluate(&i), "game_mode").verdict, Verdict::Optimized);

        // Unknown state is never a mismatch.
        for s in [ConfigState::UnableToVerify, ConfigState::NotSupported, ConfigState::NotApplicable] {
            i.facts = Some(facts(s, ConfigState::Enabled));
            let r = evaluate(&i);
            assert_eq!(get(&r, "game_mode").verdict, Verdict::Unavailable, "{s:?}");
            assert!(get(&r, "game_mode").detail.contains("unable to verify"));
        }
    }

    #[test]
    fn expectation_mismatch_and_acknowledgement() {
        let mut i = good_input();
        i.expectations.background_recording = Some(false);
        i.expectations.power_plan = Some(HIGH.into());
        i.facts = Some(facts(ConfigState::Enabled, ConfigState::Enabled));
        // Recording on: the switch reads the same value, so it is offered.
        i.tweak_status.insert("game_dvr_off".into(), Status::NotApplied);
        let r = evaluate(&i);
        let dvr = get(&r, "game_dvr");
        assert_eq!(dvr.verdict, Verdict::NeedsAttention);
        assert_eq!(dvr.detail, "Background recording: expected off, found on");
        assert_eq!(dvr.action, Some(Action::ApplyTweak("game_dvr_off")), "leads to the switch that fixes it");
        assert!(dvr.acknowledgeable);
        let pp = get(&r, "power_plan");
        assert_eq!(pp.verdict, Verdict::NeedsAttention);
        assert_eq!(pp.detail, "Power plan: expected High performance, found Balanced");
        assert_eq!(pp.action, Some(Action::OpenPage("performance")));
        assert_eq!(r.score, Some(78));

        // "I use this intentionally" still works on top of expectations.
        i.acknowledged.insert("game_dvr".into());
        i.acknowledged.insert("power_plan".into());
        let r = evaluate(&i);
        assert_eq!(get(&r, "game_dvr").verdict, Verdict::Informational);
        assert_eq!(get(&r, "power_plan").verdict, Verdict::Informational);
        assert_eq!(r.score, Some(100), "acknowledged checks never penalize");

        // Acknowledging a met expectation changes nothing.
        i.expectations.power_plan = Some(BALANCED.to_uppercase());
        let r = evaluate(&i);
        assert_eq!(get(&r, "power_plan").verdict, Verdict::Optimized, "GUID compare is case-insensitive");
    }

    #[test]
    fn power_plan_expectation_edge_cases() {
        let mut e =
            Expectations { power_plan: Some("00000000-0000-0000-0000-000000000000".into()), ..Default::default() };
        let mut f = facts(ConfigState::Enabled, ConfigState::Enabled);
        let r = &check_expectations(&e, None, Some(&f))[0];
        assert_eq!(r.outcome, Outcome::Mismatch);
        assert!(r.expected.contains("no longer listed"), "{}", r.expected);
        f.power_plans = Err("powercfg failed".into());
        let r = &check_expectations(&e, None, Some(&f))[0];
        assert_eq!(r.outcome, Outcome::UnableToVerify);
        f.power_plans = Ok(vec![PowerPlan { guid: BALANCED.into(), name: None, active: false }]);
        assert_eq!(check_expectations(&e, None, Some(&f))[0].outcome, Outcome::UnableToVerify);
        assert_eq!(check_expectations(&e, None, None)[0].outcome, Outcome::NotChecked);
        e.power_plan = Some("  ".into());
        assert!(check_expectations(&e, None, Some(&f)).is_empty(), "blank = unset");
    }

    #[test]
    fn refresh_tolerance_is_documented_behaviour() {
        // Fractional NTSC-style rates match their rounded value.
        assert!(refresh_matches(60.0, 59.94));
        assert!(refresh_matches(59.94, 60.0));
        assert!(refresh_matches(120.0, 119.88));
        assert!(refresh_matches(144.0, 143.98));
        assert!(refresh_matches(60.0, 61.0), "1 Hz is the shared tolerance");
        // Real differences do not.
        assert!(!refresh_matches(60.0, 61.5));
        assert!(!refresh_matches(60.0, 75.0));
        assert!(!refresh_matches(144.0, 165.0));
        assert!(!refresh_matches(f64::NAN, 60.0));
        assert!(resolution_matches((2560, 1440), (2560, 1440)));
        assert!(resolution_matches((2560, 1440), (1440, 2560)), "rotated");
        assert!(!resolution_matches((2560, 1440), (1920, 1080)));
    }

    #[test]
    fn display_expectations() {
        let rep = report_with((1920, 1080), 59.94);
        let e = Expectations {
            displays: vec![
                disp_exp(r"\\.\display1", Some((2560, 1440)), Some(60.0)),
                disp_exp(r"\\.\DISPLAY2", Some((1920, 1080)), Some(144.0)),
            ],
            ..Default::default()
        };
        let res = check_expectations(&e, Some(&rep), None);
        assert_eq!(res.len(), 4);
        // Matched by device name, case-insensitively.
        assert_eq!(res[0].outcome, Outcome::Mismatch);
        assert_eq!(res[0].message(), "TestMon resolution: expected 2560 \u{00D7} 1440, found 1920 \u{00D7} 1080");
        assert_eq!(res[1].outcome, Outcome::Met, "59.94 Hz counts as 60 Hz");
        assert_eq!(res[1].page, "display");
        // Unknown (not connected) monitor: unable to verify, never a mismatch.
        assert!(res[2..].iter().all(|r| r.outcome == Outcome::UnableToVerify));
        assert!(res[2].found.contains("isn't connected"));
        assert_eq!(ChecklistSummary::of(&res).text(), "1 of 4 as expected · 1 different · 2 unable to verify");

        // Display not read yet => not checked.
        assert!(check_expectations(&e, None, None).iter().all(|r| r.outcome == Outcome::NotChecked));

        // Mismatched refresh rate says what was expected and found.
        let rep = report_with((2560, 1440), 60.0);
        let e = Expectations { displays: vec![disp_exp(r"\\.\DISPLAY1", None, Some(144.0))], ..Default::default() };
        let r = &check_expectations(&e, Some(&rep), None)[0];
        assert_eq!(r.message(), "TestMon refresh rate: expected 144 Hz, found 60 Hz");

        // Unreported values and invalid saved values: unable to verify.
        let mut rep2 = rep.clone();
        rep2.monitors[0].refresh_hz = None;
        rep2.monitors[0].resolution = None;
        let e2 =
            Expectations { displays: vec![disp_exp(r"\\.\DISPLAY1", Some((1, 1)), Some(144.0))], ..Default::default() };
        assert!(check_expectations(&e2, Some(&rep2), None).iter().all(|r| r.outcome == Outcome::UnableToVerify));
        let bad =
            Expectations { displays: vec![disp_exp(r"\\.\DISPLAY1", None, Some(f64::NAN))], ..Default::default() };
        assert_eq!(check_expectations(&bad, Some(&rep), None)[0].outcome, Outcome::UnableToVerify);
    }

    #[test]
    fn primary_refresh_expectation_drives_display_check() {
        let mut i = good_input();
        i.display = Some(DisplayInput::from_report(&report_with((2560, 1440), 60.0)));
        // The user deliberately runs 60 Hz: matches, counted as fine.
        i.expectations.displays = vec![disp_exp(r"\\.\DISPLAY1", None, Some(59.94))];
        let r = evaluate(&i);
        assert_eq!(get(&r, "display_refresh").verdict, Verdict::Optimized);
        assert_eq!(get(&r, "display_refresh").action, Some(Action::OpenPage("display")));
        // Expected 144: mismatch, acknowledgeable; acknowledging moves it to informational.
        i.expectations.displays = vec![disp_exp(r"\\.\DISPLAY1", None, Some(144.0))];
        let r = evaluate(&i);
        let c = get(&r, "display_refresh");
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert!(c.detail.contains("expected 144 Hz, found 60 Hz"), "{}", c.detail);
        assert!(c.acknowledgeable);
        i.acknowledged.insert("display_refresh".into());
        assert_eq!(get(&evaluate(&i), "display_refresh").verdict, Verdict::Informational);
    }

    /// A checklist read with this background recording value (the only
    /// value read for it: HistoricalCaptureEnabled), plus the switch's
    /// status for the same value, as the app gathers them.
    fn recording_input(v: Result<Option<u32>, String>, expected: Option<bool>) -> ReadinessInput {
        let raw = AuditRaw {
            fse: Err("x".into()),
            fso_apps_user: Err("x".into()),
            fso_apps_machine: Err("x".into()),
            directx: Err("x".into()),
            gpu_prefs: Err("x".into()),
            windows_build: Some(26100),
            game_mode: Ok(audit::GameModeValues::default()),
            background_recording: v.clone(),
            hags: Err("x".into()),
            power_plans: Ok(vec![]),
        };
        let mut i = good_input();
        let status = match &v {
            Ok(v) => crate::tweaks::background_recording_status(*v),
            Err(_) => Status::Unknown,
        };
        i.tweak_status.insert("game_dvr_off".into(), status);
        i.facts = Some(SessionFacts::from_raw(&raw));
        i.expectations.background_recording = expected;
        i
    }

    /// 0.8.0: the checklist read GameDVR_Enabled / AppCaptureEnabled, so with
    /// nothing stored it said "expected off, found on" while background
    /// recording was off and the switch read Applied.
    #[test]
    fn recording_off_with_nothing_stored_is_never_found_on() {
        for v in [None, Some(0)] {
            for expected in [None, Some(false)] {
                let r = evaluate(&recording_input(Ok(v), expected));
                let c = get(&r, "game_dvr");
                assert_eq!(c.verdict, Verdict::Optimized, "{v:?} {expected:?}: {}", c.detail);
                assert!(!c.detail.contains("found on"), "{}", c.detail);
            }
            let r = evaluate(&recording_input(Ok(v), Some(false)));
            assert_eq!(get(&r, "game_dvr").detail, "Background recording: off, as you expect");
        }
    }

    /// Whenever readiness flags background recording, the way to fix it is
    /// reachable: the switch is offered and the action is that switch, or
    /// (for an "on" expectation, which Warden can't set) Windows' setting is
    /// named. Never an action towards a switch that is already on.
    #[test]
    fn the_switch_is_offered_whenever_readiness_flags_recording() {
        let values = [Ok(None), Ok(Some(0)), Ok(Some(1)), Ok(Some(2)), Err("denied".to_string())];
        for v in values {
            for expected in [None, Some(false), Some(true)] {
                let i = recording_input(v.clone(), expected);
                let status = i.tweak_status["game_dvr_off"];
                let c = get(&evaluate(&i), "game_dvr").clone();
                let case = format!("{v:?} {expected:?}: {:?} {}", c.verdict, c.detail);
                if let Some(Action::ApplyTweak(id)) = c.action {
                    assert_eq!(id, "game_dvr_off", "{case}");
                    assert_eq!(status, Status::NotApplied, "{case}: Apply only while the switch is offered");
                }
                match (&v, expected) {
                    (Ok(Some(1)), Some(true)) => assert_eq!(c.verdict, Verdict::Optimized, "{case}"),
                    (Ok(Some(1)), _) => {
                        assert_eq!(c.verdict, Verdict::NeedsAttention, "{case}");
                        assert_eq!(c.action, Some(Action::ApplyTweak("game_dvr_off")), "{case}");
                    }
                    (Ok(None | Some(0)), Some(true)) => {
                        assert_eq!(c.verdict, Verdict::NeedsAttention, "{case}");
                        assert_eq!(c.action, None, "{case}: Warden doesn't turn recording on");
                        assert!(c.recommendation.as_deref().unwrap().contains("Settings > Gaming > Captures"));
                    }
                    (Ok(None | Some(0)), _) => assert_eq!(c.verdict, Verdict::Optimized, "{case}"),
                    // Unknown value or failed read: unable to verify, nothing recommended.
                    _ => {
                        assert_eq!(c.verdict, Verdict::Unavailable, "{case}");
                        assert_eq!((c.action.clone(), c.recommendation.clone()), (None, None), "{case}");
                        assert_eq!(status, Status::Unknown, "{case}: never offered");
                    }
                }
            }
        }
    }

    /// A backup from Warden 0.7 judges the switch by the values 0.7 wrote; if
    /// it reads Applied while recording is on, readiness names Windows'
    /// setting instead of sending the user to a switch that is already on.
    #[test]
    fn a_switch_that_is_already_on_is_never_the_action() {
        let mut i = recording_input(Ok(Some(1)), Some(false));
        i.tweak_status.insert("game_dvr_off".into(), Status::Applied);
        let c = get(&evaluate(&i), "game_dvr").clone();
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert_eq!(c.action, None);
        assert!(c.recommendation.unwrap().contains("Record what happened"));
    }

    #[test]
    fn facts_from_audit_raw() {
        let raw = AuditRaw {
            fse: Err("x".into()),
            fso_apps_user: Err("x".into()),
            fso_apps_machine: Err("x".into()),
            directx: Err("x".into()),
            gpu_prefs: Err("x".into()),
            windows_build: Some(26100),
            game_mode: Ok(audit::GameModeValues { auto_game_mode: Some(0), allow_auto_game_mode: None }),
            background_recording: Err("denied".into()),
            hags: Err("x".into()),
            power_plans: Ok(vec![]),
        };
        let f = SessionFacts::from_raw(&raw);
        assert_eq!(f.game_mode, ConfigState::Disabled);
        assert_eq!(f.background_recording, ConfigState::UnableToVerify, "a failed read is never 'off'");
        assert_eq!(f.power_plans, Ok(vec![]));
    }

    #[test]
    fn ping_not_running_is_not_measured() {
        let mut i = good_input();
        // Stale samples from before the monitor stopped are ignored.
        i.ping_running = false;
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!(c.verdict, Verdict::NotChecked);
        assert_eq!(c.detail, NETWORK_NOT_MEASURED);
        assert_eq!(c.detail, "Network stability: not measured right now");
        assert!(!c.detail.contains("ms"));
        // Running but no samples yet: same wording.
        i.ping_running = true;
        i.ping = None;
        assert_eq!(get(&evaluate(&i), "network_stability").detail, NETWORK_NOT_MEASURED);
        i.ping = Some(PingStats::default());
        assert_eq!(get(&evaluate(&i), "network_stability").detail, NETWORK_NOT_MEASURED);
    }

    #[test]
    fn live_ping_turned_off_is_left_out_of_the_score() {
        let mut i = good_input();
        i.ping_off = true;
        i.ping_running = false; // stale samples stay ignored
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!((c.verdict, c.detail.as_str()), (Verdict::Informational, NETWORK_PING_OFF));
        assert!(c.recommendation.as_deref().unwrap().contains("Press Start"));
        assert_eq!((r.score_text().as_str(), r.provisional, r.coverage), ("100", false, (7, 7)));

        // Started: measured and scored again, from the first moment.
        i.ping_off = false;
        i.ping_running = true;
        i.ping = None;
        let r = evaluate(&i);
        assert_eq!(get(&r, "network_stability").verdict, Verdict::NotChecked);
        assert!(r.provisional && r.coverage == (7, 8));
        i.ping = good_input().ping;
        let r = evaluate(&i);
        assert_eq!(get(&r, "network_stability").verdict, Verdict::Optimized);
        assert_eq!((r.score, r.coverage), (Some(100), (8, 8)));
    }

    fn get<'a>(r: &'a Report, id: &str) -> &'a Check {
        r.checks.iter().find(|c| c.id == id).unwrap()
    }

    #[test]
    fn all_good_is_100() {
        let r = evaluate(&good_input());
        assert_eq!(r.score, Some(100));
        assert!(!r.provisional);
        assert_eq!(r.score_text(), "100");
        // display_hdr_vrr is always informational; so is the power plan off dual-CCD X3D.
        assert!(
            r.checks
                .iter()
                .all(|c| c.verdict == Verdict::Optimized || matches!(c.id, "display_hdr_vrr" | "power_plan")),
            "{:#?}",
            r.checks
        );
        let ids: Vec<_> = r.checks.iter().map(|c| c.id).collect();
        assert_eq!(
            ids,
            [
                "display_refresh",
                "game_mode",
                "game_dvr",
                "power_plan",
                "display_hdr_vrr",
                "memory",
                "startup",
                "network_stability",
                "dns",
                "notifications"
            ]
        );
        assert_eq!(r.coverage, (8, 8));
        assert_eq!(r.coverage_text(), "Based on 8 of 8 checks");
    }

    #[test]
    fn attention_and_acknowledgements() {
        let mut i = good_input();
        i.tweak_status.insert("game_dvr_off".into(), Status::NotApplied);
        i.tweak_status.insert("power_plan".into(), Status::NotApplied);
        let r = evaluate(&i);
        assert_eq!(get(&r, "game_dvr").verdict, Verdict::NeedsAttention);
        assert_eq!(get(&r, "game_dvr").action, Some(Action::ApplyTweak("game_dvr_off")));
        // The power plan is shown but not scored, so there is nothing to acknowledge.
        assert_eq!(get(&r, "power_plan").verdict, Verdict::Informational);
        assert!(!get(&r, "power_plan").acknowledgeable);
        // 7 optimized of 8 judged.
        assert_eq!(r.score, Some(88));

        // Existing persisted ids keep working.
        i.acknowledged.insert("game_dvr".into());
        i.acknowledged.insert("power_plan".into());
        let r = evaluate(&i);
        assert_eq!(get(&r, "game_dvr").verdict, Verdict::Informational);
        assert_eq!(get(&r, "game_dvr").detail, "You use background recording intentionally");
        assert_eq!(get(&r, "power_plan").verdict, Verdict::Informational);
        assert!(get(&r, "power_plan").action.is_none());
        assert_eq!(r.score, Some(100), "acknowledged checks never penalize");
        assert_eq!(r.coverage, (7, 7));

        // Acknowledging an already-optimized check changes nothing.
        let mut g = good_input();
        g.acknowledged.insert("game_dvr".into());
        assert_eq!(get(&evaluate(&g), "game_dvr").verdict, Verdict::Optimized);
    }

    #[test]
    fn game_mode_states() {
        let mut i = good_input();
        i.tweak_status.insert("game_mode".into(), Status::NotApplied);
        let r = evaluate(&i);
        assert_eq!(get(&r, "game_mode").verdict, Verdict::NeedsAttention);
        assert_eq!(get(&r, "game_mode").action, Some(Action::ApplyTweak("game_mode")));
        i.tweak_status.insert("game_mode".into(), Status::Partial);
        assert_eq!(get(&evaluate(&i), "game_mode").verdict, Verdict::NeedsAttention);
    }

    #[test]
    fn unavailable_tweak_read() {
        let mut i = good_input();
        i.tweak_status.insert("game_mode".into(), Status::Unknown);
        let r = evaluate(&i);
        assert_eq!(get(&r, "game_mode").verdict, Verdict::Unavailable);
        assert!(r.provisional);
        assert_eq!(r.coverage, (7, 8));
        i.tweak_status.remove("game_mode");
        assert_eq!(get(&evaluate(&i), "game_mode").verdict, Verdict::Unavailable);
    }

    #[test]
    fn not_checked_before_tweaks_load() {
        let mut i = good_input();
        i.tweaks_loaded = false;
        let r = evaluate(&i);
        for id in ["game_mode", "game_dvr"] {
            assert_eq!(get(&r, id).verdict, Verdict::NotChecked, "{id}");
            assert!(get(&r, id).action.is_none());
        }
        assert_eq!(get(&r, "power_plan").verdict, Verdict::Informational, "never scored off dual-CCD X3D");
        assert!(r.provisional);
        assert_eq!(r.coverage, (6, 8));
    }

    #[test]
    fn system_reads_not_checked_vs_unavailable() {
        let mut i = good_input();
        i.memory = None;
        i.enabled_startup_count = None;
        i.notifications_enabled = None;
        i.system_loaded = false;
        let r = evaluate(&i);
        for id in ["memory", "startup", "notifications"] {
            assert_eq!(get(&r, id).verdict, Verdict::NotChecked, "{id}");
        }
        i.system_loaded = true;
        let r = evaluate(&i);
        for id in ["memory", "startup", "notifications"] {
            assert_eq!(get(&r, id).verdict, Verdict::Unavailable, "{id}");
        }
    }

    #[test]
    fn provisional_never_shows_clean_100() {
        // Everything verified is optimized, but some checks are not verified yet.
        let mut i = good_input();
        i.ping = None;
        i.display = None;
        let r = evaluate(&i);
        // 6 of 8 required checks passed; the 2 unverified ones earn nothing.
        assert_eq!(r.score, Some(75));
        assert!(r.provisional);
        assert_ne!(r.score_text(), "100");
        assert!(r.score_text().contains("provisional"));
        assert_eq!(r.coverage, (6, 8));
        // Unverified checks never count as optimized.
        assert!(r.checks.iter().filter(|c| c.verdict.is_unverified()).all(|c| c.verdict != Verdict::Optimized));
    }

    #[test]
    fn score_none_with_fewer_than_three_verified() {
        let r = evaluate(&ReadinessInput::default());
        assert_eq!(r.score, None);
        assert!(r.provisional);
        assert_eq!(r.score_text(), "Not enough verified data yet");
        assert!(r.checks.iter().all(|c| !c.verdict.is_verified()));

        let mut i = ReadinessInput { tweaks_loaded: true, ..Default::default() };
        i.tweak_status.insert("game_mode".into(), Status::Applied);
        i.tweak_status.insert("game_dvr_off".into(), Status::Applied);
        let r = evaluate(&i);
        assert_eq!(r.coverage.0, 2);
        assert_eq!(r.score, None, "two verified checks are not enough");
        i.memory = Some((16 << 30, 8 << 30));
        let r = evaluate(&i);
        assert_eq!(r.coverage.0, 3);
        // Scored now, but the unread checks keep it well below 100.
        assert!(r.score.is_some_and(|v| v < 100));
        assert!(r.provisional);
    }

    // --- Scoring integrity: 100 only when every required check finished and passed.

    fn ping(count: usize) -> Option<PingStats> {
        Some(PingStats { avg: 12.0, jitter: 1.0, loss_pct: 0.0, count, ..Default::default() })
    }

    #[test]
    fn all_required_checks_passing_scores_100() {
        let r = evaluate(&good_input());
        assert_eq!(r.score, Some(100));
        assert!(!r.provisional);
        assert_eq!(r.coverage.0, r.coverage.1);
        assert!(r.checks.iter().all(|c| !c.verdict.is_unverified()));
    }

    fn cpu(model: &str, cores: u32, ccds: u32) -> Option<CpuFacts> {
        Some(CpuFacts {
            vendor: crate::hw::CpuVendor::Amd,
            model: model.into(),
            cores: Some(cores),
            threads: Some(cores * 2),
            x3d: model.contains("X3D"),
            ccds: Some(ccds),
            hybrid: Some(false),
        })
    }

    fn find<'a>(r: &'a Report, id: &str) -> Option<&'a Check> {
        r.checks.iter().find(|c| c.id == id)
    }

    #[test]
    fn dual_ccd_x3d_reverses_the_power_plan_advice() {
        // High-performance plan active: needs attention, pointing at Balanced.
        let mut i = good_input();
        i.cpu = cpu("AMD Ryzen 9 9950X3D 16-Core Processor", 16, 2);
        i.vcache_driver = Some(ServiceState::Running);
        i.plan = Some(Ok(plan(HIGH, Some(100))));
        let r = evaluate(&i);
        let p = find(&r, "power_plan").unwrap();
        assert_eq!(p.verdict, Verdict::NeedsAttention);
        assert!(p.recommendation.as_deref().unwrap().contains("Ryzen 9 9950X3D"));
        assert!(p.recommendation.as_deref().unwrap().contains("Balanced"));
        assert!(p.recommendation.as_deref().unwrap().contains("Revert"), "Warden's plan: Revert hint");
        assert_eq!(p.action, Some(Action::OpenPage("performance")));
        // Balanced with core parking allowed: AMD's recommended setup.
        i.tweak_status.insert("power_plan".into(), Status::NotApplied);
        i.plan = Some(Ok(plan(BALANCED, Some(10))));
        let r = evaluate(&i);
        assert_eq!(find(&r, "power_plan").unwrap().verdict, Verdict::Optimized);
        assert_eq!(r.score, Some(100));
    }

    fn plan(guid: &str, min_cores: Option<u32>) -> crate::probe::gaming::PlanReading {
        crate::probe::gaming::PlanReading { guid: guid.into(), name: Some("Plan".into()), min_cores_ac: min_cores }
    }

    /// Overview agrees with the Diagnostics V-Cache audit: Balanced with core
    /// parking allowed, read from the plan, never inferred from the plan type.
    #[test]
    fn dual_ccd_x3d_power_check_agrees_with_the_vcache_audit() {
        let mut i = good_input();
        i.cpu = cpu("AMD Ryzen 9 9950X3D 16-Core Processor", 16, 2);
        i.vcache_driver = Some(ServiceState::Running);
        // The power_plan tweak reads "not applied" (minimum state under 100%)
        // whatever the core-parking value is: it must not decide this check.
        i.tweak_status.insert("power_plan".into(), Status::NotApplied);
        let verdict = |i: &ReadinessInput| find(&evaluate(i), "power_plan").unwrap().clone();
        // Balanced, but an "unpark" tool set min cores to 100%: core parking off.
        i.plan = Some(Ok(plan(BALANCED, Some(100))));
        let c = verdict(&i);
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert!(c.detail.contains("Core parking is off"), "{}", c.detail);
        assert!(!c.recommendation.as_deref().unwrap().contains("Revert"), "not Warden's plan");
        // A custom plan with parking allowed: not Balanced, as the audit flags.
        i.plan = Some(Ok(plan("11111111-2222-3333-4444-555555555555", Some(10))));
        let c = verdict(&i);
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert!(c.detail.contains("not Windows' Balanced plan"));
        // Core parking unreadable, or the plan unreadable: unable to verify.
        i.plan = Some(Ok(plan(BALANCED, None)));
        let c = verdict(&i);
        assert_eq!(c.verdict, Verdict::Unavailable);
        assert!(c.detail.contains("unable to verify"));
        i.plan = Some(Err("denied".into()));
        let c = verdict(&i);
        assert_eq!(c.verdict, Verdict::Unavailable);
        assert!(c.detail.contains("Unable to verify"));
        // Not read yet.
        i.plan = None;
        assert_eq!(verdict(&i).verdict, Verdict::NotChecked);
    }

    #[test]
    fn other_cpus_show_the_power_plan_without_scoring_it() {
        // power_plan is Experimental: no measured game gain, and AMD and Intel
        // tune for Balanced. Either plan is shown, never scored or recommended.
        for cpu in [None, cpu("AMD Ryzen 7 9800X3D", 8, 1), cpu("Intel(R) Core(TM) Ultra 9 285K", 24, 1)] {
            for (status, detail) in [
                (Status::NotApplied, "Warden's high-performance plan is off. That's fine: it's optional (not scored)"),
                (Status::Applied, "A high-performance plan is active (not scored)"),
                (Status::Unknown, "Couldn't read the current setting (not scored)"),
                // Modern Standby: Windows allows Balanced-based plans only.
                (Status::Unsupported, "A high-performance plan doesn't suit this PC (not scored)"),
            ] {
                let mut i = good_input();
                i.cpu = cpu.clone();
                i.tweak_status.insert("power_plan".into(), status);
                let r = evaluate(&i);
                let p = find(&r, "power_plan").unwrap();
                assert_eq!((p.verdict, p.detail.as_str()), (Verdict::Informational, detail));
                assert!(p.recommendation.is_none() && p.action.is_none() && !p.acknowledgeable);
                assert_eq!(r.score, Some(100), "never lowers the score");
                assert!(find(&r, "x3d_driver").is_none(), "driver check only on dual-CCD X3D");
            }
        }
        // A power-plan expectation the user set still decides the check.
        let mut i = good_input();
        i.expectations.power_plan = Some(BALANCED.into());
        i.facts = Some(facts(ConfigState::Enabled, ConfigState::Disabled));
        assert_eq!(find(&evaluate(&i), "power_plan").unwrap().verdict, Verdict::Optimized);
    }

    #[test]
    fn vcache_driver_check_on_dual_ccd_x3d() {
        let mut i = good_input();
        i.tweak_status.insert("power_plan".into(), Status::NotApplied);
        i.cpu = cpu("AMD Ryzen 9 9950X3D 16-Core Processor", 16, 2);
        i.vcache_driver = Some(ServiceState::Running);
        assert_eq!(find(&evaluate(&i), "x3d_driver").unwrap().verdict, Verdict::Optimized);
        // Running, but without Game Bar it can't recognise games (Diagnostics says the same).
        i.game_bar_missing = true;
        let r = evaluate(&i);
        let d = find(&r, "x3d_driver").unwrap();
        assert_eq!(d.verdict, Verdict::NeedsAttention);
        assert!(d.recommendation.as_deref().unwrap().contains("Game Bar"));
        i.game_bar_missing = false;
        // Installed but stopped (the BIOS setting, or a pending restart): never a pass.
        i.vcache_driver = Some(ServiceState::NotRunning("Stopped".into()));
        let r = evaluate(&i);
        let d = find(&r, "x3d_driver").unwrap();
        assert_eq!(d.verdict, Verdict::NeedsAttention);
        assert!(d.detail.contains("not running"), "{}", d.detail);
        assert_eq!(d.recommendation.as_deref(), Some(VCACHE_NOT_RUNNING_FIX));
        assert!(r.score.unwrap() < 100);
        i.cpu = cpu("AMD Ryzen 9 9950X3D 16-Core Processor", 16, 2);
        i.vcache_driver = Some(ServiceState::NotInstalled);
        let r = evaluate(&i);
        let d = find(&r, "x3d_driver").unwrap();
        assert_eq!(d.verdict, Verdict::NeedsAttention);
        assert!(d.recommendation.as_deref().unwrap().contains("chipset driver"));
        assert!(r.score.unwrap() < 100);
        i.cpu = cpu("AMD Ryzen 9 9950X3D 16-Core Processor", 16, 2);
        i.vcache_driver = None;
        let r = evaluate(&i);
        assert_eq!(find(&r, "x3d_driver").unwrap().verdict, Verdict::Unavailable);
        assert!(r.score.unwrap() < 100, "unable to verify is never a pass");
    }

    #[test]
    fn a_low_refresh_rate_comes_first_and_isnt_a_fault_on_battery() {
        let mut i = good_input();
        i.display = Some(display_input(Some(Level::NeedsAttention)));
        let r = evaluate(&i);
        assert_eq!((r.checks[0].id, r.checks[0].verdict), ("display_refresh", Verdict::NeedsAttention));
        i.on_battery = true;
        let r = evaluate(&i);
        assert_eq!(r.checks[0].verdict, Verdict::Informational);
        assert!(r.checks[0].detail.contains("plugged in"), "{}", r.checks[0].detail);
    }

    #[test]
    fn power_plan_waits_for_the_processor_read() {
        let mut i = good_input();
        i.cpu_loading = true;
        let r = evaluate(&i);
        assert_eq!(find(&r, "power_plan").unwrap().verdict, Verdict::NotChecked);
        assert!(r.score.unwrap() < 100);
    }

    #[test]
    fn short_cpu_names() {
        assert_eq!(short_cpu("AMD Ryzen 9 7950X3D 16-Core Processor"), "Ryzen 9 7950X3D");
        assert_eq!(short_cpu("Something Else"), "Something Else");
    }

    #[test]
    fn one_unverified_required_check_prevents_100() {
        for setup in [
            |i: &mut ReadinessInput| i.display = None,       // not checked
            |i: &mut ReadinessInput| i.memory = None,        // unable to verify
            |i: &mut ReadinessInput| i.ping_running = false, // stale samples ignored
            |i: &mut ReadinessInput| i.ping = None,          // never measured
        ] {
            let mut i = good_input();
            setup(&mut i);
            let r = evaluate(&i);
            assert!(r.provisional);
            let v = r.score.expect("enough checks finished to score");
            assert!(v < 100, "an unverified required check must not allow 100 (got {v})");
            assert_ne!(r.score_text(), "100");
        }
    }

    #[test]
    fn running_check_is_running_not_passed() {
        let mut i = good_input();
        i.ping = ping(3);
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!(c.verdict, Verdict::Running);
        assert_eq!(c.progress, Some((3, MIN_PING_SAMPLES)));
        assert!(c.detail.contains("3 of 20"));
        assert!(r.provisional);
        assert!(r.score.is_some_and(|v| v < 100));
        assert_eq!(r.unverified_text(), "1 running");
    }

    #[test]
    fn failing_required_check_lowers_score() {
        let mut i = good_input();
        i.ping = Some(PingStats { avg: 12.0, jitter: 1.0, loss_pct: 5.0, count: 60, ..Default::default() });
        let r = evaluate(&i);
        assert_eq!(get(&r, "network_stability").verdict, Verdict::NeedsAttention);
        assert!(!r.provisional, "a finished failure is verified, not provisional");
        let (_, required) = r.coverage;
        let expected = (100.0 * (required - 1) as f64 / required as f64).round() as u8;
        assert_eq!(r.score, Some(expected));
    }

    #[test]
    fn unsupported_check_is_left_out_not_failed() {
        let mut i = good_input();
        i.tweak_status.insert("game_dvr_off".into(), Status::Unsupported);
        let r = evaluate(&i);
        let c = get(&r, "game_dvr");
        assert_eq!(c.verdict, Verdict::NotApplicable);
        assert!(c.action.is_none());
        let full = evaluate(&good_input());
        assert_eq!(r.coverage.1, full.coverage.1 - 1, "left out of the total");
        assert_eq!(r.score, Some(100));
        assert!(!r.provisional);
    }

    #[test]
    fn informational_checks_never_penalize() {
        let mut i = good_input();
        i.notifications_enabled = Some(true); // informational
        i.dns_bench = None; // DNS not benchmarked: informational
        let r = evaluate(&i);
        assert_eq!(get(&r, "notifications").verdict, Verdict::Informational);
        assert_eq!(get(&r, "dns").verdict, Verdict::Informational);
        assert_eq!(r.score, Some(100));
        assert!(!r.provisional);
    }

    #[test]
    fn transition_from_running_to_verified() {
        let mut i = good_input();
        let mut last = None;
        for n in [0usize, 1, 10, 19] {
            i.ping = ping(n);
            let r = evaluate(&i);
            assert!(r.provisional, "{n} samples");
            assert!(r.score.is_some_and(|v| v < 100), "{n} samples");
            last = r.score;
        }
        i.ping = ping(MIN_PING_SAMPLES);
        let r = evaluate(&i);
        assert_eq!(get(&r, "network_stability").verdict, Verdict::Optimized);
        assert_eq!(r.score, Some(100));
        assert!(!r.provisional);
        assert!(last < r.score);
        // Deterministic: the same input always gives the same result.
        let again = evaluate(&i);
        assert_eq!((again.score, again.coverage, again.provisional), (r.score, r.coverage, r.provisional));
    }

    #[test]
    fn dns_benchmark_in_progress_is_running() {
        let mut i = good_input();
        i.dns_bench = None;
        i.dns_progress = Some((3, 8));
        let r = evaluate(&i);
        let c = get(&r, "dns");
        assert_eq!(c.verdict, Verdict::Running);
        assert_eq!(c.progress, Some((3, 8)));
        assert!(r.provisional);
        assert!(r.score.is_some_and(|v| v < 100));
        i.dns_progress = None;
        i.dns_bench = Some(("Cloudflare".into(), 20.0, Some(22.0)));
        let r = evaluate(&i);
        assert_eq!(get(&r, "dns").verdict, Verdict::Optimized);
        assert_eq!(r.score, Some(100));
    }

    #[test]
    fn rounding_never_produces_a_false_100() {
        let mut checks: Vec<Check> = (0..250).map(|_| check("ok", "Ok", Verdict::Optimized, "", "")).collect();
        checks.push(check("x", "X", Verdict::Running, "", ""));
        let r = score(checks);
        assert_eq!(r.score, Some(99));
    }

    #[test]
    fn not_applicable_and_informational_do_not_count() {
        let mut r = evaluate(&good_input());
        let before = r.coverage;
        r.checks.push(check("x", "X", Verdict::NotApplicable, "", ""));
        r.checks.push(check("y", "Y", Verdict::Informational, "", ""));
        let rescored = score(r.checks);
        assert_eq!(rescored.coverage, before);
        assert_eq!(rescored.score, Some(100));
        assert!(!rescored.provisional);
    }

    #[test]
    fn display_mapping() {
        let mut i = good_input();
        let cases = [
            (Some(Level::Optimal), Verdict::Optimized),
            (Some(Level::NeedsAttention), Verdict::NeedsAttention),
            (Some(Level::Informational), Verdict::Informational),
            (Some(Level::Unavailable), Verdict::Unavailable),
        ];
        for (level, want) in cases {
            i.display = Some(display_input(level));
            let r = evaluate(&i);
            let c = get(&r, "display_refresh");
            assert_eq!(c.verdict, want, "{level:?}");
            assert_eq!(c.action, Some(Action::OpenPage("display")));
            assert_eq!(get(&r, "display_hdr_vrr").verdict, Verdict::Informational);
        }

        // NeedsAttention: recommendation from the finding, acknowledgeable.
        i.display = Some(display_input(Some(Level::NeedsAttention)));
        let r = evaluate(&i);
        let c = get(&r, "display_refresh");
        assert!(c.acknowledgeable);
        assert!(c.recommendation.as_deref().unwrap().contains("Advanced display"));
        i.acknowledged.insert("display_refresh".into());
        let r = evaluate(&i);
        assert_eq!(get(&r, "display_refresh").verdict, Verdict::Informational);
        assert_eq!(r.score, Some(100));

        // Not read yet => NotChecked; HDR/VRR stays informational.
        i.display = None;
        let r = evaluate(&i);
        assert_eq!(get(&r, "display_refresh").verdict, Verdict::NotChecked);
        assert_eq!(get(&r, "display_hdr_vrr").verdict, Verdict::Informational);

        // No monitors => Unavailable; no finding => informational current rate.
        i.display = Some(DisplayInput::default());
        assert_eq!(get(&evaluate(&i), "display_refresh").verdict, Verdict::Unavailable);
        i.display = Some(display_input(None));
        let r = evaluate(&i);
        assert_eq!(get(&r, "display_refresh").verdict, Verdict::Informational);
        assert!(get(&r, "display_refresh").detail.contains("144 Hz"));
        let hv = &get(&r, "display_hdr_vrr").detail;
        assert!(hv.contains("HDR off") && hv.contains("variable refresh on"), "{hv}");

        // Finding for a non-primary monitor is ignored.
        let mut d = display_input(Some(Level::NeedsAttention));
        d.findings[0].monitor = Some(1);
        i.display = Some(d);
        assert_eq!(get(&evaluate(&i), "display_refresh").verdict, Verdict::Informational);
    }

    #[test]
    fn insufficient_ping_samples() {
        let mut i = good_input();
        i.ping = Some(PingStats { count: 19, loss_pct: 50.0, jitter: 40.0, ..Default::default() });
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!(c.verdict, Verdict::Running);
        assert_eq!(c.progress, Some((19, MIN_PING_SAMPLES)));
        assert!(c.detail.contains("1.1.1.1"));

        i.ping = Some(PingStats { count: 20, loss_pct: 10.0, jitter: 1.0, ..Default::default() });
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!(c.verdict, Verdict::NeedsAttention);
        assert!(c.detail.contains("1.1.1.1") && c.detail.contains("not a game-server"));

        i.ping = Some(PingStats { count: 40, loss_pct: 0.0, jitter: 6.0, ..Default::default() });
        assert_eq!(get(&evaluate(&i), "network_stability").verdict, Verdict::NeedsAttention);
    }

    #[test]
    fn blocked_ping_is_not_a_bad_connection_and_one_lost_ping_is_not_a_failure() {
        let mut i = good_input();
        // Nothing answered: not judged, and never a pass.
        i.ping = Some(PingStats { count: 60, loss_pct: 100.0, ..Default::default() });
        let r = evaluate(&i);
        let c = get(&r, "network_stability");
        assert_eq!(c.verdict, Verdict::Unavailable);
        assert!(c.detail.contains("may block ping") && !c.detail.contains("0 ms"), "{}", c.detail);
        assert!(r.score.unwrap() < 100);
        // One lost of 20 is 5%, two are 10%.
        i.ping = Some(PingStats { avg: 12.0, jitter: 1.0, count: 20, loss_pct: 5.0, ..Default::default() });
        assert_eq!(get(&evaluate(&i), "network_stability").verdict, Verdict::Optimized);
        i.ping = Some(PingStats { avg: 12.0, jitter: 1.0, count: 20, loss_pct: 10.0, ..Default::default() });
        assert_eq!(get(&evaluate(&i), "network_stability").verdict, Verdict::NeedsAttention);
    }

    #[test]
    fn memory_startup_dns_notifications() {
        let mut i = good_input();
        i.memory = Some((100, 10));
        i.enabled_startup_count = Some(16);
        i.dns_bench = Some(("Cloudflare".into(), 20.0, Some(40.0)));
        i.notifications_enabled = Some(true);
        let r = evaluate(&i);
        assert_eq!(get(&r, "memory").verdict, Verdict::NeedsAttention);
        assert_eq!(get(&r, "startup").verdict, Verdict::NeedsAttention);
        assert_eq!(get(&r, "startup").action, Some(Action::OpenPage("system")));
        assert_eq!(get(&r, "dns").verdict, Verdict::NeedsAttention);
        assert_eq!(get(&r, "notifications").verdict, Verdict::Informational);
        assert!(get(&r, "notifications").recommendation.is_some());

        i.dns_replaced = Some("Your router answers DNS now.".into());
        let advice = get(&evaluate(&i), "dns").recommendation.clone().unwrap();
        assert!(advice.contains("Cloudflare") && advice.ends_with("Your router answers DNS now."), "{advice}");
        // DNS: 30% worse but only 6 ms => fine; 12 ms but only 20% worse => fine.
        i.dns_bench = Some(("Cloudflare".into(), 20.0, Some(26.0)));
        assert_eq!(get(&evaluate(&i), "dns").verdict, Verdict::Optimized);
        i.dns_bench = Some(("Cloudflare".into(), 60.0, Some(72.0)));
        assert_eq!(get(&evaluate(&i), "dns").verdict, Verdict::Optimized);
        i.dns_bench = None;
        let r = evaluate(&i);
        assert_eq!(get(&r, "dns").verdict, Verdict::Informational);
        assert!(get(&r, "dns").recommendation.as_deref().unwrap().contains("DNS benchmark"));
    }

    #[test]
    fn explanations_do_not_promise_fps() {
        for c in evaluate(&good_input()).checks {
            let e = c.explanation.to_lowercase();
            assert!(!e.contains("more fps") && !e.contains("boost fps") && !e.contains("increase fps"), "{}", c.id);
        }
    }
}
