//! Gaming setup findings (0.8 diagnostics). Pure rules over
//! `probe::gaming::GamingReadings` and the hardware facts, so every decision
//! (including the "couldn't read it" paths) is tested with fixtures.
//!
//! All of these only read and explain. Where a fix exists, the finding says
//! where Windows keeps the setting; background recording also offers its
//! Tweaks switch (applied only after the usual confirmation).
//!
//! Research: Warden 0.8 research, gaming-and-wording.md Part 2 (C1, C4, C5,
//! C6, C9, C10, C12, C14). Summary of what was built and what wasn't:
//! docs/design/v0.8-diagnostics.md.

use super::{Area, Confidence, Finding, Fix, Origin, Severity, READ_DIRECTLY};
use crate::audit::{self, ConfigState};
use crate::hw::{CpuFacts, HwFacts};
use crate::probe::gaming::{
    CacheDir, DefenderPrefs, GamingReadings, PlanReading, PowerMode, ServiceState, BALANCED_PLAN,
};

const REGISTRY: &str = "Read directly from the registry.";
const REPORTED: &str = "Reported by Windows.";
/// Windows 11's first build (the Power mode slider on desktops).
const WINDOWS_11_BUILD: u32 = 22000;
/// Windows 11 24H2: the first build line with Intel's Core Ultra 200S power package.
const BUILD_24H2: u32 = 26100;

fn base(key: &str, area: Area, title: impl Into<String>, severity: Severity) -> Finding {
    let mut f = super::hardware::base_finding(key, area, title, severity);
    f.origin = Origin::GamingSetup;
    f.key = format!("game:{key}");
    f
}

fn unreadable(key: &str, area: Area, title: &str, what: &str, err: &str) -> Finding {
    let mut f = base(key, area, title, Severity::UnableToVerify);
    f.found = format!("Warden couldn't read {what}, so it can't say whether it's fine.");
    f.evidence = vec![err.to_string()];
    f.why = "A reading that fails is shown as unknown rather than healthy.".into();
    f
}

/// All gaming setup findings.
pub(crate) fn evaluate(g: &GamingReadings, facts: &HwFacts) -> Vec<Finding> {
    let mut out = Vec::new();
    if let Some(cpu) = facts.cpu.as_ref().filter(|c| c.dual_ccd_x3d()) {
        out.push(x3d_audit(g, cpu, facts.windows_build));
    }
    out.extend(background_recording(&g.historical_capture));
    let on_battery = facts.power.on_ac == Some(false);
    out.extend(power_mode(&g.power_mode, &g.plan, facts.windows_build, on_battery));
    out.extend(battery_saver(&facts.power));
    out.extend(memory_integrity(&g.ps.memory_integrity));
    if let Some(cpu) = &facts.cpu {
        out.extend(arrow_lake(cpu, facts.windows_build));
    }
    out.extend(defender_scans(&g.ps.defender));
    out.extend(antivirus_off(&g.ps.defender));
    out.extend(store_missing(&g.ps.store_package));
    out.extend(gaming_services(&g.ps.gaming_services_package, &g.ps.gaming_services));
    out.extend(indexer_backoff(&g.indexer_backoff_policy));
    out.extend(memory_compression(&g.ps.mem_compression));
    out.extend(shader_caches(&g.shader_caches));
    out
}

// ---------------------------------------------------------------------------
// C1. Dual-CCD X3D health audit
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Item {
    Problem,
    /// Not AMD's recommended setup, but not a confirmed failure.
    Check,
    /// Before Note: with something unread, "everything is in place" can't be said.
    Unknown,
    /// Worth knowing; not judged.
    Note,
    Ok,
}

impl Item {
    fn prefix(self) -> &'static str {
        match self {
            Item::Problem => "Problem",
            Item::Check => "Check",
            Item::Note => "Note",
            Item::Unknown => "Not read",
            Item::Ok => "OK",
        }
    }
}

fn short_cpu(model: &str) -> String {
    let m = model.split(" Processor").next().unwrap_or(model);
    let m = m.trim_start_matches("AMD ").trim();
    // "Ryzen 9 9950X3D 16-Core" -> "Ryzen 9 9950X3D"
    match m.rfind(" ") {
        Some(i) if m[i + 1..].ends_with("-Core") => m[..i].to_string(),
        _ => m.to_string(),
    }
}

fn x3d_audit(g: &GamingReadings, cpu: &CpuFacts, build: Option<u32>) -> Finding {
    let mut items: Vec<(Item, String)> = Vec::new();
    let mut todo: Vec<&str> = Vec::new();

    // 1 and 8. The driver service; whether it runs also shows whether Windows
    // sees AMD's optimizer device (the BIOS preferred-cores setting).
    match &g.ps.vcache_service {
        Ok(ServiceState::Running) => {
            items.push((Item::Ok, "AMD 3D V-Cache Performance Optimizer driver: installed and running.".into()));
            items.push((
                Item::Ok,
                "BIOS preferred-cores setting: the driver could start, so Windows sees AMD's optimizer device \
                 (inferred from the driver state)."
                    .into(),
            ));
        }
        Ok(ServiceState::NotRunning(state)) => {
            items.push((
                Item::Problem,
                format!("AMD 3D V-Cache Performance Optimizer driver: installed but not running (state: {state})."),
            ));
            items.push((
                Item::Problem,
                "BIOS preferred-cores setting: the driver starts only when the BIOS exposes AMD's optimizer device, \
                 so CPPC Dynamic Preferred Cores is likely not on Auto or Driver (inferred from the driver state; a \
                 pending restart can also cause this)."
                    .into(),
            ));
            todo.push(crate::readiness::VCACHE_NOT_RUNNING_FIX);
        }
        Ok(ServiceState::NotInstalled) => {
            items.push((Item::Problem, "AMD 3D V-Cache Performance Optimizer driver: not installed.".into()));
            items.push((
                Item::Unknown,
                "BIOS preferred-cores setting: can't be told without AMD's driver installed.".into(),
            ));
            todo.push("Install the latest AMD chipset driver for your processor from AMD's website, then restart.");
        }
        Err(e) => {
            items.push((Item::Unknown, format!("AMD 3D V-Cache driver state: couldn't be read ({e}).")));
            items.push((
                Item::Unknown,
                "BIOS preferred-cores setting: not inferred, because the driver state wasn't read.".into(),
            ));
        }
    }

    // 2. Game Mode.
    match &g.game_mode {
        Ok(v) => match audit::game_mode_state(v, build) {
            (ConfigState::Enabled, txt) => items.push((Item::Ok, format!("Game Mode: {txt}."))),
            (ConfigState::Disabled, _) => {
                items.push((Item::Problem, "Game Mode: off. AMD's driver relies on it.".into()));
                todo.push("Turn on Game Mode in Settings > Gaming > Game Mode.");
            }
            (_, txt) => items.push((Item::Unknown, format!("Game Mode: {txt}."))),
        },
        Err(e) => items.push((Item::Unknown, format!("Game Mode: couldn't be read ({e})."))),
    }

    // 3. Xbox Game Bar (AMD's driver uses its game detection).
    match &g.ps.game_bar {
        Ok(Some(ver)) => items.push((Item::Ok, format!("Xbox Game Bar: installed (version {ver})."))),
        Ok(None) => {
            items.push((
                Item::Problem,
                "Xbox Game Bar: not installed for this user, so AMD's driver can't tell when a game is running.".into(),
            ));
            todo.push("Install Xbox Game Bar from the Microsoft Store and keep it updated.");
        }
        Err(e) => items.push((Item::Unknown, format!("Xbox Game Bar: couldn't be read ({e})."))),
    }

    // 4 and 5. Plan and core parking.
    match &g.plan {
        Ok(p) => {
            items.push(plan_item(p));
            if !p.is_balanced() {
                todo.push("Choose the Balanced plan in Control Panel > Power Options (AMD's recommended setup).");
            }
            match (p.core_parking_allowed(), p.min_cores_ac) {
                (Some(false), _) => {
                    items.push((
                        Item::Problem,
                        "Core parking: off in the active plan (\"Processor performance core parking min cores\" is \
                         100%), which stops AMD's driver keeping games on the V-Cache cores."
                            .into(),
                    ));
                    // Another plan: choosing Balanced (above) already fixes it.
                    if p.is_balanced() {
                        todo.push(
                            "Set \"Processor performance core parking min cores\" back to its default. Tools that \
                             \"unpark\" cores set it to 100%.",
                        );
                    }
                }
                (Some(true), Some(v)) => {
                    items.push((Item::Ok, format!("Core parking: allowed (minimum unparked cores {v}%).")))
                }
                _ => items.push((Item::Unknown, "Core parking: the plan didn't report the setting.".into())),
            }
        }
        Err(e) => items.push((Item::Unknown, format!("Power plan and core parking: couldn't be read ({e})."))),
    }

    // 6. Game Bar capture turned off: caution only (unverified effect).
    match &g.game_dvr {
        Ok(v) if audit::game_dvr_state(v).0 == ConfigState::Disabled => {
            items.push((
                Item::Note,
                "A Windows setting for Game Bar capture is turned off. Whether that stops AMD's driver recognising \
                 games hasn't been verified; if games don't stay on the V-Cache cores, turn capture back on and test again."
                    .into(),
            ));
        }
        Ok(_) => {}
        Err(e) => items.push((Item::Unknown, format!("Game Bar capture settings: couldn't be read ({e})."))),
    }

    let worst = items.iter().map(|(i, _)| *i).min().unwrap_or(Item::Ok);
    let severity = match worst {
        Item::Problem => Severity::NeedsAttention,
        Item::Check => Severity::PotentialImprovement,
        Item::Unknown => Severity::UnableToVerify,
        Item::Note => Severity::Informational,
        Item::Ok => Severity::Healthy,
    };
    let name = short_cpu(&cpu.model);
    let mut f = base("x3d_audit", Area::Processor, "V-Cache game steering (dual-CCD X3D)", severity);
    if severity == Severity::UnableToVerify {
        f.confidence = None;
    } else {
        f.confidence = Some((
            Confidence::Confirmed,
            "Read directly from Windows; the BIOS setting is inferred from whether AMD's driver runs.",
        ));
    }
    let problems = items.iter().filter(|(i, _)| *i == Item::Problem).count();
    f.found = match severity {
        Severity::NeedsAttention => format!(
            "{name}: {problems} of AMD's requirements for keeping games on the V-Cache cores {} not met.",
            if problems == 1 { "is" } else { "are" }
        ),
        Severity::PotentialImprovement => {
            if g.ps.vcache_service == Ok(ServiceState::Running) {
                format!("{name}: AMD's driver is in place, but the setup differs from AMD's recommendation.")
            } else {
                format!(
                    "{name}: the setup differs from AMD's recommendation. Whether AMD's driver runs couldn't be read."
                )
            }
        }
        Severity::UnableToVerify => format!("{name}: some of AMD's requirements couldn't be read."),
        _ => format!("{name}: everything AMD's driver needs to keep games on the V-Cache cores is in place."),
    };
    f.evidence = items.iter().map(|(i, t)| format!("{}: {t}", i.prefix())).collect();
    f.why = "Only one of the two CCDs has the extra 3D V-Cache. AMD's 3D V-Cache Performance Optimizer driver parks \
             the other CCD while Game Bar reports a game in front, which needs Game Mode, Xbox Game Bar, the \
             Balanced plan's core parking and the BIOS preferred-cores setting on Auto or Driver. Reviewers measured \
             cache-sensitive games running faster on the V-Cache cores (about 20% in one game in one test; far less \
             in most)."
        .into();
    if !todo.is_empty() {
        f.todo = Some(todo.join(" "));
        f.validation = Some(
            "After the change, press Refresh on System > Hardware. The finding should \
         move to Healthy."
                .into(),
        );
    }
    f
}

fn plan_item(p: &PlanReading) -> (Item, String) {
    let name = p.name.clone().unwrap_or_else(|| p.guid.clone());
    if p.is_balanced() {
        (Item::Ok, format!("Power plan: {name} (Windows' Balanced plan)."))
    } else {
        (
            Item::Check,
            format!(
                "Power plan: \"{name}\" is active, not Windows' Balanced plan, which AMD recommends for these \
                 processors."
            ),
        )
    }
}

// ---------------------------------------------------------------------------
// C4. Background recording ("Record what happened")
// ---------------------------------------------------------------------------

/// Judged like the Tweaks switch and Competitive readiness: by
/// HistoricalCaptureEnabled alone, through `audit::background_recording_state`
/// (the shared reader is `audit::read_background_recording`). While it is on,
/// the finding offers that switch. 0.8.0 also called it Healthy when Game Bar
/// capture as a whole was off, while Tweaks offered the switch: the pages
/// disagreed.
fn background_recording(historical: &Result<Option<u32>, String>) -> Option<Finding> {
    const TITLE: &str = "Background recording";
    let v = match historical {
        Err(e) => {
            return Some(unreadable("background_recording", Area::Gaming, TITLE, "the background recording setting", e))
        }
        Ok(v) => *v,
    };
    let mut f = base("background_recording", Area::Gaming, TITLE, Severity::Healthy);
    f.evidence = vec![format!(
        "HistoricalCaptureEnabled: {}.",
        v.map_or("not set (Windows' default: off)".to_string(), |v| v.to_string())
    )];
    f.why = "With \"Record what happened\" on, Game Bar keeps recording the last minutes of every game in the \
             background, which costs performance all the time. Microsoft ships it off."
        .into();
    match audit::background_recording_state(v).0 {
        ConfigState::Disabled => {
            f.confidence = Some((Confidence::Confirmed, REGISTRY));
            f.found = "Game Bar isn't recording games in the background (\"Record what happened\" is off).".into();
        }
        ConfigState::Enabled => {
            f.severity = Severity::PotentialImprovement;
            f.confidence = Some((
                Confidence::Likely,
                "Read from the registry value that Settings' \"Record what happened\" switch stores (documented by \
                 the community, not by Microsoft).",
            ));
            f.found = "Game Bar is set to record the last minutes of play in the background, in every game.".into();
            f.why = "Background recording encodes video the whole time a game runs. One test measured 1.4 to 4 FPS \
                     less on a budget PC while it recorded. Microsoft ships it off."
                .into();
            f.todo = Some(
                "If you don't use it, turn it off with the switch in Optimize > Tweaks, or turn off \"Record what \
                 happened\" in Settings > Gaming > Captures. Manual clips and screenshots (Windows+Alt+R, \
                 Windows+Alt+PrtScn) keep working."
                    .into(),
            );
            f.fix = Some(Fix::Tweak("game_dvr_off"));
            f.tradeoffs = Some("You can no longer save a clip of something that already happened.".into());
            f.reversibility = Some("Turn the switch back on in the same place.".into());
            f.validation = Some(
                "After the change, press Refresh on System > Hardware. The finding should \
                 move to Healthy."
                    .into(),
            );
        }
        _ => {
            let mut u = unreadable(
                "background_recording",
                Area::Gaming,
                TITLE,
                "the background recording setting",
                &format!("HistoricalCaptureEnabled has an unrecognised value ({}).", v.unwrap_or_default()),
            );
            u.found = "The background recording setting has a value Windows' Settings doesn't write, so Warden can't \
                       say whether it's on."
                .into();
            return Some(u);
        }
    }
    Some(f)
}

// ---------------------------------------------------------------------------
// C5. Windows power mode
// ---------------------------------------------------------------------------

fn power_mode(
    mode: &Result<PowerMode, String>,
    plan: &Result<PlanReading, String>,
    build: Option<u32>,
    on_battery: bool,
) -> Option<Finding> {
    // The slider is shown with the Balanced plan, on Windows 11 desktops too.
    let balanced = plan.as_ref().ok()?.guid.eq_ignore_ascii_case(BALANCED_PLAN);
    if !balanced || on_battery || !build.is_some_and(|b| b >= WINDOWS_11_BUILD) {
        return None;
    }
    const TITLE: &str = "Windows power mode";
    let m = match mode {
        Ok(m) => *m,
        Err(e) => return Some(unreadable("power_mode", Area::Processor, TITLE, "the Windows power mode", e)),
    };
    let mut f = base("power_mode", Area::Processor, TITLE, Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, "Reported by Windows (effective power mode)."));
    f.evidence = vec![format!("Windows reports the effective power mode as \"{}\".", m.label())];
    f.why = "Power mode (Settings > System > Power & battery) adjusts how quickly the processor raises its clocks \
             while keeping the Balanced plan, which AMD and Intel tune their drivers for. Intel names Balanced and \
             Best performance as both giving full performance on its newest desktop processors. No gaming \
             measurement of the setting was found."
        .into();
    if m == PowerMode::MaxPerformance {
        f.found = "Power mode is Best performance.".into();
    } else {
        f.found = "Power mode isn't Best performance.".into();
        f.todo = Some(
            "Optional: if you want the processor to respond faster, choose Best performance in Settings > System > \
             Power & battery > Power mode. It keeps the Balanced plan."
                .into(),
        );
        f.tradeoffs = Some("More power use and heat when the PC is busy.".into());
    }
    Some(f)
}

/// 0.8.4: whether Memory Integrity (HVCI) is running. Information only:
/// it's a security protection, and Warden never offers to turn it off.
fn memory_integrity(r: &Result<bool, String>) -> Option<Finding> {
    // Not readable (older Windows, no Device Guard class): nothing to say.
    let running = *r.as_ref().ok()?;
    let mut f = base("memory_integrity", Area::Processor, "Memory Integrity", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, "Reported by Windows (Device Guard status)."));
    f.found = if running {
        "Memory Integrity (core isolation) is running.".into()
    } else {
        "Memory Integrity (core isolation) isn't running.".into()
    };
    f.why = "Memory Integrity uses virtualization to stop malicious or vulnerable drivers from changing Windows' \
             core. It costs some performance: one controlled test (ComputerBase, 2024, Ryzen 7 9700X at 720p, so \
             the processor was the limit) measured about 4-5% lower average frame rates with it on, and over 10% \
             in single games. A smaller 2026 test (XDA, Ryzen 5 7600X, 1080p low) measured about 2%. When the \
             graphics card is the limit, expect less. Microsoft began turning it on by default on eligible PCs from \
             October 2026; PCs where it was already turned off are left alone. Warden doesn't change it: it's a \
             security choice for you to make in Windows Security > Device security > Core isolation."
        .into();
    if !running {
        // Optimizer-leftover research (2026-12-18): some tools turn it off
        // without saying so, and one anti-cheat refuses games without it.
        f.why.push_str(
            " Some anti-cheats need it: Riot Vanguard can refuse to start games with the error \"VAN: RESTRICTION \
             5\" when it can't confirm Memory Integrity is running. Some optimizers turn it off without saying so.",
        );
        f.link = Some("https://support.riotgames.com/riot/penalties/error-van-restriction-5");
    }
    Some(f)
}

/// 0.8.4: battery saver (Windows 11: Energy saver) on. Reported as a state:
/// the measured losses found are from old hardware, so no percentage.
fn battery_saver(power: &crate::hw::PowerFacts) -> Option<Finding> {
    if power.battery_saver != Some(true) {
        return None;
    }
    let mut f = base("battery_saver", Area::Processor, "Battery saver is on", Severity::PotentialImprovement);
    f.confidence = Some((Confidence::Confirmed, "Reported by Windows (system power status)."));
    f.found = if power.on_ac == Some(true) {
        "Battery saver (Energy saver in Windows 11) is on, even though the PC is plugged in.".into()
    } else {
        "Battery saver (Energy saver in Windows 11) is on.".into()
    };
    f.why = "Battery saver limits background activity and sets Windows' power mode to save power, which can hold \
             the processor back in games. That's its purpose on battery, but it costs performance while you play."
        .into();
    f.todo = Some(
        "Turn it off in Settings > System > Power & battery (or the quick settings panel) while gaming, ideally \
         plugged in."
            .into(),
    );
    f.tradeoffs = Some("Shorter battery life while it's off.".into());
    Some(f)
}

// ---------------------------------------------------------------------------
// C6. Intel Core Ultra 200S (Arrow Lake) and Windows' power package
// ---------------------------------------------------------------------------

/// Desktop Core Ultra 200S: "Core(TM) Ultra 9 285K", "Ultra 5 245", "Ultra 7 265KF",
/// "Ultra 9 285T". Mobile parts (H, HX, U, V suffixes) are left out.
pub(crate) fn core_ultra_200s(model: &str) -> bool {
    let words: Vec<&str> = model.split(|c: char| c.is_whitespace() || c == '(' || c == ')').collect();
    let Some(i) = words.iter().position(|w| w.eq_ignore_ascii_case("Ultra")) else { return false };
    let Some(sku) = words.get(i + 2) else { return false };
    let digits: String = sku.chars().take_while(|c| c.is_ascii_digit()).collect();
    let suffix = &sku[digits.len()..];
    digits.len() == 3
        && digits.starts_with('2')
        && ["", "K", "KF", "F", "T"].iter().any(|s| suffix.eq_ignore_ascii_case(s))
        && model.to_ascii_lowercase().contains("intel")
}

fn arrow_lake(cpu: &CpuFacts, build: Option<u32>) -> Option<Finding> {
    if !core_ultra_200s(&cpu.model) {
        return None;
    }
    const TITLE: &str = "Windows support for Core Ultra 200S";
    let Some(b) = build else {
        return Some(unreadable("arrow_lake", Area::Processor, TITLE, "the Windows build", "Not reported."));
    };
    if b >= BUILD_24H2 {
        return None; // Whether the latest updates are installed isn't checked here.
    }
    let mut f = base("arrow_lake", Area::Processor, TITLE, Severity::PotentialImprovement);
    f.confidence = Some((Confidence::Likely, READ_DIRECTLY));
    f.found = format!(
        "This PC runs Windows build {b}. Intel's power management package for Core Ultra 200S processors arrived \
         through Windows 11 version 24H2 updates."
    );
    f.why = "Intel traced lower than expected performance at launch to the missing package (it estimated 6 to 30%, \
             depending on the program) and to firmware; the fixes came through Windows Update and a BIOS update. \
             Tom's Hardware measured little change in games overall after them."
        .into();
    f.todo = Some(
        "Update to Windows 11 version 24H2 or later and install all updates, and install your board maker's \
         latest BIOS."
            .into(),
    );
    f.validation = Some("After updating, press Refresh on System > Hardware. The finding should be gone.".into());
    Some(f)
}

// ---------------------------------------------------------------------------
// C9. Defender scheduled scans
// ---------------------------------------------------------------------------

/// Windows' default scan CPU limit (percent).
const DEFAULT_SCAN_LOAD: u32 = 50;

/// 0.9.0: no antivirus is protecting the PC. Flagged only when Defender's
/// real-time protection is off while it is the active antivirus AND
/// Windows Security Center lists no other antivirus. Read only: Warden never
/// changes Defender. Quiet when anything is unknown.
fn antivirus_off(r: &Result<DefenderPrefs, String>) -> Option<Finding> {
    let d = r.as_ref().ok()?;
    let others = d.other_antivirus.as_ref()?;
    if !others.is_empty() {
        return None;
    }
    // Defender passive or off means another product is in charge (even if
    // Security Center doesn't list it): quiet, to avoid a false alarm.
    let off = d.active() == Some(true) && d.real_time == Some(false);
    if !off {
        return None;
    }
    let mut f = base("antivirus_off", Area::Windows, "No antivirus is protecting this PC", Severity::NeedsAttention);
    f.confidence = Some((Confidence::Confirmed, REPORTED));
    f.found = "Microsoft Defender's real-time protection is off, and Windows doesn't list any other antivirus.".into();
    f.evidence = vec![format!(
        "RealTimeProtectionEnabled: {}. Defender running mode: {}. Other antivirus registered with Windows \
         Security: none.",
        d.real_time.map_or("not reported".into(), |b| b.to_string()),
        if d.running_mode.trim().is_empty() { "not reported" } else { d.running_mode.trim() }
    )];
    f.why = "Without real-time protection, files you download or open aren't checked. Some optimizers and custom \
             Windows builds turn Defender off; it doesn't make games faster in any test Warden knows of. If you \
             turned it off for a moment yourself, Windows normally turns it back on by itself after a while."
        .into();
    f.todo = Some(
        "Turn it back on in Windows Security > Virus & threat protection > Manage settings > Real-time \
         protection. If the switch is missing or Settings says your organization manages it, a policy or a tool \
         turned it off. Warden doesn't change Defender itself."
            .into(),
    );
    Some(f)
}

// ---------------------------------------------------------------------------
// Microsoft Store and Gaming Services (0.9.0)
// ---------------------------------------------------------------------------

/// Microsoft's page for a missing Store app. Microsoft documents no way to
/// reinstall only the Store (checked 2026-12-19; `wsreset -i` appears only in
/// community answers), so Warden points here rather than at a command.
const STORE_MISSING_PAGE: &str = "https://support.microsoft.com/en-US/accounts-billing/can-t-find-microsoft-store-app";
/// KB5004327: Microsoft's steps end with "open the Xbox app and select Install
/// on the banner" to (re)install Gaming Services.
const GAMING_SERVICES_KB: &str = "https://support.microsoft.com/help/5004327";
const XBOX_APP_STEP: &str = "Open the Xbox app: when Gaming Services needs installing, it shows a banner with an \
                             Install button (Microsoft gives this step in KB5004327, linked below). If a tool \
                             removed or disabled it, that tool's own restore option is the safest way back. Warden \
                             doesn't change it.";

/// 0.9.0: the Microsoft Store isn't installed for this user. Read only;
/// quiet when the package list couldn't be read (or Warden runs as another
/// account, see `probe::gaming::read_ps`).
fn store_missing(r: &Result<bool, String>) -> Option<Finding> {
    if *r.as_ref().ok()? {
        return None;
    }
    let mut f = base("store_missing", Area::Windows, "Microsoft Store isn't installed", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, REPORTED));
    f.found = "The Microsoft Store app (Microsoft.WindowsStore) isn't installed for this Windows account.".into();
    f.why = "Some Windows editions come without the Store (Windows LTSC and IoT editions), and some work or school \
             PCs leave it out on purpose. Otherwise it was most likely removed by a debloat script or optimizer; \
             a missing Store is one of the most common complaints about those tools, because Windows then can't \
             install or update Store apps such as the Xbox app, Gaming Services and Xbox Game Bar. Warden's own \
             Debloat never removes the Store."
        .into();
    f.todo = Some(
        "Microsoft's page for a missing Store (linked below) lists what to check first. Microsoft doesn't document \
         a way to reinstall only the Store; if a tool removed it, that tool's own restore option is the safest way \
         back. Warden doesn't change it."
            .into(),
    );
    f.link = Some(STORE_MISSING_PAGE);
    Some(f)
}

/// 0.9.0: Gaming Services half there. Absent altogether is normal (it only
/// comes with the Xbox app), so only these are flagged: the package installed
/// with a service missing or Disabled, or the services installed without the
/// package for this user. Quiet when either reading failed.
fn gaming_services(
    package: &Result<bool, String>,
    services: &Result<Vec<(&'static str, Option<String>)>, String>,
) -> Option<Finding> {
    let (installed, services) = (*package.as_ref().ok()?, services.as_ref().ok()?);
    let missing: Vec<&str> = services.iter().filter(|(_, t)| t.is_none()).map(|(n, _)| *n).collect();
    let disabled: Vec<&str> = services
        .iter()
        .filter(|(_, t)| t.as_deref().is_some_and(|t| t.eq_ignore_ascii_case("Disabled")))
        .map(|(n, _)| *n)
        .collect();
    let any_service = missing.len() < services.len();
    let list = |v: &[&str]| v.join(" and ");
    let mut f = if installed {
        if missing.is_empty() && disabled.is_empty() {
            return None;
        }
        let mut f = base(
            "gaming_services_broken",
            Area::Gaming,
            "Gaming Services is only partly working",
            Severity::NeedsAttention,
        );
        let mut parts = Vec::new();
        if !missing.is_empty() {
            let verb = if missing.len() == 1 { "service isn't" } else { "services aren't" };
            parts.push(format!("its {} {verb} installed", list(&missing)));
        }
        if !disabled.is_empty() {
            let verb = if disabled.len() == 1 { "service is" } else { "services are" };
            parts.push(format!("its {} {verb} set to Disabled", list(&disabled)));
        }
        f.found = format!("The Gaming Services app is installed, but {}.", parts.join(", and "));
        f.why = "Gaming Services installs, updates and starts Xbox PC games (the Xbox app and Game Pass). With its \
                 services missing or disabled, those games can fail to install, update or launch. Some optimizers \
                 and debloat scripts disable or remove these services; Warden's own Debloat never removes Gaming \
                 Services."
            .into();
        f
    } else {
        if !any_service {
            return None; // Not installed at all: normal without the Xbox app.
        }
        let mut f = base(
            "gaming_services_leftover",
            Area::Gaming,
            "Gaming Services is only partly installed",
            Severity::Informational,
        );
        f.found = "Gaming Services' Windows services are installed, but the Gaming Services app isn't installed for \
                   this Windows account."
            .into();
        f.why = "That usually means a debloat tool removed the app and left its services behind, so Xbox PC games \
                 (the Xbox app and Game Pass) can't install or start for this account. If another account on this \
                 PC uses the Xbox app, this can be normal: the services are shared by the whole PC, while the app \
                 is installed per account."
            .into();
        f
    };
    f.confidence = Some((Confidence::Confirmed, REPORTED));
    f.evidence = vec![format!(
        "Microsoft.GamingServices package for this account: {}. Services: {}.",
        if installed { "installed" } else { "not installed" },
        services
            .iter()
            .map(|(n, t)| format!("{n} {}", t.as_deref().map_or("not installed".to_string(), |t| t.to_string())))
            .collect::<Vec<_>>()
            .join(", ")
    )];
    f.todo = Some(XBOX_APP_STEP.into());
    f.link = Some(GAMING_SERVICES_KB);
    Some(f)
}

fn defender_scans(r: &Result<DefenderPrefs, String>) -> Option<Finding> {
    const TITLE: &str = "Defender scheduled scans";
    let d = match r {
        Ok(d) => d,
        Err(e) => return Some(unreadable("defender_scans", Area::Windows, TITLE, "Defender's scan settings", e)),
    };
    match d.active() {
        Some(false) => return None, // Another antivirus is in charge; Defender's scans don't run.
        None => {
            return Some(unreadable(
                "defender_scans",
                Area::Windows,
                TITLE,
                "whether Defender is the active antivirus",
                "Get-MpComputerStatus reported neither a running mode nor the antivirus state.",
            ))
        }
        Some(true) => {}
    }
    let (Some(idle), Some(load)) = (d.scan_only_if_idle, d.scan_avg_cpu_load) else {
        return Some(unreadable(
            "defender_scans",
            Area::Windows,
            TITLE,
            "Defender's scan settings",
            "Get-MpPreference didn't report ScanOnlyIfIdleEnabled and ScanAvgCPULoadFactor.",
        ));
    };
    let mut flags = Vec::new();
    let mut fixes = Vec::new();
    if !idle {
        flags.push("scheduled scans may start while the PC is in use (ScanOnlyIfIdleEnabled is False)".to_string());
        fixes.push("Set-MpPreference -ScanOnlyIfIdleEnabled $true");
    }
    if load == 0 || load > DEFAULT_SCAN_LOAD {
        flags.push(if load == 0 {
            "a scan's processor use isn't limited (ScanAvgCPULoadFactor is 0)".to_string()
        } else {
            format!("a scan may use up to {load}% of the processor (ScanAvgCPULoadFactor; Windows' default is 50)")
        });
        fixes.push("Set-MpPreference -ScanAvgCPULoadFactor 50");
    }
    let evidence = vec![format!("ScanOnlyIfIdleEnabled: {idle}. ScanAvgCPULoadFactor: {load}.")];
    let mut f = base("defender_scans", Area::Windows, TITLE, Severity::Healthy);
    f.confidence = Some((Confidence::Confirmed, REPORTED));
    f.evidence = evidence;
    f.why = "Defender's daily quick scan normally waits until the PC isn't in use and keeps its processor use near \
             half. These changes let a scan run, or run harder, while you play."
        .into();
    if flags.is_empty() {
        f.found = "Defender's scheduled scans wait until the PC is idle and keep Windows' processor limit.".into();
        return Some(f);
    }
    f.severity = Severity::PotentialImprovement;
    f.found = format!("Defender's settings differ from Windows' defaults: {}.", flags.join("; "));
    f.todo = Some(format!(
        "If you didn't change this on purpose, run in PowerShell as administrator: {}. If Settings says your \
         organization manages it, the value comes from a policy instead. Warden doesn't change Defender itself.",
        fixes.join(" and ")
    ));
    f.tradeoffs = Some("None for gaming; scans that wait for idle time may finish later.".into());
    f.validation = Some(
        "After the change, press Refresh on System > Hardware. The finding should \
     move to Healthy."
            .into(),
    );
    f.link = Some("https://learn.microsoft.com/en-us/powershell/module/defender/set-mppreference");
    Some(f)
}

// ---------------------------------------------------------------------------
// C10. Search indexer back-off
// ---------------------------------------------------------------------------

fn indexer_backoff(r: &Result<Option<u32>, String>) -> Option<Finding> {
    const TITLE: &str = "Search indexing while you play";
    let v = match r {
        Ok(v) => *v,
        Err(e) => {
            return Some(unreadable("indexer_backoff", Area::Windows, TITLE, "the indexer back-off policy", e));
        }
    };
    let mut f = base("indexer_backoff", Area::Windows, TITLE, Severity::Healthy);
    f.confidence = Some((Confidence::Confirmed, REGISTRY));
    f.evidence = vec![format!("DisableBackoff policy: {}.", v.map_or("not set".to_string(), |v| v.to_string()))];
    f.why = "Since Windows 10 version 2004, Windows Search pauses or slows indexing while a game is in Game Mode and \
             when the processor or disk is busy. The \"Disable indexer backoff\" policy turns that off."
        .into();
    match v {
        None | Some(0) => {
            f.found = "The policy that stops Windows Search backing off isn't set.".into();
        }
        Some(1) => {
            f.severity = Severity::PotentialImprovement;
            f.found = "The \"Disable indexer backoff\" policy is set, so indexing doesn't pause while you play.".into();
            f.todo = Some(
                "If this PC isn't managed by an organization, set the policy back to Not configured: Group Policy \
                 editor > Computer Configuration > Administrative Templates > Windows Components > Search > \
                 \"Disable indexer backoff\". Don't turn Windows Search off: it already pauses during games."
                    .into(),
            );
            f.validation = Some(
                "After the change, press Refresh on System > Hardware. The finding should \
                 move to Healthy."
                    .into(),
            );
        }
        Some(other) => {
            f.severity = Severity::UnableToVerify;
            f.confidence = None;
            f.found = format!("The DisableBackoff policy has an unrecognised value ({other}).");
        }
    }
    Some(f)
}

// ---------------------------------------------------------------------------
// C14. Memory compression
// ---------------------------------------------------------------------------

fn memory_compression(r: &Result<bool, String>) -> Option<Finding> {
    const TITLE: &str = "Memory compression";
    let on = match r {
        Ok(on) => *on,
        // Not elevated: nothing went wrong, Windows just doesn't tell a normal
        // program. Say so plainly instead of the generic "couldn't read" card.
        Err(e) if e == crate::probe::gaming::MC_NEEDS_ADMIN => {
            let mut f = base("memory_compression", Area::Memory, TITLE, Severity::Informational);
            // Nothing was read, so there is no reading to be confident in.
            f.confidence = None;
            f.found = "Not checked. Windows only shares this with programs running as administrator.".into();
            f.why = "Warden doesn't ask for administrator rights just for this check. Windows turns memory \
                     compression on by default."
                .into();
            f.todo = Some("To check it yourself, run Get-MMAgent in PowerShell as administrator.".into());
            return Some(f);
        }
        Err(e) => {
            return Some(unreadable("memory_compression", Area::Memory, TITLE, "the memory compression state", e));
        }
    };
    let mut f = base("memory_compression", Area::Memory, TITLE, Severity::Healthy);
    f.confidence = Some((Confidence::Confirmed, "Reported by Windows (Get-MMAgent)."));
    f.why = "Windows compresses memory pages before writing them to the page file, which is faster than reading \
             them back from disk. Windows turns it on by default; no test shows that turning it off helps games."
        .into();
    if on {
        f.found = "Memory compression is on (Windows' default).".into();
    } else {
        f.severity = Severity::Informational;
        f.found = "Memory compression is off.".into();
        f.todo = Some(
            "To return to Windows' default, run Enable-MMAgent -MemoryCompression in PowerShell as administrator, \
             then restart. Warden doesn't change it itself."
                .into(),
        );
        f.link = Some("https://learn.microsoft.com/en-us/powershell/module/mmagent/enable-mmagent");
    }
    Some(f)
}

// ---------------------------------------------------------------------------
// C12. Shader caches
// ---------------------------------------------------------------------------

fn size_text(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    let mb = bytes as f64 / MB;
    if mb >= 1024.0 {
        format!("{:.1} GB", mb / 1024.0)
    } else {
        format!("{mb:.0} MB")
    }
}

fn shader_caches(r: &Result<Vec<CacheDir>, String>) -> Option<Finding> {
    const TITLE: &str = "Shader caches";
    let dirs = match r {
        Ok(d) if d.is_empty() => return None,
        Ok(d) => d,
        Err(e) => return Some(unreadable("shader_caches", Area::Gaming, TITLE, "the shader cache folders", e)),
    };
    // Every folder failed: nothing was measured.
    if let [CacheDir { bytes: Err(e), .. }, ..] = dirs.as_slice() {
        if dirs.iter().all(|d| d.bytes.is_err()) {
            return Some(unreadable("shader_caches", Area::Gaming, TITLE, "the shader cache folders", e));
        }
    }
    let mut f = base("shader_caches", Area::Gaming, TITLE, Severity::Informational);
    let complete = dirs.iter().all(|d| d.bytes.is_ok() && !d.partial);
    f.confidence = Some(if complete {
        (Confidence::Confirmed, "Folder sizes read from disk (no file is opened).")
    } else {
        (Confidence::Likely, "Folder sizes read from disk; some files or folders couldn't be read or counted.")
    });
    let size = |d: &CacheDir| match &d.bytes {
        Ok(b) => format!("{}{}", if d.partial { "at least " } else { "" }, size_text(*b)),
        Err(_) => "couldn't be read".into(),
    };
    let parts: Vec<String> = dirs.iter().map(|d| format!("{} {}", d.label, size(d))).collect();
    f.found = format!("Shader caches on this PC: {}.", parts.join(", "));
    f.evidence = dirs
        .iter()
        .map(|d| match &d.bytes {
            Err(e) => format!("%LOCALAPPDATA%\\{}: couldn't be read ({e}).", d.rel),
            Ok(_) => format!("%LOCALAPPDATA%\\{}: {}.", d.rel, size(d)),
        })
        .collect();
    f.why = "Games and graphics drivers keep compiled shaders here so they don't compile them again. Disk Cleanup's \
             \"DirectX Shader Cache\" and Storage Sense can clear the Windows cache, and a driver update resets the \
             driver's. The next session can then stutter while shaders compile again."
        .into();
    f.todo = Some(
        "Nothing to do. When comparing benchmark runs after a clean-up or driver update, play once first and \
         capture the run after that. Warden never clears these caches."
            .into(),
    );
    f.link = Some("https://microsoft.github.io/DirectX-Specs/d3d/ShaderCache.html");
    Some(f)
}

#[cfg(test)]
mod tests;
