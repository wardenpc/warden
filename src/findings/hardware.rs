//! Hardware checks (v0.6, phase 2). Pure: built from the hardware snapshot,
//! the inventory and the facts derived from them, so every rule is tested
//! with fixtures.
//!
//! Each rule reports only what the reading supports. Configuration
//! differences that don't cost performance are Informational at most; a rule
//! that can't read its input stays silent or says "Unable to verify", never
//! "Healthy".

use super::{Area, Confidence, Finding, Fix, Hardware, Origin, Severity, READ_DIRECTLY};
use crate::platform::MonitorCaps;
use crate::probe::net::{speed_text, NetLink};
use crate::probe::pcie::{Attach, LinkKind, PcieLink};
use crate::probe::{
    cpu::Topology,
    power,
    storage::{Volume, WriteCache},
};
use crate::sysinfo::MemoryModule;

const INFERRED: &str = "Inferred from what Windows and the firmware report; it can't be read directly.";
const FIRMWARE_REPORTED: &str = "Reported by the firmware (SMBIOS) through Windows.";
const RECHECK_HW: &str = "After the change, press Refresh on System > Hardware. The finding should move to Healthy.";

pub(crate) fn base_finding(
    key: impl Into<String>,
    area: Area,
    title: impl Into<String>,
    severity: Severity,
) -> Finding {
    base(key, area, title, severity)
}

fn base(key: impl Into<String>, area: Area, title: impl Into<String>, severity: Severity) -> Finding {
    Finding {
        confidence: (severity != Severity::UnableToVerify).then_some((Confidence::Confirmed, READ_DIRECTLY)),
        ..Finding::new(format!("hw:{}", key.into()), Origin::Hardware, area, title.into(), severity)
    }
}

/// The whole hardware read failed.
pub(super) fn unreadable(why: &str) -> Finding {
    let mut f = base("read", Area::Processor, "Hardware details", Severity::UnableToVerify);
    f.found = "Warden couldn't read the hardware details, so the hardware checks didn't run.".into();
    f.evidence = vec![why.to_string()];
    f.why = "Without the readings, Warden can't say whether the processor, memory and drives are set up well.".into();
    f.todo = Some("Press Refresh on System > Hardware to try again.".into());
    f.fix = Some(Fix::Open("hardware"));
    f
}

pub(super) fn evaluate(h: &Hardware<'_>) -> Vec<Finding> {
    let laptop = h.facts.is_laptop() == Some(true);
    let dual_x3d = h.facts.cpu.as_ref().is_some_and(crate::hw::CpuFacts::dual_ccd_x3d);
    let mut out = Vec::new();
    if let Ok(t) = &h.platform.topology {
        out.extend(topology(t, dual_x3d, h.facts.windows_build));
    }
    if let Some(model) = h.inventory.cpu.as_deref() {
        out.extend(microcode(model, &h.platform.microcode));
    }
    if let Ok(p) = &h.platform.power {
        out.extend(cpu_power(p, laptop, dual_x3d));
        let mode = h.platform.gaming.as_ref().and_then(|g| g.power_mode.as_ref().ok());
        if let (Some(m), Some(f)) = (mode, out.iter_mut().find(|f| f.key == "hw:cpu_epp")) {
            if *m != crate::probe::gaming::PowerMode::Balanced {
                f.evidence.push(format!(
                    "Windows' power mode is \"{}\". It can use its own value instead of the plan's.",
                    m.label()
                ));
            }
        }
        if h.facts.gpus.iter().any(crate::hw::GpuFacts::is_intel_arc) {
            aspm_on_arc(&mut out);
        }
    }
    let mut mem = memory(&h.inventory.memory_modules);
    if laptop {
        mem.iter_mut().for_each(memory_on_a_laptop);
    }
    // Intel's H610 and H810 don't support memory overclocking (Intel ARK), so
    // these boards may not offer the profile (the BIOS guide says so).
    let chipset = h.inventory.board_model.as_deref().and_then(crate::knowledge::board::chipset);
    if matches!(chipset, Some("H610" | "H810")) || h.inventory.board_model.as_deref().is_some_and(older_locked_board) {
        mem.iter_mut().filter(|f| f.key == "hw:mem_speed").for_each(less_certain);
    }
    out.extend(mem);
    out.extend(drive_health(h.inventory));
    let has_ssd = h.inventory.disks.iter().any(|d| d.media.as_deref().is_some_and(|m| m.contains("SSD")));
    if let Ok(on) = h.platform.trim {
        out.extend(trim(on, has_ssd));
    }
    out.extend(free_space(&h.platform.volumes));
    out.extend(write_cache(&h.platform.write_caches));
    if let Ok(links) = &h.platform.net {
        out.extend(network(links, &h.facts.nics));
    }
    if let Some(w) = &h.platform.winhealth {
        out.extend(super::windows::evaluate(w));
    }
    if let Some(g) = &h.platform.gaming {
        out.extend(super::gaming::evaluate(g, h.facts));
    }
    if let Ok(p) = &h.platform.pagefile {
        let dumps_failed = h
            .platform
            .events
            .as_ref()
            .is_ok_and(|ev| ev.iter().any(|e| e.provider.eq_ignore_ascii_case("volmgr") && e.id == 161));
        out.push(pagefile(p, dumps_failed));
    }
    if let Ok(ev) = &h.platform.events {
        let now = crate::util::now();
        out.extend(super::events::evaluate(
            ev,
            &h.inventory.memory_modules,
            &h.platform.write_caches,
            &h.facts.gpus,
            now,
        ));
    }
    if let Ok(links) = &h.platform.pcie {
        let vram = |name: &str| {
            h.inventory.gpus.iter().find(|g| g.name.trim().eq_ignore_ascii_case(name.trim())).and_then(|g| g.vram_bytes)
        };
        out.extend(pcie_links_with(links, laptop, &vram));
    }
    out.extend(h.platform.monitors.iter().filter_map(monitor_caps));
    out.extend(h.platform.monitors.iter().filter_map(frame_cap));
    let gpus: Vec<String> = h.inventory.gpus.iter().map(|g| g.name.clone()).collect();
    out.extend(monitor_on_igpu(&h.platform.monitors, &gpus, h.facts.is_laptop() == Some(false)));
    out.extend(gpu_support(&h.inventory.gpus));
    out.extend(nvidia_log_writes(&h.facts.gpus));
    out.extend(handheld(h.inventory));
    out
}

/// GeForce drivers reported to keep writing a log to the drive while idle
/// (NVIDIA bug 7116722). NVIDIA lists it as fixed in 621.40; the 621.35
/// hotfix was reported not to stop it on every PC.
const NVIDIA_LOG_WRITES: [&str; 3] = ["621.14", "621.24", "621.35"];

/// Only for exactly these versions: a driver's age alone is never a finding.
fn nvidia_log_writes(gpus: &[crate::hw::GpuFacts]) -> Option<Finding> {
    let (g, v) = gpus.iter().filter(|g| g.vendor == crate::hw::GpuVendor::Nvidia).find_map(|g| {
        let v = g.driver_vendor_version.as_deref()?;
        NVIDIA_LOG_WRITES.contains(&v).then_some((g, v))
    })?;
    let mut f = base(
        "nvidia_log_writes",
        Area::Drivers,
        "NVIDIA driver with a known drive-writing bug",
        Severity::PotentialImprovement,
    );
    f.confidence = Some((
        Confidence::Likely,
        "The driver version is read from Windows. Not every PC with it is affected, and Warden didn't measure writes.",
    ));
    f.found = format!(
        "{} uses driver {v}. Some PCs with this version keep writing a log file to the drive, even when idle.",
        g.name.trim()
    );
    f.evidence = vec![
        "Reports range from about 3 to 30 GB an hour. NVIDIA lists the bug (7116722) as fixed in 621.40.".into(),
        if v == "621.35" {
            "621.35 was the first fix, but some people reported that the writes came back.".into()
        } else {
            "Reported for 621.14 and 621.24 in November 2026.".into()
        },
    ];
    f.why = "Constant writing wears an SSD for nothing. It isn't known to lower frame rates.".into();
    f.todo = Some(
        "Install NVIDIA's current driver from the NVIDIA app or its website. If a newer driver causes problems on \
         your PC, NVIDIA's website also has the earlier ones."
            .into(),
    );
    f.link = Some("https://www.nvidia.com/en-us/drivers/");
    f.validation = Some("After installing the driver, press Refresh. The finding should go away.".into());
    Some(f)
}

// ---------------------------------------------------------------------------
// Graphics driver support and handhelds (0.9.0)
// ---------------------------------------------------------------------------

/// The graphics maker's published support status for the card's chip. Only
/// from the exact PCI id and the maker's own notice: the driver's age or
/// version never produces this finding (owner rule; tested).
fn gpu_support(gpus: &[crate::sysinfo::GpuInfo]) -> Vec<Finding> {
    let mut out = Vec::new();
    for g in gpus {
        let Some(chip) = g.chip else { continue };
        let Some(n) = crate::knowledge::gpu_support::notice(chip.arch) else { continue };
        let id = g.pci.map(|(v, d, _)| format!("{v:04X}:{d:04X}")).unwrap_or_else(|| g.name.clone());
        let mut f = base(format!("gpu_support:{id}"), Area::Drivers, n.title, Severity::Informational);
        f.confidence = Some((
            Confidence::Confirmed,
            "The chip is identified from the card's PCI id; the support status is from the graphics maker's own \
             page.",
        ));
        f.found = format!("{} ({}, {}).", g.name.trim(), chip.codename, chip.arch.label());
        f.why = n.text.into();
        f.evidence = vec![format!("Source: {} ({}).", n.url, n.dated)];
        f.link = Some(n.url);
        out.push(f);
    }
    out
}

/// A handheld gaming PC Warden recognises: where its drivers come from.
fn handheld(inv: &crate::sysinfo::SystemInfo) -> Option<Finding> {
    let h = crate::knowledge::handheld::identify(
        inv.system_maker.as_deref(),
        inv.system_model.as_deref(),
        inv.board_maker.as_deref(),
        inv.board_model.as_deref(),
    )?;
    let mut f = base("handheld", Area::Drivers, format!("Handheld: drivers from {}", h.maker), Severity::Informational);
    f.confidence = Some((Confidence::Likely, "Recognised from the model names Windows reports."));
    f.found = format!("Windows reports a {} {}, a handheld gaming PC.", h.maker, h.name);
    f.why = format!(
        "AMD says its own Adrenalin driver package doesn't support handheld gaming devices and to get device \
         drivers from the device maker. {}'s drivers and BIOS updates for this model are the ones to use.",
        h.maker
    );
    f.evidence = vec![
        format!("Model code source: {}.", h.id_source),
        format!("AMD: {}", crate::knowledge::handheld::AMD_HANDHELD_NOTE),
    ];
    let mut todo = format!("Get graphics drivers and BIOS updates from {}'s support page for this model.", h.maker);
    if let Some(t) = h.tools {
        todo.push(' ');
        todo.push_str(t);
    }
    f.todo = Some(todo);
    f.link = Some(h.support_url.unwrap_or(crate::knowledge::handheld::AMD_HANDHELD_NOTE));
    Some(f)
}

// ---------------------------------------------------------------------------
// Processor
// ---------------------------------------------------------------------------

/// Windows 11's first build. Thread Director scheduling for hybrid CPUs is built for it.
const WINDOWS_11_BUILD: u32 = 22000;

/// Caches of different sizes mean 3D V-Cache only on a dual-CCD X3D: Ryzen AI
/// laptop chips have a smaller cache for their compact cores.
fn topology(t: &Topology, dual_x3d: bool, build: Option<u32>) -> Vec<Finding> {
    let mut out = Vec::new();
    let l3: Vec<String> = t.l3.iter().map(|c| format!("{} MB", c.size_bytes >> 20)).collect();
    let layout = match t.core_split() {
        Some((p, e)) => format!("{p} performance cores and {e} efficient cores, {} threads", t.threads()),
        None => format!("{} cores, {} threads", t.cores.len(), t.threads()),
    };
    let cache = match l3.len() {
        0 => String::new(),
        1 => format!(", one {} L3 cache", l3[0]),
        _ => format!(", {} L3 caches ({})", l3.len(), l3.join(", ")),
    };

    if let Some(big) = t.larger_l3().filter(|_| dual_x3d) {
        let per = t.cores_per_l3();
        let mut f = base("cpu_layout", Area::Processor, "Processor layout", Severity::Informational);
        f.found = format!(
            "{layout}{cache}. The {} cores sharing the {} cache have the 3D V-Cache.",
            per.get(big).copied().unwrap_or(0),
            l3[big]
        );
        f.why = "Most games run faster on the cores with the larger cache. AMD's 3D V-Cache driver and Game \
                 Bar steer games there; Competitive readiness checks that the driver is installed."
            .into();
        f.evidence = vec!["Cache layout from GetLogicalProcessorInformationEx.".into()];
        out.push(f);
    } else {
        let mut f = base("cpu_layout", Area::Processor, "Processor layout", Severity::Healthy);
        f.found = format!("{layout}{cache}.");
        f.why = "Read from Windows rather than guessed from the processor name, so the other checks use the real \
                 layout."
            .into();
        out.push(f);
    }

    if let (Some((p, e)), Some(b)) = (t.core_split(), build) {
        if b < WINDOWS_11_BUILD {
            let mut f =
                base("hybrid_win10", Area::Processor, "Hybrid processor on Windows 10", Severity::PotentialImprovement);
            f.confidence = Some((Confidence::Likely, INFERRED));
            f.found = format!("This processor has {p} performance and {e} efficient cores, and Windows is build {b}.");
            f.why = "Intel's Thread Director hints, which help Windows put game threads on performance cores, are \
                     used by Windows 11's scheduler. On Windows 10, game threads can run on efficient cores, which \
                     lowers frame rates in some games."
                .into();
            f.todo = Some("Consider Windows 11 on this PC. Warden doesn't change the Windows version.".into());
            f.link = Some("https://www.intel.com/content/www/us/en/support/articles/000097101/processors.html");
            out.push(f);
        }
    }
    out
}

const REVERT_PLAN_VALUE: &str = "Revert on Optimize > Tweaks puts back the value the plan had before.";

/// `dual_x3d`: a dual-CCD X3D processor, where AMD recommends Windows' Balanced
/// plan, so Warden's high-performance plan is never suggested.
fn cpu_power(p: &power::CpuPower, laptop: bool, dual_x3d: bool) -> Vec<Finding> {
    let mut out = Vec::new();
    // On laptops, limits can be deliberate (heat, noise, battery): reported, not flagged.
    let limit = if laptop { Severity::Informational } else { Severity::NeedsAttention };
    let where_to = "In Control Panel > Power Options > Change plan settings > Change advanced power settings > \
                    Processor power management.";
    let below_full = "Below 100%, Windows stops the processor from boosting, so it runs well under its rated speed in \
                      games. Some guides set 99% on purpose to stop boost for lower temperatures.";
    // Warden's corrections don't reach the performance cores' own values.
    let plan_defaults = "Control Panel doesn't list this value. \"Restore default settings for this plan\" in Control \
                         Panel > Power Options > Change plan settings resets it, together with every other change made \
                         to the plan.";
    let mut capped = false;

    if let Some(max) = p.fast_max_state.filter(|m| *m < 100) {
        capped = true;
        let mut f = base("cpu_fast_max_state", Area::Processor, "Maximum processor state (performance cores)", limit);
        f.found = format!("The active power plan limits the performance cores to {max}% when plugged in.");
        f.why = below_full.into();
        f.todo = Some(plan_defaults.into());
        f.tradeoffs = Some("Full speed means more heat and power use under load.".into());
        f.validation = Some(RECHECK_HW.into());
        out.push(f);
    }
    if let Some(max) = p.max_state.filter(|m| *m < 100) {
        capped = true;
        // Hybrid processors: this value is the efficiency cores'.
        let hybrid = p.fast_max_state.is_some();
        let severity = if hybrid && !laptop { Severity::PotentialImprovement } else { limit };
        let mut f = base("cpu_max_state", Area::Processor, "Maximum processor state", severity);
        let cores = if hybrid { "efficiency cores" } else { "processor" };
        f.found = format!("The active power plan limits the {cores} to {max}% when plugged in.");
        f.why = if hybrid {
            "Below 100%, these cores don't boost. Games run mainly on the performance cores, which have their own value."
        } else {
            below_full
        }
        .into();
        f.todo = Some(format!("Set Maximum processor state to 100%. {where_to}"));
        if !laptop {
            f.fix = Some(Fix::Tweak(crate::corrections::MAX_STATE));
            f.reversibility = Some(REVERT_PLAN_VALUE.into());
        }
        f.tradeoffs = Some("Full speed means more heat and power use under load.".into());
        f.validation = Some(RECHECK_HW.into());
        out.push(f);
    }
    if p.boost_mode == Some(0) {
        capped = true;
        let mut f = base("cpu_boost", Area::Processor, "Processor boost", limit);
        f.found = "Processor performance boost mode is Disabled in the active power plan.".into();
        f.why = "With boost disabled, the processor stays at its base clock, often far below what it reaches in \
                 games."
            .into();
        f.todo = Some(format!(
            "Set Processor performance boost mode to Enabled or Aggressive. The setting is hidden by default; \
             Windows' default plans already have it enabled. {where_to}"
        ));
        if !laptop && p.boost_default.is_some_and(|d| d != 0) {
            f.fix = Some(Fix::Tweak(crate::corrections::BOOST));
            f.reversibility = Some(REVERT_PLAN_VALUE.into());
        }
        f.validation = Some(RECHECK_HW.into());
        out.push(f);
    }
    if let Some(epp) = p.fast_epp.or(p.epp).filter(|e| *e >= 80) {
        // Laptops: reported, never corrected (as Recommendations and profiles).
        let severity = if laptop { Severity::Informational } else { Severity::PotentialImprovement };
        let mut f = base("cpu_epp", Area::Processor, "Energy performance preference", severity);
        f.confidence = Some((Confidence::Likely, READ_DIRECTLY));
        f.found = format!("The active power plan asks the processor to favour efficiency ({epp} on a 0 to 100 scale).");
        f.why = "High values make the processor slower to raise its clock speed, which can cost frame-time \
                 consistency. Windows' Balanced plan uses a lower value when plugged in."
            .into();
        match p.epp_default.filter(|d| *d < 80) {
            _ if laptop => {
                f.todo = Some(
                    "On a laptop this can be deliberate (battery life, heat, noise). If you want more speed when \
                     plugged in, choose Best performance in Settings > System > Power & battery, or a Windows \
                     default power plan."
                        .into(),
                );
            }
            _ if p.fast_epp.is_some() => f.todo = Some(plan_defaults.into()),
            Some(d) => {
                f.todo = Some(format!(
                    "Apply sets it back to Windows' default for this plan ({d}) and re-applies the plan."
                ));
                f.fix = Some(Fix::Tweak(crate::corrections::EPP));
                f.reversibility = Some(REVERT_PLAN_VALUE.into());
            }
            // AMD recommends Balanced on dual-CCD X3D: Warden's high-performance
            // plan (Experimental) is not suggested there.
            None if dual_x3d => {
                f.todo = Some(
                    "Switch to Windows' Balanced plan in Control Panel > Power Options (AMD's recommended plan \
                     for dual-CCD X3D processors)."
                        .into(),
                );
            }
            None => {
                f.todo = Some(
                    "Switch to a Windows default power plan, or Warden's power plan setting on \
                     Optimize > Tweaks."
                        .into(),
                );
                f.fix = Some(Fix::Open("performance"));
            }
        }
        f.validation = Some(RECHECK_HW.into());
        out.push(f);
    }
    if !capped && p.max_state.is_some() {
        let mut f = base("cpu_power", Area::Processor, "Processor power settings", Severity::Healthy);
        f.found = format!(
            "The active plan allows full speed when plugged in (maximum state {}%, boost {}).",
            p.max_state.unwrap_or(100),
            p.boost_mode.map(power::boost_label).unwrap_or("not reported").to_lowercase()
        );
        f.why = "Neither the maximum processor state nor the boost mode holds the processor back.".into();
        out.push(f);
    }
    if p.min_state == Some(100) {
        let mut f = base("cpu_min_state", Area::Processor, "Minimum processor state", Severity::Informational);
        f.found = "The active power plan keeps the processor at full speed even when idle.".into();
        f.why = "This is how High and Ultimate Performance plans behave on some systems. It uses more power and \
                 makes more heat at idle; modern processors raise their clocks within milliseconds anyway."
            .into();
        out.push(f);
    }
    if !laptop && p.aspm == Some(2) {
        let mut f = base("aspm", Area::Processor, "PCI Express power saving", Severity::Informational);
        f.found = "Link State Power Management is set to Maximum power savings in the active plan.".into();
        f.why = "PCI Express devices (graphics card, NVMe drives) save power in low-power link states. Waking a \
                 link takes microseconds, and no controlled test has shown an effect on games, so Warden only \
                 reports it."
            .into();
        f.evidence = vec![format!("Setting value: {}", power::aspm_label(2))];
        out.push(f);
    }
    out
}

/// Intel's guidance for Arc graphics cards (support article 000092564): Native
/// ASPM in the BIOS plus Link State Power Management at Maximum power savings
/// is how the card reaches its low idle power. On a PC with an Arc card the
/// `aspm` finding says so instead of presenting the setting as a question.
const ARC_ASPM_LINK: &str = "https://www.intel.com/content/www/us/en/support/articles/000092564/graphics.html";

fn aspm_on_arc(out: &mut [Finding]) {
    for f in out.iter_mut().filter(|f| f.key == "hw:aspm") {
        f.severity = Severity::Healthy;
        f.found = "Link State Power Management is set to Maximum power savings, which Intel recommends for Arc \
                   graphics cards."
            .into();
        f.why = "Intel's guidance for Arc cards: turn on Native ASPM in the BIOS and set Link State Power \
                 Management to Maximum power savings, so the card can drop to its low idle power. No controlled \
                 test has shown this setting affecting games. Keep it."
            .into();
        f.link = Some(ARC_ASPM_LINK);
    }
}

// ---------------------------------------------------------------------------
// Intel 13th/14th Gen desktop instability (Vmin shift)
// ---------------------------------------------------------------------------

/// Intel's recommended minimum microcode for the Vmin shift issue (support
/// article 000102331: "Microcode 0x12F or later").
const VMIN_FIXED: u32 = 0x12F;

/// A 13th or 14th Gen desktop processor Intel lists as affected: Core i7 and
/// i9, and i5 K/KF. Not affected per Intel: i5 non-K, i3, all mobile parts
/// (including HX), 12th Gen, Core Ultra. The generation comes from the
/// processor number (13xxx, 14xxx), not a "13th Gen" prefix: Windows can name
/// these parts without one ("Intel(R) Core(TM) i9-14900K").
pub(crate) fn vmin_affected(model: &str) -> bool {
    let up = model.to_ascii_uppercase();
    if !up.contains("INTEL") {
        return false;
    }
    let Some(i) = up.find("I5-").or_else(|| up.find("I7-")).or_else(|| up.find("I9-")) else { return false };
    let tier = &up[i..i + 2];
    let rest: String = up[i + 3..].chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    let suffix = &rest[digits.len()..];
    if digits.len() != 5 || !(digits.starts_with("13") || digits.starts_with("14")) {
        return false;
    }
    // Mobile suffixes (H, HX, U, P) are not affected.
    if suffix.contains('H') || suffix.contains('U') || suffix.contains('P') {
        return false;
    }
    match tier {
        "I7" | "I9" => true,
        _ => suffix.starts_with('K'),
    }
}

/// The microcode revision of an affected processor that doesn't have Intel's
/// fix yet. Shared with the BIOS guide, so both say the same.
pub(crate) fn vmin_outdated(cpu: Option<&crate::hw::CpuFacts>, revision: &Result<u32, String>) -> Option<u32> {
    let r = *revision.as_ref().ok()?;
    (r < VMIN_FIXED && vmin_affected(&cpu?.model)).then_some(r)
}

fn microcode(model: &str, revision: &Result<u32, String>) -> Option<Finding> {
    if !vmin_affected(model) {
        return None;
    }
    let link = "https://www.intel.com/content/www/us/en/support/articles/000102331/processors.html";
    let why = "Intel found that 13th and 14th Gen desktop processors can degrade over time from elevated \
               voltage (\"Vmin shift\"), causing crashes and instability. Microcode 0x12F or later, delivered in a \
               BIOS update, prevents it. It can't repair a processor that has already degraded.";
    match revision {
        Ok(r) if *r >= VMIN_FIXED => {
            let mut f = base("intel_vmin", Area::Processor, "Intel instability microcode", Severity::Healthy);
            f.found = format!("Microcode {r:#x} is loaded, which includes Intel's fix (0x12F or later).");
            f.why = why.into();
            f.link = Some(link);
            Some(f)
        }
        Ok(r) => {
            let mut f = base("intel_vmin", Area::Processor, "Intel instability fix missing", Severity::Critical);
            f.found = format!("This {model} runs microcode {r:#x}. Intel recommends 0x12F or later.");
            f.why = why.into();
            f.todo = Some(
                "Update the BIOS from your board maker's support page to a version with microcode \
                 0x12F or later, and use Intel Default Settings for power limits. Follow the maker's steps, stay on \
                 mains power, and have the BitLocker recovery key at hand if the drive is encrypted. An update resets \
                 BIOS settings. System > BIOS guide has more. Warden can't update the BIOS."
                    .into(),
            );
            f.fix = Some(Fix::Open("bios"));
            f.evidence = vec!["Microcode revision from the processor's registry entry (Update Revision).".into()];
            f.tradeoffs =
                Some("Some boards lower power limits with the update; that's Intel's intended behaviour.".into());
            f.link = Some(link);
            f.validation = Some(RECHECK_HW.into());
            Some(f)
        }
        Err(e) => {
            let mut f = base("intel_vmin", Area::Processor, "Intel instability microcode", Severity::UnableToVerify);
            f.found = "This processor is in Intel's list for the Vmin shift issue, but Warden couldn't read the \
                       microcode revision."
                .into();
            f.evidence = vec![e.clone()];
            f.why = why.into();
            f.todo =
                Some("Check that your BIOS includes microcode 0x12F or later (the BIOS release notes say).".into());
            f.link = Some(link);
            Some(f)
        }
    }
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

const DIMM: u64 = 8;
const SODIMM: u64 = 12;

/// The channel letter from the slot labels firmware reports ("P0 CHANNEL A",
/// "DIMM_A2", "DIMMB1", "ChannelA-DIMM0", "Controller0-ChannelB-DIMM1").
/// None when the labels name different channels (ambiguous).
pub(crate) fn channel_of(m: &MemoryModule) -> Option<char> {
    let mut named: Option<char> = None;
    for label in [&m.bank_label, &m.device_locator].into_iter().flatten() {
        let up = label.to_ascii_uppercase();
        if let Some(i) = up.find("CHANNEL") {
            let rest = up[i + 7..].trim_start_matches([' ', '_', '-']);
            if let Some(c) = rest.chars().next().filter(char::is_ascii_uppercase) {
                match named {
                    Some(prev) if prev != c => return None,
                    _ => named = Some(c),
                }
            }
        }
    }
    // "DIMM_A2", "DIMMB1", "DIMM A1": a letter then a digit after DIMM.
    let dimm = m.device_locator.as_deref().and_then(|l| {
        let up = l.to_ascii_uppercase();
        let i = up.find("DIMM")?;
        let mut rest = up[i + 4..].trim_start_matches([' ', '_', '-']).chars();
        match (rest.next(), rest.next()) {
            (Some(c), Some(d)) if c.is_ascii_uppercase() && d.is_ascii_digit() => Some(c),
            _ => None,
        }
    });
    match (named, dimm) {
        (Some(a), Some(b)) if a != b => None,
        (Some(a), _) => Some(a),
        (None, b) => b,
    }
}

/// One memory channel: the memory controller when the labels name one
/// ("Controller0-ChannelA-DIMM0", common on Intel DDR5 boards, where both
/// controllers have a "channel A"), and the channel letter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ChannelId {
    pub controller: Option<u32>,
    pub letter: char,
}

impl ChannelId {
    fn name(&self) -> String {
        match self.controller {
            Some(c) => format!("controller {c} channel {}", self.letter),
            None => self.letter.to_string(),
        }
    }
}

/// The memory controller number in a slot label ("Controller1-ChannelA").
/// Err when the two labels name different controllers.
fn controller_of(m: &MemoryModule) -> Result<Option<u32>, ()> {
    let mut found: Option<u32> = None;
    for label in [&m.bank_label, &m.device_locator].into_iter().flatten() {
        let up = label.to_ascii_uppercase();
        let Some(i) = up.find("CONTROLLER") else { continue };
        let digits: String =
            up[i + 10..].trim_start_matches([' ', '_', '-']).chars().take_while(char::is_ascii_digit).collect();
        let Ok(n) = digits.parse::<u32>() else { return Err(()) };
        match found {
            Some(prev) if prev != n => return Err(()),
            _ => found = Some(n),
        }
    }
    Ok(found)
}

/// The distinct channels the modules sit in, or None when the labels don't
/// say it unambiguously (a module without a channel, a controller named on
/// some modules but not others, or labels that disagree).
pub(crate) fn channels_of(mods: &[MemoryModule]) -> Option<Vec<ChannelId>> {
    let mut ids = Vec::with_capacity(mods.len());
    for m in mods {
        let letter = channel_of(m)?;
        let controller = controller_of(m).ok()?;
        ids.push(ChannelId { controller, letter });
    }
    let named = ids.iter().filter(|i| i.controller.is_some()).count();
    if named != 0 && named != ids.len() {
        return None;
    }
    ids.sort_unstable();
    ids.dedup();
    Some(ids)
}

/// Standard DDR4 and DDR5 speeds, so timings in part numbers aren't taken for speeds.
const SPEEDS: [u32; 31] = [
    2133, 2400, 2666, 2800, 2933, 3000, 3200, 3466, 3600, 3733, 3800, 4000, 4133, 4266, 4400, 4600, 4800, 5200, 5600,
    6000, 6200, 6400, 6600, 6800, 7000, 7200, 7600, 8000, 8200, 8400, 8800,
];

/// A kit's rated speed from its part number, when the part number states it
/// in a recognisable form. `None` when it doesn't, or when it's ambiguous.
pub(crate) fn rated_from_part(part: &str) -> Option<u32> {
    let up = part.to_ascii_uppercase();
    let b = up.as_bytes();
    let mut found: Vec<u32> = Vec::new();
    let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
    for i in 0..b.len() {
        // Four digits standing alone: "F5-6000J3038F16G", "CMK32GX5M2B5600C36", "UD5-6000".
        if (i == 0 || !digit(i - 1)) && (0..4).all(|k| digit(i + k)) && !digit(i + 4) {
            let v: u32 = up[i..i + 4].parse().ok()?;
            if SPEEDS.contains(&v) {
                found.push(v);
            }
        }
        // Two digits for hundreds: Kingston "KF560C36", HyperX "HX432C16", Crucial "BL8G32C16", "CP16G60C36".
        let short = |p: usize| {
            (digit(p) && digit(p + 1) && b.get(p + 2) == Some(&b'C'))
                .then(|| up[p..p + 2].parse::<u32>().ok().map(|v| v * 100))
                .flatten()
        };
        // Bytes, not text: a part number can hold other characters, and
        // cutting one in half would panic.
        let prefix = &b[i..];
        if [b"KF4", b"KF5", b"HX4", b"HX5"].iter().any(|p| prefix.starts_with(*p)) && i + 3 < b.len() {
            if let Some(v) = short(i + 3).filter(|v| SPEEDS.contains(v)) {
                found.push(v);
            }
        }
        if b[i] == b'G' && i > 0 && digit(i - 1) {
            if let Some(v) = short(i + 1).filter(|v| SPEEDS.contains(v)) {
                found.push(v);
            }
        }
    }
    found.sort_unstable();
    found.dedup();
    (found.len() == 1).then(|| found[0])
}

fn ddr_name(t: Option<u64>) -> Option<&'static str> {
    match t? {
        26 => Some("DDR4"),
        34 => Some("DDR5"),
        _ => None,
    }
}

fn memory(mods: &[MemoryModule]) -> Vec<Finding> {
    let mut out = Vec::new();
    if mods.is_empty() {
        return out;
    }
    out.extend(channels(mods));
    out.extend(speed(mods));

    let caps: Vec<u64> = mods.iter().filter_map(|m| m.capacity).collect();
    let parts: Vec<&str> = mods.iter().filter_map(|m| m.part_number.as_deref()).collect();
    let mixed_cap = caps.windows(2).any(|w| w[0] != w[1]);
    let mixed_part = parts.len() == mods.len() && parts.windows(2).any(|w| !w[0].eq_ignore_ascii_case(w[1]));
    if mods.len() > 1 && (mixed_cap || mixed_part) {
        let mut f = base("mem_mixed", Area::Memory, "Mixed memory modules", Severity::Informational);
        f.confidence = Some((Confidence::Confirmed, FIRMWARE_REPORTED));
        f.found = "The installed modules aren't identical (different capacities or part numbers).".into();
        f.why = "Mixed modules usually work, but the system runs all of them at settings the slowest one \
                 supports, and EXPO or XMP profiles are only tested for matched kits. If you see instability, \
                 test with a matched kit."
            .into();
        f.evidence = mods.iter().map(module_line).collect();
        out.push(f);
    }
    out
}

/// Why memory below its rating isn't a problem to fix on a laptop. Shared with
/// the BIOS guide.
pub(crate) const LAPTOP_MEMORY_NOTE: &str =
    "On most laptops the maker or the processor sets the memory speed, and the BIOS has no EXPO or XMP profile to \
     turn on.";

/// Older Intel boards whose chipset doesn't let memory run above the
/// processor's own speed, so a faster kit there may already run as fast as it
/// can. Only lowers the finding; nothing says so to the user.
fn older_locked_board(model: &str) -> bool {
    const LOCKED: [&str; 13] =
        ["H110", "B150", "H170", "B250", "H270", "H310", "B360", "B365", "H370", "H410", "B460", "H470", "H510"];
    model
        .to_ascii_uppercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|t| LOCKED.iter().any(|c| t.strip_prefix(c).is_some_and(|r| !r.starts_with(|d: char| d.is_ascii_digit()))))
}

/// A problem Warden isn't sure enough about to put on Overview: listed on
/// Diagnostics as something that may help.
fn less_certain(f: &mut Finding) {
    if f.severity == Severity::NeedsAttention {
        f.severity = Severity::PotentialImprovement;
    }
}

/// Does the part number show a latency that only a profile reaches? Speeds
/// such as DDR4-3200 and DDR5-5600 are sold with and without one: standard
/// DDR4-3200 is CL20 to 24, DDR5-5600 CL46, DDR5-6400 CL52.
fn profile_latency(part: &str, rated: u32) -> bool {
    let up = part.to_ascii_uppercase();
    let shown = |prefixes: &[&str], cl: std::ops::RangeInclusive<u32>| {
        cl.into_iter().any(|cl| prefixes.iter().any(|p| up.contains(&format!("{p}{cl}"))))
    };
    match rated {
        3200 => shown(&["3200C", "3200HC", "432C", "G32C"], 14..=18),
        5600 => shown(&["5600C", "5600HC", "5600J", "5600U", "556C", "G56C"], 28..=36),
        6400 => shown(&["6400C", "6400HC", "6400J", "6400U", "564C", "G64C"], 28..=40),
        _ => false,
    }
}

/// Clearly a kit with a profile that is off: matching desktop modules, sold
/// above every standard speed or with a latency only a profile reaches. Mixed
/// or partly unread modules may be held back by one of them.
fn surely_a_profile_kit(mods: &[MemoryModule]) -> bool {
    let Some(part) = mods.first().and_then(|m| m.part_number.as_deref()) else { return false };
    let ddr5 = mods[0].mem_type == Some(34);
    rated_from_part(part).is_some_and(|r| {
        // DDR5-6400 also exists as standard memory.
        let above = !standard_speed(mods[0].mem_type, r) && !(ddr5 && r == 6400);
        above || profile_latency(part, r)
    }) && mods
        .iter()
        .all(|m| m.form_factor == Some(DIMM) && m.part_number.as_deref().is_some_and(|p| p.trim() == part.trim()))
}

/// The memory findings, worded for a laptop: no slot names, no "unplug it" and
/// no memory profile, which few laptops offer.
fn memory_on_a_laptop(f: &mut Finding) {
    if f.todo.is_none() {
        return;
    }
    match f.key.as_str() {
        "hw:mem_channels" => {
            f.todo = Some(
                "Check your laptop's manual for a second memory slot and which memory fits it. Some laptops have only \
                 one, or memory that can't be changed. Opening it means disconnecting the battery first, so if you \
                 haven't done that before, let a repair shop do it."
                    .into(),
            );
        }
        "hw:mem_speed" => {
            f.severity = Severity::Informational;
            f.why = LAPTOP_MEMORY_NOTE.into();
            f.todo = None;
            f.tradeoffs = None;
            f.validation = None;
        }
        _ => {}
    }
}

fn module_line(m: &MemoryModule) -> String {
    let slot = m.device_locator.as_deref().or(m.bank_label.as_deref()).unwrap_or("Unknown slot");
    let size = m.capacity.map(|c| format!("{} GB", c >> 30)).unwrap_or_else(|| "unknown size".into());
    let part = m.part_number.as_deref().unwrap_or("no part number");
    let speed = m.configured_mts.map(|s| format!(", {s} MT/s")).unwrap_or_default();
    format!("{slot}: {size}, {part}{speed}")
}

fn channels(mods: &[MemoryModule]) -> Option<Finding> {
    // Soldered or unknown memory: the layout is fixed by the design and the
    // labels don't describe slots, so it isn't judged.
    if !mods.iter().all(|m| matches!(m.form_factor, Some(DIMM) | Some(SODIMM))) {
        return None;
    }
    let evidence: Vec<String> = mods.iter().map(module_line).collect();
    let fix_text = "Install a second, identical module, or move the modules to the slots the motherboard manual \
                    names for two modules (usually A2 and B2). Turn the PC off and unplug it first.";
    let why_single = "One memory channel halves the bandwidth the processor has. How much games lose depends on the \
                      processor and the game: about 3% on average on a Ryzen 7 9800X3D, whose large cache hides \
                      much of it, but on a Ryzen 7 7700X3D two games' 1% lows were 17% and 24% higher with two \
                      modules. On a Core Ultra 9 285K, one game's 1% lows were 28% higher with two modules (which \
                      also doubled the memory), while another barely changed.";
    if mods.len() == 1 {
        let mut f = base("mem_channels", Area::Memory, "Single-channel memory", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Confirmed, FIRMWARE_REPORTED));
        // A virtual machine reports its memory as one module, without a real
        // part number.
        let part = mods[0].part_number.as_deref().unwrap_or("").trim().to_ascii_uppercase();
        if part.is_empty() || part == "NONE" || part.starts_with("VMW") {
            less_certain(&mut f);
        }
        f.found = "One memory module is installed, so memory runs in single-channel mode.".into();
        f.why = why_single.into();
        f.todo = Some(fix_text.into());
        f.evidence = evidence;
        f.validation = Some(RECHECK_HW.into());
        return Some(f);
    }
    let Some(ids) = channels_of(mods) else {
        let mut f = base("mem_channels", Area::Memory, "Memory channels", Severity::UnableToVerify);
        f.found = format!(
            "{} modules are installed, but the slot names the firmware reports don't say clearly which channel each \
             is in.",
            mods.len()
        );
        f.why = "Two or more modules usually run in dual channel when they're in the slots the motherboard manual \
                 recommends."
            .into();
        f.evidence = evidence;
        return Some(f);
    };
    if ids.len() == 1 {
        let mut f = base("mem_channels", Area::Memory, "Memory in one channel", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Likely, FIRMWARE_REPORTED));
        f.found = format!("All {} modules report channel {}.", mods.len(), ids[0].name());
        f.why = why_single.into();
        f.todo = Some(fix_text.into());
        f.evidence = evidence;
        f.validation = Some(RECHECK_HW.into());
        return Some(f);
    }
    let mut f = base("mem_channels", Area::Memory, "Memory channels", Severity::Healthy);
    f.confidence = Some((Confidence::Confirmed, FIRMWARE_REPORTED));
    let names: Vec<String> = ids.iter().map(ChannelId::name).collect();
    f.found = format!("{} modules across channels {}.", mods.len(), names.join(" and "));
    f.why = "Memory runs with more than one channel, so the processor gets the full bandwidth.".into();
    f.evidence = evidence;
    Some(f)
}

/// The speed the memory runs at (slowest module) and the speed it is rated
/// for, when the part numbers or the modules' reports show one. Shared with
/// the BIOS guide, so both judge EXPO/XMP the same way.
pub(crate) fn running_and_rated(mods: &[MemoryModule]) -> Option<(u32, Option<u32>)> {
    let running = mods.iter().filter_map(|m| m.configured_mts).min()?;
    // Most of Crucial's "CT" parts are standard-speed memory without a
    // profile: their speed is what they can do, not something to turn on. The
    // desktop DDR5-5600 ones (CT16G56C46U5) do have XMP and EXPO.
    let plain = |p: &str| {
        let p = p.trim().to_ascii_uppercase();
        p.starts_with("CT") && !(p.contains("G56C46U"))
    };
    let from_parts: Vec<u32> = mods
        .iter()
        .filter_map(|m| m.part_number.as_deref())
        .filter_map(|p| rated_from_part(p).filter(|r| !plain(p) || *r <= running))
        .collect();
    // A reported speed is evidence of a rating only when it's above the
    // running speed and isn't a standard speed: standard memory reports its
    // own maximum, which the processor or board may not reach, and there is
    // no profile to turn on.
    let reported = mods
        .iter()
        .filter_map(|m| m.speed_mts.filter(|s| !standard_speed(m.mem_type, *s)))
        .max()
        .filter(|s| *s > running);
    Some((running, from_parts.iter().copied().min().into_iter().chain(reported).max()))
}

/// Speeds memory runs at without an EXPO or XMP profile. Soldered laptop
/// memory (LPDDR) never has one.
fn standard_speed(mem_type: Option<u64>, mts: u32) -> bool {
    match mem_type {
        Some(34) => matches!(mts, 3200 | 3600 | 4000 | 4400 | 4800 | 5200 | 5600),
        Some(26) | None => matches!(mts, 1600 | 1866 | 2133 | 2400 | 2666 | 2667 | 2933 | 3200),
        Some(_) => true,
    }
}

/// The speed AMD lists for four DDR5 modules (Ryzen 7 9800X3D: 3600 with four,
/// 5600 with two). The lowest such rating Warden knows, used for every processor.
const FOUR_DDR5_MTS: u32 = 3600;

/// Why four DDR5 modules below their rating aren't a problem. Shared with the
/// BIOS guide.
pub(crate) const FOUR_DDR5_NOTE: &str =
    "That is normal: processors usually support a lower speed with four DDR5 modules than with two (AMD lists \
     DDR5-3600 with four on the Ryzen 7 9800X3D), and four often aren't stable at their full rated speed.";

/// Four DDR5 modules at or above the speed processors support for four: below
/// the kit's rating isn't something to fix. Shared with the BIOS guide.
pub(crate) fn four_ddr5_at_supported_speed(mods: &[MemoryModule]) -> bool {
    mods.len() == 4
        && mods.iter().all(|m| m.mem_type == Some(34))
        && running_and_rated(mods).is_some_and(|(running, _)| running >= FOUR_DDR5_MTS)
}

/// Below the rated speed by more than rounding.
pub(crate) fn below_rated(running: u32, rated: u32) -> bool {
    running + 100 < rated
}

/// Above the rated speed by more than rounding: overclocked by hand.
pub(crate) fn above_rated(running: u32, rated: u32) -> bool {
    below_rated(rated, running)
}

fn speed(mods: &[MemoryModule]) -> Option<Finding> {
    let (running, rated) = running_and_rated(mods)?;
    let kind = ddr_name(mods[0].mem_type);
    let label = kind.map(|k| format!("{k}-")).unwrap_or_default();
    let evidence: Vec<String> = mods.iter().map(module_line).collect();

    match rated {
        Some(r) if below_rated(running, r) && four_ddr5_at_supported_speed(mods) => {
            let mut f = base("mem_speed", Area::Memory, "Memory speed with four modules", Severity::Informational);
            f.confidence = Some((Confidence::Likely, FIRMWARE_REPORTED));
            f.found = format!("Four memory modules run at {running} MT/s; they indicate {label}{r}.");
            f.why = FOUR_DDR5_NOTE.into();
            f.evidence = evidence;
            Some(f)
        }
        Some(r) if below_rated(running, r) => {
            let mut f = base("mem_speed", Area::Memory, "Memory below its rated speed", Severity::NeedsAttention);
            f.confidence = Some((
                Confidence::Likely,
                "The rating is taken from the part number or the speed the module reports; Warden can't read \
                 the kit's profile directly.",
            ));
            f.found = format!("Memory runs at {running} MT/s; the modules indicate {label}{r}.");
            f.why = "Kits rated above the standard speed need their EXPO (AMD) or XMP (Intel) profile turned on in \
                     the BIOS. Without it they run at the slower standard speed. In CPU-heavy games that usually \
                     costs a few percent of the frame rate, more in some, and least on processors with 3D V-Cache."
                .into();
            f.todo = Some(
                "In the BIOS, enable the memory profile: EXPO or XMP (ASUS: AI Overclock Tuner or D.O.C.P., MSI: \
                 A-XMP or EXPO, Gigabyte: XMP/EXPO Profile, ASRock: DRAM Profile). System > BIOS guide shows \
                 the menu from your board maker's manual where Warden has it. Warden can't change BIOS settings."
                    .into(),
            );
            f.tradeoffs = Some(
                "The profile is an overclock the kit is sold for. If the PC becomes unstable, turn it off again or \
                 update the BIOS. On an AMD processor, a profile above the processor's official memory speed voids \
                 AMD's product warranty, AMD says, even when an AMD feature such as EXPO turns it on. Intel says XMP \
                 beyond its specifications may void the processor's warranty. On a Ryzen 7000 processor, install a \
                 BIOS from late 2023 or newer first: the updates address possible damage to these processors."
                    .into(),
            );
            f.evidence = evidence;
            f.validation = Some(RECHECK_HW.into());
            if !surely_a_profile_kit(mods) {
                less_certain(&mut f);
            }
            Some(f)
        }
        Some(r) => {
            let mut f = base("mem_speed", Area::Memory, "Memory speed", Severity::Healthy);
            f.confidence = Some((Confidence::Likely, FIRMWARE_REPORTED));
            if above_rated(running, r) {
                f.found = format!("Memory runs at {running} MT/s, faster than its rated {label}{r}.");
                f.why = "That is a manual overclock. It's fine as long as the PC is stable.".into();
            } else {
                f.found = format!("Memory runs at {running} MT/s, its rated {label}{r}.");
                f.why = "The memory runs at the speed it's sold for.".into();
            }
            f.evidence = evidence;
            Some(f)
        }
        None => {
            let mut f = base("mem_speed", Area::Memory, "Memory speed", Severity::Informational);
            f.confidence = Some((Confidence::Confirmed, FIRMWARE_REPORTED));
            f.found = format!("Memory runs at {running} MT/s. Warden couldn't tell the modules' rated speed.");
            f.why = "If your kit is sold with a higher speed, its EXPO or XMP profile in the BIOS enables it.".into();
            f.evidence = evidence;
            Some(f)
        }
    }
}

/// Write caching off on an internal drive. USB and removable drives are skipped:
/// Windows turns it off there on purpose.
fn write_cache(caches: &[WriteCache]) -> Option<Finding> {
    let internal: Vec<&WriteCache> = caches.iter().filter(|c| !c.removable).collect();
    if internal.is_empty() {
        return None;
    }
    let name = |c: &WriteCache| c.model.clone().unwrap_or_else(|| format!("Drive {}", c.drive));
    let off: Vec<String> = internal.iter().filter(|c| !c.enabled).map(|c| name(c)).collect();
    if off.is_empty() {
        let mut f = base("write_cache", Area::Storage, "Drive write caching", Severity::Healthy);
        f.found =
            format!("Write caching is on for {}.", internal.iter().map(|c| name(c)).collect::<Vec<_>>().join(", "));
        f.why = "Windows' default for internal drives.".into();
        return Some(f);
    }
    let mut f = base("write_cache", Area::Storage, "Drive write caching is off", Severity::PotentialImprovement);
    f.confidence = Some((Confidence::Confirmed, "Reported by the drive's storage driver."));
    f.found = format!("Write caching is off for {}.", off.join(", "));
    f.why = "Without the cache every write waits for the drive, which slows game installs, updates and shader \
             cache writes, sometimes many times over on SATA drives. It is sometimes turned off on purpose on PCs \
             without reliable power."
        .into();
    f.todo = Some(
        "Device Manager > Disk drives > the drive > Policies > Enable write caching on the device. Leave it off if \
         the PC often loses power unexpectedly."
            .into(),
    );
    f.validation = Some(RECHECK_HW.into());
    Some(f)
}

// ---------------------------------------------------------------------------
// PCI Express links
// ---------------------------------------------------------------------------

const LINK_CAUSES: &str = "Common causes: a slot wired for fewer lanes (many second x16-size slots are), lanes \
                           shared with an M.2 slot or another card (the motherboard manual lists which), a riser \
                           cable, or a card that isn't fully seated. Warden can't tell which from Windows.";

/// Cards with this much video memory or less fall back on system memory over
/// PCIe in more games, so they lose far more on a narrow link: an RTX 5060 Ti
/// 8 GB lost about 14% on average when its link bandwidth was halved, while
/// 12 GB and larger cards lose about 0-4% (ComputerBase via 3DNews; GN;
/// TechPowerUp; adversarial review 2026-12-16). 8 GiB plus driver rounding.
const LOW_VRAM_BYTES: u64 = 8 * 1024 * 1024 * 1024 + 512 * 1024 * 1024;

#[cfg(test)]
fn pcie_links(links: &[PcieLink], laptop: bool) -> Vec<Finding> {
    pcie_links_with(links, laptop, &|_| None)
}

/// Width is judged only for slot links (directly under a root port) and only
/// on desktops; speed never, because it drops at idle by design. `vram` gives
/// a graphics card's video memory by device name, when known.
fn pcie_links_with(links: &[PcieLink], laptop: bool, vram: &dyn Fn(&str) -> Option<u64>) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut full = Vec::new();
    for l in links {
        let label = l.drive.clone().unwrap_or_else(|| l.name.clone());
        let Some((cur, max)) = l.narrower_than_capable() else {
            if l.attach == Attach::RootPort && l.current_width.is_some() {
                full.push(format!("{label}: {} lanes", l.current_width.unwrap_or(0)));
            }
            continue;
        };
        if laptop {
            continue;
        }
        let evidence = vec![
            format!("In use: x{cur}. The device supports x{max}."),
            "Read at whatever load the PC had; only the lane count is judged, because link speed drops at idle \
             by design."
                .into(),
        ];
        let low_vram = l.kind == LinkKind::Graphics && vram(&l.name).is_some_and(|v| v <= LOW_VRAM_BYTES);
        // A native x8 card (RTX 4060, RX 7600, Arc B580) stuck at x1 or x2 is
        // as limited as an x16 card at x4; Intel forum users report B580 cards
        // linking at x1.
        let starved = cur <= 2 || (cur <= 4 && (max >= 16 || low_vram));
        let f = match l.kind {
            LinkKind::Graphics if starved => {
                let mut f = base(
                    format!("pcie:{}", l.name),
                    Area::Gaming,
                    "Graphics card on few PCIe lanes",
                    Severity::NeedsAttention,
                );
                f.confidence = Some((Confidence::Likely, "The lane count is read directly; the cause can't be."));
                f.found = format!("{label} is connected with {cur} PCIe lanes; it supports {max}.");
                f.why = format!(
                    "With so few lanes, transfers between the processor and the graphics card slow down, which \
                     lowers frame rates and 1% lows in many games, most on cards with 8 GB of video memory or \
                     less. {LINK_CAUSES}"
                );
                f.todo = Some(
                    "Check the motherboard manual for the main graphics slot (usually the top x16 slot, wired to \
                     the processor) and that nothing shares its lanes. Turn the PC off and unplug it before moving \
                     the card."
                        .into(),
                );
                f.validation = Some(RECHECK_HW.into());
                f
            }
            LinkKind::Graphics if low_vram => {
                let mut f = base(
                    format!("pcie:{}", l.name),
                    Area::Gaming,
                    "Graphics card PCIe lanes",
                    Severity::PotentialImprovement,
                );
                f.confidence = Some((Confidence::Likely, "The lane count is read directly; the cause can't be."));
                f.found = format!(
                    "{label} is connected with {cur} PCIe lanes; it supports {max}. It has 8 GB of video memory or \
                     less."
                );
                f.why = format!(
                    "Cards with 8 GB or less spill over into system memory in more games, so they lose much more on a \
                     narrower link: tests measured double-digit drops on 8 GB cards when link bandwidth was halved, \
                     against 0-4% for cards with 12 GB or more. {LINK_CAUSES}"
                );
                f.validation = Some(RECHECK_HW.into());
                f
            }
            LinkKind::Graphics => {
                let mut f =
                    base(format!("pcie:{}", l.name), Area::Gaming, "Graphics card PCIe lanes", Severity::Informational);
                f.found = format!("{label} is connected with {cur} PCIe lanes; it supports {max}.");
                f.why = format!(
                    "Half the lanes usually costs about 0-4% in games on cards with 12 GB of video memory or more, \
                     more on cards with less. Some platforms give the graphics slot 8 lanes by design. {LINK_CAUSES}"
                );
                f
            }
            LinkKind::Nvme => {
                let mut f = base(
                    format!("pcie:{}", l.name),
                    Area::Storage,
                    format!("PCIe lanes: {label}"),
                    Severity::Informational,
                );
                f.found = format!("{label} is connected with {cur} PCIe lanes; it supports {max}.");
                f.why = format!(
                    "Fewer lanes lower the drive's top transfer speed, which mostly shows in large file copies, \
                     less in game loading. {LINK_CAUSES}"
                );
                f
            }
        };
        let mut f = f;
        f.evidence = evidence;
        out.push(f);
    }
    if !full.is_empty() {
        let mut f = base("pcie", Area::Gaming, "PCI Express lanes", Severity::Healthy);
        f.found = format!("{}.", full.join("; "));
        f.why = "These devices use every lane they support.".into();
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------------------
// Monitor capability versus what Windows offers
// ---------------------------------------------------------------------------

/// Effective video data rates (Gbit/s) of link generations where a limit is
/// well defined: HDMI 2.0 (18 Gbit/s TMDS, 8b/10b) and DisplayPort 1.2 (HBR2,
/// 4 lanes, 8b/10b). Newer links and DSC raise these, so crossing one of them
/// is only "consistent with" an older link, never proof.
const HDMI_20_GBPS: f64 = 14.4;
const DP_12_GBPS: f64 = 17.28;

/// Uncompressed RGB data rate of a timing.
fn data_rate_gbps(pixel_clock_khz: u64, bits_per_color: u32) -> f64 {
    pixel_clock_khz as f64 * 1000.0 * (bits_per_color * 3) as f64 / 1e9
}

pub(crate) fn monitor_caps(m: &MonitorCaps) -> Option<Finding> {
    // Duplicated displays share the modes both can show: a slower one limits
    // the other, not its cable or port.
    if m.duplicated {
        return None;
    }
    let edid = m.edid.as_ref().ok()?;
    let top = edid.max_at_native()?;
    // Compared only at the native resolution: other resolutions have other limits.
    if m.resolution.is_none() || m.resolution != m.native || m.native != Some((top.width, top.height)) {
        return None;
    }
    let offered = m.offered.iter().copied().fold(None, |a: Option<f64>, r| Some(a.map_or(r, |a| a.max(r))))?;
    let res = format!("{}x{}", top.width, top.height);
    if top.refresh_hz <= offered + 2.0 {
        let mut f = base(
            format!("monitor:{}", m.label),
            Area::Display,
            format!("Refresh available: {}", m.label),
            Severity::Healthy,
        );
        f.found = format!(
            "Windows offers up to {:.0} Hz at {res}, the highest the monitor advertises here.",
            offered.round()
        );
        f.why = "The graphics card and cable carry everything the monitor asks for on this input. Some monitors \
                 allow less over HDMI than over DisplayPort, or need an overclock option in their own menu: if yours \
                 is sold as faster, check its manual."
            .into();
        f.evidence = vec![format!("Highest refresh in the monitor's EDID at {res}: {:.0} Hz.", top.refresh_hz)];
        return Some(f);
    }
    // A laptop's own panel has no cable to check: the driver or the maker's
    // app decides what it offers.
    if m.connection.as_deref().is_some_and(|c| c.starts_with("Internal")) {
        return None;
    }
    let bpc = m.bits_per_color.unwrap_or(8).max(6);
    let need = data_rate_gbps(top.pixel_clock_khz, bpc);
    // The offered mode's rate, scaled from the monitor's timing (same blanking assumed).
    let have = need * offered / top.refresh_hz;
    let conn = m.connection.as_deref().unwrap_or("");
    let consistent = if conn.contains("HDMI") && need > HDMI_20_GBPS && have <= HDMI_20_GBPS {
        Some(format!(
            "The monitor's {:.0} Hz mode needs about {need:.1} Gbit/s, more than HDMI 2.0 carries ({HDMI_20_GBPS} \
             Gbit/s), while the offered {:.0} Hz fits. That is consistent with an HDMI 2.0 link somewhere: the \
             graphics card's port, the cable, or the monitor's input.",
            top.refresh_hz.round(),
            offered.round()
        ))
    } else if conn.contains("DisplayPort") && need > DP_12_GBPS && have <= DP_12_GBPS {
        Some(format!(
            "The monitor's {:.0} Hz mode needs about {need:.1} Gbit/s, more than DisplayPort 1.2 carries \
             ({DP_12_GBPS} Gbit/s) without compression, while the offered {:.0} Hz fits. That is consistent with \
             the link running at DisplayPort 1.2 speed: an older cable, an adapter, or a DisplayPort version \
             option in the monitor's menu.",
            top.refresh_hz.round(),
            offered.round()
        ))
    } else {
        None
    };
    let mut f = base(
        format!("monitor:{}", m.label),
        Area::Display,
        format!("Refresh limited: {}", m.label),
        Severity::NeedsAttention,
    );
    f.confidence = Some((
        Confidence::Likely,
        "The monitor's capabilities come from its EDID, checked against the identity Windows reports. The cause \
         of the limit can't be read.",
    ));
    f.found = format!(
        "The monitor advertises {:.0} Hz at {res}, but Windows offers at most {:.0} Hz.",
        top.refresh_hz.round(),
        offered.round()
    );
    f.why = "Something between the graphics card and the monitor can't carry the monitor's fastest mode, so \
             games can't use it."
        .into();
    f.evidence = vec![
        format!("Connection: {}.", if conn.is_empty() { "not reported" } else { conn }),
        format!("Colour depth: {bpc} bits per channel."),
    ];
    f.evidence.extend(consistent.clone());
    f.todo = Some(if consistent.is_some() {
        "Use a cable certified for the monitor's top mode (DisplayPort 1.4 or newer, or HDMI 2.1 \"Ultra High \
         Speed\"), connect directly to the graphics card without adapters, and check the monitor's menu for an \
         input version or overclock option."
            .into()
    } else {
        "Possible causes: the cable or adapter, the graphics card's port, a monitor menu option (input version or \
         overclock mode), or the driver. Try a certified cable directly to the graphics card, and check the \
         monitor's menu. Warden can't tell which one it is."
            .into()
    });
    f.validation = Some(
        "After the change, open Gaming & Display > Display or press Refresh on System > Hardware: the highest offered \
         refresh should match the monitor's."
            .into(),
    );
    Some(f)
}

/// Refresh rates (Hz) where the frame-cap note applies to every monitor.
/// Below 360 Hz the usual "a few FPS under the refresh" advice (Blur Busters'
/// tests, up to 240 Hz) also holds, so only the main monitor gets a number;
/// above 500 Hz nothing has been checked.
const FRAME_CAP_RANGE: std::ops::RangeInclusive<u32> = 360..=500;

/// The refresh-scaled cap Hz × 3600 / (Hz + 3600), rounded down: what NVIDIA
/// Reflex is reported to choose (forum-measured, not an NVIDIA specification).
fn refresh_scaled_cap(hz: u32) -> u32 {
    hz * 3600 / (hz + 3600)
}

/// Said with every frame-cap suggestion: whether variable refresh is on can't
/// be confirmed, so the advice is shown with this caveat rather than hidden.
const VRR_UNKNOWN: &str = "Windows doesn't report whether G-SYNC or FreeSync is on, so this assumes it is; if it's \
                           off, this cap doesn't apply.";

/// A frame-cap suggestion for variable refresh: any 360-500 Hz monitor, and
/// the main one from 120 Hz (one number for the screen games open on).
/// Informational: Windows has no reliable per-monitor VRR reading, so the
/// advice is shown with an explicit caveat (VRR_UNKNOWN) that it assumes
/// G-SYNC or FreeSync is on.
fn frame_cap(m: &MonitorCaps) -> Option<Finding> {
    let now = m.refresh_hz?;
    let hz = now.round() as u32;
    let fast = FRAME_CAP_RANGE.contains(&hz);
    if !fast && !(m.primary && (120..*FRAME_CAP_RANGE.start()).contains(&hz)) {
        return None;
    }
    let cap = refresh_scaled_cap(hz);
    let mut f = base(
        format!("frame_cap:{}", m.label),
        Area::Display,
        format!("Frame cap for variable refresh: {}", m.label),
        Severity::Informational,
    );
    f.confidence = Some((
        Confidence::Likely,
        "The refresh rate is read from Windows. The cap comes from community measurements of what NVIDIA Reflex \
         chooses, not from an official specification.",
    ));
    f.found = format!(
        "This monitor runs at {hz} Hz. With G-SYNC or FreeSync (variable refresh), a frame cap of about {cap} FPS \
         keeps frames inside the variable-refresh range. {VRR_UNKNOWN}"
    );
    f.evidence = vec![
        format!("Current refresh rate: {now:.2} Hz."),
        format!("{hz} × 3600 / ({hz} + 3600) = {cap} FPS (rounded down)."),
    ];
    f.why = if fast {
        "Variable refresh only works while the frame rate stays below the refresh rate. The usual advice, a cap a \
         few FPS below the refresh, comes from tests up to 240 Hz. At 360 Hz and above, frame times vary more than \
         those few FPS allow, so frames can still reach the top of the range, where V-Sync delay or tearing \
         returns. A refresh-scaled cap leaves more room."
    } else {
        "Variable refresh only works while the frame rate stays below the refresh rate. Above it, V-Sync delay or \
         tearing returns. A cap a little lower helps keep frames in range."
    }
    .into();
    f.todo = Some(format!(
        "Optional: if you use variable refresh, set a cap of about {cap} FPS, in the game's own limiter where it \
         has one (otherwise in the graphics driver). Games with NVIDIA Reflex are reported to set a similar cap by \
         themselves when G-SYNC and V-Sync are on. Without variable refresh, this doesn't apply."
    ));
    f.tradeoffs = Some(
        "The highest frame rate drops a little below the refresh rate; in exchange, frames stay in the \
         variable-refresh range."
            .into(),
    );
    Some(f)
}

// ---------------------------------------------------------------------------
// Monitor on the motherboard's output while a graphics card is installed
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GpuKind {
    Discrete,
    Integrated,
    Unknown,
}

/// Integrated or discrete from the adapter name. Windows has no documented
/// flag for this without creating a Direct3D device, so only names that are
/// unambiguous are classified; anything else is Unknown and never judged.
pub(crate) fn gpu_kind(name: &str) -> GpuKind {
    let n = name.to_ascii_lowercase();
    let has = |s: &str| n.contains(s);
    if has("nvidia") || has("geforce") || has("quadro") || has("rtx a") {
        return GpuKind::Discrete;
    }
    if has("intel") {
        // Discrete Arc carries a model number (A380, A770, B580, A370M); Arc
        // and other graphics built into Core processors don't.
        if has("arc") && crate::knowledge::gpu::intel_arc_model_number(name) {
            return GpuKind::Discrete;
        }
        if has("uhd") || has("iris") || has("hd graphics") || n.trim_end().ends_with("graphics") {
            return GpuKind::Integrated;
        }
        return GpuKind::Unknown;
    }
    if has("amd") || has("radeon") {
        // The same name rule as the hardware profile ("AMD Radeon VII" and
        // "Radeon R9 390" are cards; "AMD Radeon(TM) Graphics" is not).
        return match crate::knowledge::gpu::amd_integrated_by_name(name) {
            Some(true) => GpuKind::Integrated,
            Some(false) => GpuKind::Discrete,
            None => GpuKind::Unknown,
        };
    }
    GpuKind::Unknown
}

/// Desktop with a graphics card, and a monitor driven by the processor's
/// graphics. Judged only on confirmed desktops (laptops route displays through
/// the integrated GPU by design) and only when both names are classified.
fn monitor_on_igpu(monitors: &[MonitorCaps], gpus: &[String], desktop: bool) -> Option<Finding> {
    if !desktop {
        return None;
    }
    let card = gpus.iter().find(|g| gpu_kind(g) == GpuKind::Discrete)?;
    let on_igpu: Vec<&MonitorCaps> =
        monitors.iter().filter(|m| m.adapter.as_deref().is_some_and(|a| gpu_kind(a) == GpuKind::Integrated)).collect();
    if on_igpu.is_empty() {
        return None;
    }
    // A side monitor on the motherboard is a common setup: only worth knowing
    // when the main monitor, where games normally open, is on the card.
    let main_on_card =
        monitors.iter().any(|m| m.primary && m.adapter.as_deref().is_some_and(|a| gpu_kind(a) == GpuKind::Discrete));
    let severity = if main_on_card { Severity::Informational } else { Severity::NeedsAttention };
    let names: Vec<String> = on_igpu.iter().map(|m| m.label.clone()).collect();
    let mut f = base("monitor_igpu", Area::Display, "Monitor on the motherboard's video output", severity);
    f.confidence = Some((
        Confidence::Likely,
        "Which adapter drives each monitor is read from Windows; whether a graphics chip is built in or a card is \
         judged from its name.",
    ));
    f.found = format!(
        "{} {} driven by the processor's built-in graphics, while {card} is installed.",
        names.join(", "),
        if names.len() == 1 { "is" } else { "are" }
    );
    f.why = "Games on that monitor either run on the much slower built-in graphics, or run on the graphics card \
             and copy every frame across to the motherboard output, which adds latency and can cost frame rate. \
             This usually means the cable is in the motherboard's port instead of the graphics card's."
        .into();
    f.evidence =
        on_igpu.iter().map(|m| format!("{}: driven by {}.", m.label, m.adapter.as_deref().unwrap_or("?"))).collect();
    f.todo = Some(
        "Plug the monitor into a port on the graphics card (the ports lower down at the back of the PC, \
         separate from the motherboard's group of ports). If a second monitor is on the motherboard on purpose, \
         keep games on the one connected to the card."
            .into(),
    );
    if main_on_card {
        f.found += " Your main monitor is on the graphics card.";
        f.why = "This is fine for other windows. A game on that monitor either runs on the much slower built-in \
                 graphics, or runs on the graphics card and has every frame copied across, which adds latency."
            .into();
        f.todo = Some(
            "Nothing to do if you play on the main monitor. To play on this one, plug it into a port on the graphics \
             card."
                .into(),
        );
    }
    f.validation = Some(RECHECK_HW.into());
    Some(f)
}

// ---------------------------------------------------------------------------
// Page file
// ---------------------------------------------------------------------------

fn pagefile(p: &crate::probe::pagefile::Pagefile, dumps_failed: bool) -> Finding {
    use crate::corrections::{pagefile_needs_fix, PAGEFILE};
    let gb = |b: u64| format!("{:.1} GB", b as f64 / (1u64 << 30) as f64);
    let peak = format!(
        "Highest memory commit since the last restart: {} of a {} limit ({:.0}%).",
        gb(p.commit_peak),
        gb(p.commit_limit),
        p.peak_share() * 100.0
    );
    let near = p.peak_share() >= crate::probe::pagefile::NEAR_LIMIT;
    let mut f = if p.managed() {
        let mut f = base("pagefile", Area::Memory, "Page file", Severity::Healthy);
        f.found = "Windows manages the page file size (Windows' default).".into();
        f.why = "Windows grows the page file when memory use needs it, so programs don't run out of commit.".into();
        f
    } else if p.disabled() {
        let sev = if near { Severity::NeedsAttention } else { Severity::PotentialImprovement };
        let mut f = base("pagefile", Area::Memory, "No page file", sev);
        f.found = "Windows is set to use no page file.".into();
        f.why = "Programs reserve memory against the commit limit, which without a page file is only the RAM. \
                 Games can then fail with out-of-memory errors even with RAM free, and Windows can't save a crash \
                 dump to explain a blue screen."
            .into();
        f
    } else {
        let sev = if near { Severity::NeedsAttention } else { Severity::Informational };
        let mut f = base("pagefile", Area::Memory, "Fixed-size page file", sev);
        f.found = format!("The page file has a fixed size, at most {} MB in total.", p.custom_max_mb());
        f.why = if near {
            "Memory use has come close to the limit the fixed size sets. Past it, programs get out-of-memory \
             errors or crash."
                .into()
        } else {
            "A fixed size works as long as memory use stays below the limit it sets, which it has so far.".into()
        };
        f
    };
    f.confidence = Some((Confidence::Confirmed, READ_DIRECTLY));
    f.evidence.push(peak);
    if dumps_failed && !p.managed() {
        f.evidence.push(
            "Windows couldn't save a crash dump after a recent stop error; dumps are written through the page file \
             on the system drive."
                .into(),
        );
    }
    if pagefile_needs_fix(p) {
        f.todo = Some(
            "Apply sets the page file back to automatic (Windows' default). Needs administrator rights and a restart."
                .into(),
        );
        f.fix = Some(Fix::Tweak(PAGEFILE));
        f.reversibility = Some("Revert on Optimize > Tweaks puts the earlier setting back.".into());
        f.validation = Some(RECHECK_HW.into());
    }
    f
}

// ---------------------------------------------------------------------------
// Network links
// ---------------------------------------------------------------------------

/// The driver's Speed & Duplex value was read and is automatic (NDIS value 0).
fn speed_automatic(nics: &[crate::hw::NicFacts], description: &str) -> bool {
    nics.iter()
        .find(|n| n.description.eq_ignore_ascii_case(description))
        .and_then(|n| n.props.iter().find(|p| p.keyword.eq_ignore_ascii_case("*SpeedDuplex")))
        .is_some_and(|p| p.effective().map(str::trim) == Some("0"))
}

/// NDIS standardized *SpeedDuplex values other than 0 (auto).
/// The hand-set Speed & Duplex label, and whether it is half duplex. None when
/// it is automatic or at the driver's own default.
fn forced_speed(nics: &[crate::hw::NicFacts], description: &str) -> Option<(String, bool)> {
    let nic = nics.iter().find(|n| n.description.eq_ignore_ascii_case(description))?;
    let p = nic.props.iter().find(|p| p.keyword.eq_ignore_ascii_case("*SpeedDuplex"))?;
    let v = p.value.as_deref().map(str::trim).filter(|v| *v != "0")?;
    if p.default.as_deref().map(str::trim) == Some(v) {
        return None;
    }
    let label = p.options.iter().find(|(val, _)| val == v).map(|(_, l)| l.clone()).unwrap_or_else(|| v.to_string());
    if label.to_ascii_lowercase().contains("auto") {
        return None;
    }
    // Standard NDIS values: 1, 3 and 5 are 10 Mbps, 100 Mbps and 1 Gbps half duplex.
    // Decided by value, not the label, which is translated.
    let half = matches!(v, "1" | "3" | "5");
    Some((label, half))
}

/// A wired link at a normal speed whose Speed & Duplex is fixed by hand
/// (often left by tweak packs). Advice only: Warden doesn't change it, since
/// a change drops the link for a few seconds.
fn speed_fixed(l: &NetLink, setting: &str, half: bool) -> Finding {
    let mut f = base(
        format!("net_speed_fixed:{}", l.description),
        Area::Network,
        if half { "Wired link fixed to half duplex" } else { "Wired link speed set by hand" },
        if half { Severity::PotentialImprovement } else { Severity::Informational },
    );
    f.confidence = Some((Confidence::Confirmed, "Read from the adapter's driver settings."));
    f.found = format!(
        "{}'s Speed & Duplex setting is fixed at \"{setting}\" instead of Auto Negotiation. It's connected at {}.",
        l.description,
        speed_text(l.speed_bps)
    );
    f.why = if half {
        "Half duplex means the link can't send and receive at the same time, which slows it down and causes \
         collisions. Modern networks always run full duplex."
            .into()
    } else {
        "A fixed speed gives no gaming benefit. When one end of the cable is fixed at 10 or 100 Mbps, the \
         router's side can fall back to half duplex, which causes slowdowns and errors. Auto Negotiation is what network makers \
         recommend."
            .into()
    };
    f.todo = Some(
        "Optional: in Device Manager, open the adapter's Properties > Advanced, set Speed & Duplex to Auto \
         Negotiation and press OK. The connection drops for a few seconds while it reconnects, so don't do it \
         during a game."
            .into(),
    );
    f.validation = Some(RECHECK_HW.into());
    f
}

const MS_NIC_TUNING: &str =
    "https://learn.microsoft.com/en-us/windows-server/networking/technologies/network-subsystem/net-sub-performance-tuning-nics";

/// Offloads switched off by hand on the internet link's adapter, where the
/// driver's own default has them on (`corrections::offload_plan`, the same
/// list the correction changes). Apply sets them back to those defaults.
fn offloads_off(l: &NetLink, nics: &[crate::hw::NicFacts]) -> Option<Finding> {
    let nic = nics.iter().find(|n| n.description.eq_ignore_ascii_case(&l.description))?;
    let name = |p: &crate::hw::NicProp, v: &str| {
        p.options.iter().find(|(val, _)| val == v).map(|(_, l)| l.clone()).unwrap_or_else(|| v.to_string())
    };
    let off: Vec<String> = crate::corrections::offload_plan(nic)
        .iter()
        .filter_map(|f| nic.prop(f.keyword).map(|p| (p, f)))
        .map(|(p, f)| {
            let label = p.label.clone().unwrap_or_else(|| p.keyword.trim_start_matches('*').to_string());
            format!("{label}: {} (driver default: {}).", name(p, "0"), name(p, &f.default))
        })
        .collect();
    if off.is_empty() {
        return None;
    }
    let mut f = base(
        format!("net_offloads_off:{}", l.description),
        Area::Network,
        "Network offloads turned off",
        Severity::Informational,
    );
    f.confidence = Some((Confidence::Confirmed, "Read from the adapter's driver settings."));
    f.found = format!(
        "{} has {} offload setting{} turned off that its driver normally leaves on.",
        l.description,
        off.len(),
        if off.len() == 1 { "" } else { "s" }
    );
    f.evidence = off;
    f.why = "Offloads let the network adapter do routine packet work instead of the CPU. Some tweak guides turn \
             them off, but Microsoft's low-latency advice is to keep them on. Turning them back on lowers CPU work \
             per packet; it won't change your ping."
        .into();
    f.todo = Some(
        "Optional: Apply sets each item listed above back to its driver default and restarts the adapter. The \
         connection drops for a few seconds, so close any game first. If a VPN or other software needed them \
         off, leave them as they are."
            .into(),
    );
    f.fix = Some(Fix::Tweak(crate::corrections::OFFLOADS));
    f.reversibility = Some("Revert on Optimize > Tweaks puts back exactly the values you had.".into());
    f.link = Some(MS_NIC_TUNING);
    f.validation = Some(RECHECK_HW.into());
    Some(f)
}

/// Intel's support article on I225-V disconnects (EEE off in the working setup).
const INTEL_I225_LINK: &str =
    "https://www.intel.com/content/www/us/en/support/articles/000091005/ethernet-products/gigabit-ethernet-controllers-up-to-2-5gbe.html";

/// Intel I225-V / I226-V on the wired internet link: a known-issue note.
/// Information only, never a button: Intel's first fix is a driver update,
/// and the EEE switch is an Advanced, admin tweak for people who see drops.
fn intel_i22x(l: &NetLink, nics: &[crate::hw::NicFacts]) -> Option<Finding> {
    let d = l.description.to_ascii_lowercase();
    if !(d.contains("i225") || d.contains("i226")) {
        return None;
    }
    let nic = nics.iter().find(|n| n.description.eq_ignore_ascii_case(&l.description));
    let mut f =
        base("net_intel_i22x", Area::Network, "Intel 2.5G Ethernet: known disconnect issue", Severity::Informational);
    f.confidence = Some((Confidence::Confirmed, "The adapter model is read from Windows; the issue is Intel's own."));
    f.found = format!(
        "{} is an Intel I225 or I226 adapter. Some of these have had random disconnects and short stalls, which \
         Intel addresses with driver updates.",
        l.description
    );
    let mut ev = Vec::new();
    if let Some(v) = nic.and_then(|n| n.driver_version.as_deref()) {
        ev.push(format!("Driver version: {v}."));
    }
    let eee = nic.and_then(|n| n.prop("*EEE")).and_then(|p| p.effective().map(str::to_string));
    match eee.as_deref() {
        Some("0") => ev.push("Energy-Efficient Ethernet is already off on this adapter.".into()),
        Some(_) => ev.push("Energy-Efficient Ethernet is on (the driver's usual setting).".into()),
        None => {}
    }
    f.evidence = ev;
    f.why = "If your connection is stable, there's nothing to do: many of these adapters never have the problem. \
             It matters only if games disconnect or stall for a few seconds now and then."
        .into();
    f.todo = Some(if eee.as_deref() == Some("0") {
        "Only if you see drops: install the latest driver from Intel's site (or your motherboard maker's).".into()
    } else {
        "Only if you see drops: first install the latest driver from Intel's site (or your motherboard maker's). If \
         drops continue, Intel's suggested workaround is turning off Energy-Efficient Ethernet (Optimize > Tweaks > \
         Disable Energy-Efficient Ethernet, which Warden can undo)."
            .into()
    });
    f.link = Some(INTEL_I225_LINK);
    Some(f)
}

fn network(links: &[NetLink], nics: &[crate::hw::NicFacts]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut fine = Vec::new();
    let mut unknown = false;
    for l in links.iter().filter(|l| l.connected) {
        // Errors on any connected adapter.
        if l.packets >= 10_000 && l.errors >= 100 && l.errors * 1000 >= l.packets {
            let mut f = base(
                format!("net_errors:{}", l.description),
                Area::Network,
                "Network errors",
                Severity::NeedsAttention,
            );
            f.confidence = Some((Confidence::Confirmed, "Counted by the adapter's driver since it connected."));
            f.found = format!(
                "{} reported {} errors in {} packets ({:.2}%).",
                l.description,
                l.errors,
                l.packets,
                l.errors as f64 / l.packets as f64 * 100.0
            );
            f.why = "Damaged packets are dropped and sent again, which shows as lag spikes and packet loss in \
                     games. Usual causes: a damaged or poor cable, a faulty router port, interference on Wi-Fi, \
                     or the adapter's driver."
                .into();
            f.todo = Some("Try another cable and router port (or move closer to the router on Wi-Fi), and update the adapter's driver.".into());
            f.validation = Some(RECHECK_HW.into());
            out.push(f);
        }
        if !l.primary {
            continue;
        }
        if !l.wireless {
            let mbps = l.speed_bps / 1_000_000;
            let rated = crate::probe::net::rated_mbps(&l.description);
            let supports =
                rated.filter(|r| *r > mbps).map(|r| format!(", though it supports {}", speed_text(r * 1_000_000)));
            let connected = format!("{} is connected at {}", l.description, speed_text(l.speed_bps));
            const CRAWL: &str = "At 10 Mbps, one download or video fills the whole link, and everything else, games \
                                 included, waits behind it.";
            // (title, severity, found, why, what to do)
            let slow = if let Some((was, at)) = l.slower_since {
                Some((
                    "Network link slower than before",
                    Severity::NeedsAttention,
                    format!(
                        "{connected}. It was {} before Warden changed this adapter's settings ({}).",
                        speed_text(was),
                        crate::knowledge::update::date(at)
                    ),
                    if mbps <= 10 {
                        CRAWL
                    } else {
                        "A network link picks its speed again whenever the adapter restarts, and can settle on a \
                         slower one. Downloads are then capped."
                    },
                    "Unplug the network cable and plug it back in, then restart the PC if that doesn't help. If it \
                     stays slow, try another cable and router port, then revert Warden's network adapter settings.",
                ))
            } else if mbps > 0 && mbps <= 10 {
                Some((
                    "Wired link running at 10 Mbps or less",
                    Severity::NeedsAttention,
                    format!("{connected}{}.", supports.unwrap_or_default()),
                    CRAWL,
                    "Unplug the network cable and plug it back in, then restart the PC if that doesn't help. If it \
                     stays at this speed, try another cable and another port on the router, switch or wall socket.",
                ))
            } else if mbps > 0 && mbps <= 100 && rated.is_some_and(|r| r >= 1000) {
                Some((
                    "Wired link running at 100 Mbps or less",
                    Severity::PotentialImprovement,
                    format!("{connected}{}.", supports.unwrap_or_default()),
                    "At 100 Mbps, downloads and game updates are capped, and the link is slower to clear bursts. \
                     Latency in games changes very little.",
                    "A link stuck at 100 Mbps usually means a damaged cable (a broken wire pair) or a 100 Mbps port \
                     on the router, switch or wall socket. Try another cable and port.",
                ))
            } else {
                None
            };
            match slow {
                Some((title, severity, found, why, todo)) => {
                    let mut f = base("net_link", Area::Network, title, severity);
                    f.confidence = Some((Confidence::Likely, "The link speed is read directly; the cause isn't."));
                    f.found = found;
                    f.why = why.into();
                    match forced_speed(nics, &l.description) {
                        Some((s, _)) => {
                            f.evidence.push(format!("The adapter's Speed & Duplex setting is fixed at \"{s}\"."));
                            f.todo = Some(
                                "Set Speed & Duplex back to Auto Negotiation (Network > Adapter configuration shows \
                                 the setting)."
                                    .into(),
                            );
                        }
                        None => {
                            if speed_automatic(nics, &l.description) {
                                f.evidence
                                    .push("Speed & Duplex is on automatic, so the link negotiated this speed.".into());
                            }
                            f.todo = Some(todo.into());
                        }
                    }
                    f.validation = Some(RECHECK_HW.into());
                    out.push(f);
                }
                None if mbps > 0 => {
                    // Below gigabit, only the name could say whether that's all it does.
                    unknown |= rated.is_none() && mbps < 1000;
                    fine.push(format!("{} connected at {}", l.description, speed_text(l.speed_bps)));
                    if let Some((s, half)) = forced_speed(nics, &l.description) {
                        out.push(speed_fixed(l, &s, half));
                    }
                }
                None => {}
            }
            if let Some(f) = intel_i22x(l, nics) {
                out.push(f);
            }
            if let Some(f) = offloads_off(l, nics) {
                out.push(f);
            }
        } else if let Some(w) = &l.wifi {
            // No reading from Windows: nothing to judge, so nothing is said.
            let Some(signal) = w.signal else { continue };
            let mut ev = vec![format!("Signal {signal}%.")];
            if let Some(b) = w.band() {
                ev.push(format!("Band: {b}."));
            }
            let weak = signal < 50;
            let mut f = base(
                "net_wifi",
                Area::Network,
                if weak { "Weak Wi-Fi signal" } else { "Gaming over Wi-Fi" },
                if weak { Severity::NeedsAttention } else { Severity::Informational },
            );
            f.confidence = Some((
                Confidence::Confirmed,
                "Worked out from the signal strength (RSSI) Windows' Wi-Fi service reports, the way Windows does.",
            ));
            f.found = format!("The internet connection runs over Wi-Fi, with {signal}% signal.");
            f.why = if weak {
                "A weak signal means lower rates and more resent packets, which shows as lag spikes. Walls, \
                 distance and interference all weaken it."
                    .into()
            } else {
                "Wi-Fi works for gaming, but its latency varies more than a cable's, especially when others on \
                 the network are busy. The stability test on Network > DNS and latency measures how much here."
                    .into()
            };
            if w.band() == Some("2.4 GHz") {
                ev.push("2.4 GHz is slower and more crowded than 5 GHz; most routers offer both.".into());
            }
            f.evidence = ev;
            f.todo = Some(if w.band() == Some("2.4 GHz") {
                "An Ethernet cable gives the steadiest connection. Otherwise move closer to the router or use its 5 GHz network."
                    .into()
            } else {
                "An Ethernet cable gives the steadiest connection. Otherwise move closer to the router.".into()
            });
            out.push(f);
        }
    }
    if !fine.is_empty() {
        let severity = if unknown { Severity::Informational } else { Severity::Healthy };
        let mut f = base("net_link", Area::Network, "Wired link speed", severity);
        f.found = format!("{}.", fine.join("; "));
        f.why = if unknown {
            "The adapter's name doesn't say how fast it can go, so Warden can't tell whether this is its full speed."
        } else {
            "The wired link isn't slowing the connection."
        }
        .into();
        out.push(f);
    }
    out
}

// ---------------------------------------------------------------------------
// Storage
// ---------------------------------------------------------------------------

fn drive_health(inv: &crate::sysinfo::SystemInfo) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut healthy = Vec::new();
    for d in &inv.disks {
        let (sev, text) = match d.health {
            Some(2) => (Severity::Critical, "Windows reports this drive as unhealthy."),
            Some(1) => (Severity::NeedsAttention, "Windows reports a warning for this drive."),
            Some(0) => {
                healthy.push(d.model.clone());
                continue;
            }
            _ => continue,
        };
        let mut f = base(format!("disk:{}", d.model), Area::Storage, format!("Drive health: {}", d.model), sev);
        f.found = text.into();
        f.why = "Windows sets this from the drive's own failure prediction (SMART) and error reports. A drive \
                 that reports problems can lose data."
            .into();
        f.todo = Some(
            "Back up anything important on this drive now. Then check it with the drive maker's tool and \
             consider replacing it."
                .into(),
        );
        out.push(f);
    }
    if !healthy.is_empty() {
        let mut f = base("disks", Area::Storage, "Drive health", Severity::Healthy);
        f.found = format!("Windows reports no problems for {}.", healthy.join(", "));
        f.why = "Windows sets drive health from the drive's own failure prediction (SMART) and error reports.".into();
        out.push(f);
    }
    out
}

fn trim(on: bool, has_ssd: bool) -> Option<Finding> {
    if !has_ssd {
        return None;
    }
    if on {
        let mut f = base("trim", Area::Storage, "TRIM", Severity::Healthy);
        f.found = "Windows sends TRIM to SSDs (Windows' default).".into();
        f.why = "TRIM tells the SSD which blocks are free, which keeps write speed up over time.".into();
        return Some(f);
    }
    let mut f = base("trim", Area::Storage, "TRIM is turned off", Severity::NeedsAttention);
    f.found = "Windows is set not to send TRIM to drives (DisableDeleteNotification = 1).".into();
    f.why = "Without TRIM, SSDs slow down as they fill and wear faster. Windows turns it on by default; another \
             tool may have turned it off."
        .into();
    f.todo = Some(
        "Apply sets it back to Windows' default (needs administrator rights and a restart). The same as running \
         fsutil behavior set DisableDeleteNotify 0 in an administrator terminal."
            .into(),
    );
    f.fix = Some(Fix::Tweak(crate::corrections::TRIM));
    f.reversibility = Some("Revert on Optimize > Tweaks puts the earlier value back.".into());
    f.validation = Some(RECHECK_HW.into());
    Some(f)
}

/// Below this, a drive is short of space.
const LOW_FREE_PCT: f64 = 10.0;
/// The system drive also needs room for updates, the page file and shader caches.
const SYSTEM_MIN_FREE: u64 = 20 << 30;

fn free_space(volumes: &[Volume]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut ok = Vec::new();
    for v in volumes {
        let gb = v.free_bytes as f64 / (1u64 << 30) as f64;
        let low_pct = v.free_pct() < LOW_FREE_PCT;
        let sev = if v.system && (low_pct || v.free_bytes < SYSTEM_MIN_FREE) {
            Severity::NeedsAttention
        } else if low_pct {
            Severity::PotentialImprovement
        } else {
            ok.push(format!("{} {:.0}% free", v.letter, v.free_pct()));
            continue;
        };
        let mut f = base(format!("space:{}", v.letter), Area::Storage, format!("Free space on {}", v.letter), sev);
        f.found = format!("{} has {gb:.1} GB free ({:.0}%).", v.letter, v.free_pct());
        f.why = if v.system {
            "Windows needs free space on the system drive for updates, the page file and game shader caches. \
             SSDs also write more slowly when nearly full."
        } else {
            "SSDs write more slowly when nearly full, which shows up as longer loading and patching."
        }
        .into();
        f.todo = Some(
            "Free up space with Windows' Storage settings (Storage Sense, Cleanup recommendations), or move games \
             to another drive. Warden doesn't delete files."
                .into(),
        );
        f.validation = Some(RECHECK_HW.into());
        out.push(f);
    }
    if !ok.is_empty() {
        let mut f = base("space", Area::Storage, "Free space", Severity::Healthy);
        f.found = format!("{}.", ok.join(", "));
        f.why = if out.is_empty() {
            "Every fixed drive has at least 10% free."
        } else {
            "These drives have enough free space."
        }
        .into();
        out.push(f);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::{HwFacts, PowerFacts};
    use crate::platform::Platform;
    use crate::probe::cpu::{fixtures, parse};
    use crate::sysinfo::{DiskInfo, SystemInfo};

    fn module(bank: &str, loc: &str, part: &str, configured: u32, speed: u32) -> MemoryModule {
        MemoryModule {
            capacity: Some(16 << 30),
            mem_type: Some(34),
            configured_mts: Some(configured),
            speed_mts: Some(speed),
            bank_label: Some(bank.into()),
            device_locator: Some(loc.into()),
            part_number: Some(part.into()),
            form_factor: Some(DIMM),
        }
    }

    #[test]
    fn standard_speed_memory_isnt_told_to_enable_a_profile() {
        let rated = |m: &[MemoryModule]| running_and_rated(m).unwrap().1;
        // JEDEC DDR5-5600 held to 5200 or lower by the processor or board.
        assert_eq!(rated(&[module("A", "A2", "M425R1GB4BB0", 5200, 5600)]), None);
        assert_eq!(rated(&[module("A", "A2", "CT16G48C40U5", 4400, 4800)]), None);
        assert_eq!(rated(&[module("A", "A2", "CT16G56C46S5", 4800, 5600)]), None, "laptop memory");
        // Characters outside ASCII don't break the read.
        assert_eq!(rated_from_part("\u{ff}\u{ff}KF560C36\u{fffd}"), Some(6000));
        assert_eq!(rated_from_part("\u{fffd}\u{ae}"), None);
        // Crucial's desktop DDR5-5600 has XMP and EXPO.
        assert_eq!(rated(&[module("A", "A2", "CT16G56C46U5", 4800, 5600)]), Some(5600));
        // A speed no standard module has is a profile, and so is a profile kit's part number.
        assert_eq!(rated(&[module("A", "A2", "unknown", 4800, 6000)]), Some(6000));
        assert_eq!(rated(&[module("A", "A2", "CMK32GX5M2B5600C36", 4800, 4800)]), Some(5600));
        let ddr4 = MemoryModule { mem_type: Some(26), ..module("A", "A2", "x", 2666, 3200) };
        assert_eq!(rated(&[ddr4]), None);
        let soldered = MemoryModule { mem_type: Some(35), ..module("A", "A2", "x", 6400, 7500) };
        assert_eq!(rated(&[soldered]), None);
    }

    fn find<'a>(v: &'a [Finding], key: &str) -> &'a Finding {
        v.iter().find(|f| f.key == format!("hw:{key}")).unwrap_or_else(|| panic!("no {key} in {v:#?}"))
    }

    fn has(v: &[Finding], key: &str) -> bool {
        v.iter().any(|f| f.key == format!("hw:{key}"))
    }

    #[test]
    fn older_intel_boards_without_memory_overclocking() {
        for b in ["PRIME B460M-A", "H310M PRO-VDH PLUS (MS-7C09)", "B365M DS3H", "H510M-HVS"] {
            assert!(older_locked_board(b), "{b}");
        }
        for b in ["PRO B650M-A WIFI (MS-7D77)", "MAG Z490 TOMAHAWK", "PRIME B560M-A", "PRIME Z390-A", "H61M-DS2"] {
            assert!(!older_locked_board(b), "{b}");
        }
    }

    #[test]
    fn this_pcs_memory_is_dual_channel_at_rated_speed() {
        // Read from the dev PC (MSI PRO B650M-A): labels "P0 CHANNEL A" / "DIMMA2", part number "UD5-6000".
        let mods = vec![
            module("P0 CHANNEL A", "DIMMA2", "UD5-6000", 6000, 6000),
            module("P0 CHANNEL B", "DIMMB2", "UD5-6000", 6000, 6000),
        ];
        let f = memory(&mods);
        assert_eq!(find(&f, "mem_channels").severity, Severity::Healthy);
        assert!(find(&f, "mem_channels").found.contains("channels A and B"));
        assert_eq!(find(&f, "mem_speed").severity, Severity::Healthy);
        assert!(!has(&f, "mem_mixed"));
    }

    #[test]
    fn four_ddr5_modules_below_their_rating_are_not_a_problem() {
        let kit = |n: usize, mts: u32| -> Vec<MemoryModule> {
            [("A", "DIMMA1"), ("A", "DIMMA2"), ("B", "DIMMB1"), ("B", "DIMMB2")][4 - n..]
                .iter()
                .map(|(c, slot)| module(&format!("P0 CHANNEL {c}"), slot, "F5-6000J3038F16G", mts, 6000))
                .collect()
        };
        for mts in [3600, 4800] {
            let f = memory(&kit(4, mts));
            assert_eq!(find(&f, "mem_speed").severity, Severity::Informational, "{mts}");
            assert!(find(&f, "mem_speed").todo.is_none());
        }
        // Below what AMD lists for four, two modules, and DDR4: as before.
        let ddr4: Vec<_> = kit(4, 4800).into_iter().map(|m| MemoryModule { mem_type: Some(26), ..m }).collect();
        for mods in [kit(4, 3200), kit(2, 4800), ddr4] {
            assert_eq!(find(&memory(&mods), "mem_speed").severity, Severity::NeedsAttention);
        }
        assert_eq!(find(&memory(&kit(4, 6000)), "mem_speed").severity, Severity::Healthy);
    }

    #[test]
    fn single_module_is_single_channel_but_soldered_memory_is_not_judged() {
        let one = memory(&[module("BANK 0", "DIMM_A2", "F5-6000J3038F16G", 6000, 6000)]);
        let f = find(&one, "mem_channels");
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert_eq!(f.confidence.unwrap().0, Confidence::Confirmed);
        let mut soldered = module("BANK 0", "Controller0-ChannelA", "", 6400, 6400);
        soldered.form_factor = Some(0);
        assert!(!has(&memory(&[soldered]), "mem_channels"), "laptop LPDDR is fixed by design");
    }

    #[test]
    fn two_modules_in_one_channel_and_unreadable_labels() {
        let same = memory(&[
            module("BANK 0", "DIMM_A1", "CMK32GX5M2B6000C36", 6000, 4800),
            module("BANK 1", "DIMM_A2", "CMK32GX5M2B6000C36", 6000, 4800),
        ]);
        assert_eq!(find(&same, "mem_channels").severity, Severity::NeedsAttention);
        assert_eq!(find(&same, "mem_channels").confidence.unwrap().0, Confidence::Likely);
        let unknown =
            memory(&[module("BANK 0", "SLOT 1", "X", 6000, 6000), module("BANK 1", "SLOT 2", "X", 6000, 6000)]);
        assert_eq!(find(&unknown, "mem_channels").severity, Severity::UnableToVerify);
    }

    #[test]
    fn channel_labels_from_common_firmware() {
        let ch = |bank: &str, loc: &str| channel_of(&module(bank, loc, "", 0, 0));
        assert_eq!(ch("P0 CHANNEL A", "DIMM 1"), Some('A'));
        assert_eq!(ch("BANK 0", "DIMM_B2"), Some('B'));
        assert_eq!(ch("BANK 2", "DIMMB1"), Some('B'));
        assert_eq!(ch("BANK 0", "Controller1-ChannelA-DIMM0"), Some('A'));
        assert_eq!(ch("ChannelB-DIMM0", "BANK 1"), Some('B'));
        assert_eq!(ch("BANK 0", "DIMM1"), None);
        assert_eq!(ch("", "SLOT 3"), None);
    }

    /// B-015: Intel DDR5 boards label slots per memory controller, so two
    /// modules can both be "channel A" on different controllers.
    #[test]
    fn channels_are_counted_per_memory_controller() {
        let per_controller = memory(&[
            module("BANK 0", "Controller0-ChannelA-DIMM1", "F5-6000J3038F16G", 6000, 6000),
            module("BANK 0", "Controller1-ChannelA-DIMM1", "F5-6000J3038F16G", 6000, 6000),
        ]);
        let f = find(&per_controller, "mem_channels");
        assert_eq!(f.severity, Severity::Healthy, "{}", f.found);
        assert!(f.found.contains("controller 0 channel A and controller 1 channel A"), "{}", f.found);
        // The controller in the bank label instead of the locator.
        let in_bank = memory(&[
            module("Controller0-ChannelA", "DIMM 1", "X", 6000, 6000),
            module("Controller1-ChannelA", "DIMM 1", "X", 6000, 6000),
        ]);
        assert_eq!(find(&in_bank, "mem_channels").severity, Severity::Healthy);
        // Same controller and channel: one channel.
        let same = memory(&[
            module("BANK 0", "Controller0-ChannelA-DIMM0", "X", 6000, 6000),
            module("BANK 1", "Controller0-ChannelA-DIMM1", "X", 6000, 6000),
        ]);
        let f = find(&same, "mem_channels");
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.found.contains("controller 0 channel A"), "{}", f.found);
        // Two channels on one controller.
        let ab = memory(&[
            module("BANK 0", "Controller0-ChannelA-DIMM0", "X", 6000, 6000),
            module("BANK 1", "Controller0-ChannelB-DIMM0", "X", 6000, 6000),
        ]);
        assert_eq!(find(&ab, "mem_channels").severity, Severity::Healthy);
    }

    #[test]
    fn ambiguous_channel_labels_are_unknown_not_one_channel() {
        // A controller named on one module but not the other.
        let mixed = memory(&[
            module("BANK 0", "Controller1-ChannelA-DIMM0", "X", 6000, 6000),
            module("P0 CHANNEL A", "DIMMA2", "X", 6000, 6000),
        ]);
        assert_eq!(find(&mixed, "mem_channels").severity, Severity::UnableToVerify);
        // Labels that name different controllers for the same module.
        let conflict = memory(&[
            module("Controller0-ChannelA", "Controller1-ChannelA-DIMM0", "X", 6000, 6000),
            module("Controller1-ChannelA", "Controller1-ChannelA-DIMM1", "X", 6000, 6000),
        ]);
        assert_eq!(find(&conflict, "mem_channels").severity, Severity::UnableToVerify);
        // One module whose two labels name different channels.
        let disagree = memory(&[
            module("ChannelA", "ChannelB-DIMM0", "X", 6000, 6000),
            module("ChannelA", "ChannelA-DIMM1", "X", 6000, 6000),
        ]);
        assert_eq!(find(&disagree, "mem_channels").severity, Severity::UnableToVerify);
        assert_eq!(channel_of(&module("ChannelA", "ChannelB-DIMM0", "", 0, 0)), None);
        assert_eq!(channel_of(&module("P0 CHANNEL A", "ChannelA-DIMM0", "", 0, 0)), Some('A'));
        assert_eq!(channel_of(&module("ChannelA", "DIMM_B2", "", 0, 0)), None, "channel and slot letters disagree");
        assert_eq!(channel_of(&module("P0 CHANNEL B", "DIMMB2", "", 0, 0)), Some('B'));
        // "Controller" with no number.
        let bare = memory(&[
            module("BANK 0", "Controller-ChannelA-DIMM0", "X", 6000, 6000),
            module("BANK 1", "Controller-ChannelA-DIMM1", "X", 6000, 6000),
        ]);
        assert_eq!(find(&bare, "mem_channels").severity, Severity::UnableToVerify);
        // The bandwidth estimate follows the same rules.
        assert_eq!(
            crate::probe::membw::theoretical_peak_gbs(&[
                module("BANK 0", "Controller0-ChannelA-DIMM1", "X", 6000, 6000),
                module("BANK 0", "Controller1-ChannelA-DIMM1", "X", 6000, 6000),
            ])
            .map(|p| p.1),
            Some(2)
        );
    }

    #[test]
    fn rated_speeds_from_part_numbers() {
        assert_eq!(rated_from_part("F5-6000J3038F16G"), Some(6000), "G.Skill; 3038 are timings");
        assert_eq!(rated_from_part("CMK32GX5M2B5600C36"), Some(5600), "Corsair");
        assert_eq!(rated_from_part("CMK16GX4M2B3200C16"), Some(3200));
        assert_eq!(rated_from_part("KF560C36-16"), Some(6000), "Kingston FURY");
        assert_eq!(rated_from_part("KF432C16BB/8"), Some(3200));
        assert_eq!(rated_from_part("HX436C17FB3/16"), Some(3600), "HyperX");
        assert_eq!(rated_from_part("BL8G32C16U4B.M8FE1"), Some(3200), "Crucial Ballistix");
        assert_eq!(rated_from_part("CP16G60C36U5B.M8D1"), Some(6000), "Crucial Pro");
        assert_eq!(rated_from_part("UD5-6000"), Some(6000));
        assert_eq!(rated_from_part("M425R2GA3BB0-CQKOL"), None, "Samsung JEDEC code: no speed digits");
        assert_eq!(rated_from_part("ABC-3200-6000"), None, "ambiguous");
    }

    #[test]
    fn overclocked_memory_isnt_called_its_rated_speed() {
        let f = memory(&[module("P0 CHANNEL A", "DIMMA2", "F5-6000J3038F16G", 6400, 4800)]);
        let s = find(&f, "mem_speed");
        assert_eq!(s.severity, Severity::Healthy);
        assert_eq!(s.found, "Memory runs at 6400 MT/s, faster than its rated DDR5-6000.");
        assert!(!s.why.contains("sold for"), "{}", s.why);
    }

    #[test]
    fn a_laptop_gets_no_desktop_memory_steps() {
        let mut one = memory(&[module("P0 CHANNEL A", "DIMM 0", "F5-5600S4040A16G", 5200, 5600)]);
        one.iter_mut().for_each(memory_on_a_laptop);
        let speed = find(&one, "mem_speed");
        assert_eq!((speed.severity, &speed.todo), (Severity::Informational, &None));
        let ch = find(&one, "mem_channels");
        assert_eq!(ch.severity, Severity::NeedsAttention, "one module still costs frame rate");
        let todo = ch.todo.as_deref().unwrap();
        assert!(todo.contains("battery") && !todo.contains("A2"), "{todo}");
    }

    #[test]
    fn expo_off_is_a_likely_improvement() {
        let f = memory(&[
            module("P0 CHANNEL A", "DIMMA2", "F5-6000J3038F16G", 4800, 4800),
            module("P0 CHANNEL B", "DIMMB2", "F5-6000J3038F16G", 4800, 4800),
        ]);
        let s = find(&f, "mem_speed");
        assert_eq!(s.severity, Severity::NeedsAttention);
        assert_eq!(s.confidence.unwrap().0, Confidence::Likely);
        assert!(s.found.contains("4800") && s.found.contains("DDR5-6000"), "{}", s.found);
        // Not sure enough for Overview: a standard speed, or modules that differ.
        for mods in [
            vec![
                module("A", "DIMMA2", "F5-5600S4645A16G", 4800, 4800),
                module("B", "DIMMB2", "F5-5600S4645A16G", 4800, 4800),
            ],
            vec![
                module("A", "DIMMA2", "F5-6000J3038F16G", 4800, 4800),
                module("B", "DIMMB2", "F5-6400J3239G16G", 4800, 4800),
            ],
            vec![module("A", "DIMMA2", "F5-6000J3038F16G", 4800, 4800), module("B", "DIMMB2", "", 4800, 4800)],
        ] {
            assert_eq!(find(&memory(&mods), "mem_speed").severity, Severity::PotentialImprovement);
        }
        for part in ["CT16G64C52CU5", "TED516G6400C5201"] {
            assert!(!surely_a_profile_kit(&[module("A", "DIMMA2", part, 5600, 6400)]), "{part}");
        }
        // The latency gives a profile away at a standard speed too.
        for (part, mem_type) in [
            ("F4-3200C16-16GVK", 26),
            ("CMK32GX4M2B3200C16", 26),
            ("KF432C16BB1/16", 26),
            ("F5-5600J3636C16G", 34),
            ("F5-6400J3239G16G", 34),
            ("KF564C32BBK2-32", 34),
            ("CP16G64C38U5B", 34),
            ("BL8G32C16U4B", 26),
            ("F5-6000J3038F16G", 34),
        ] {
            let m = MemoryModule { mem_type: Some(mem_type), ..module("A", "DIMMA2", part, 2133, 2133) };
            assert!(surely_a_profile_kit(&[m]), "{part}");
        }
        for (part, mem_type) in [("CT16G4DFRA32A", 26), ("KVR32N22S8/16", 26), ("F5-5600S4645A16G", 34)] {
            let m = MemoryModule { mem_type: Some(mem_type), ..module("A", "DIMMA2", part, 2133, 2133) };
            assert!(!surely_a_profile_kit(&[m]), "{part}");
        }
        let vm = memory(&[module("A", "DIMM 0", "VMW-8192MB", 4800, 4800)]);
        assert_eq!(find(&vm, "mem_channels").severity, Severity::PotentialImprovement);
        // No rating anywhere: informational only, no claim.
        let unknown = memory(&[
            module("P0 CHANNEL A", "DIMMA2", "", 4800, 4800),
            module("P0 CHANNEL B", "DIMMB2", "", 4800, 4800),
        ]);
        assert_eq!(find(&unknown, "mem_speed").severity, Severity::Informational);
    }

    #[test]
    fn mixed_modules_are_informational() {
        let mut b = module("P0 CHANNEL B", "DIMMB2", "OTHER-6000", 6000, 6000);
        b.capacity = Some(8 << 30);
        let f = memory(&[module("P0 CHANNEL A", "DIMMA2", "UD5-6000", 6000, 6000), b]);
        assert_eq!(find(&f, "mem_mixed").severity, Severity::Informational);
    }

    fn power(max: u32, min: u32, boost: u32, epp: u32, aspm: u32) -> power::CpuPower {
        power::CpuPower {
            max_state: Some(max),
            min_state: Some(min),
            boost_mode: Some(boost),
            epp: Some(epp),
            aspm: Some(aspm),
            boost_default: Some(2),
            epp_default: Some(33),
            ..Default::default()
        }
    }

    /// On a hybrid processor the plan's usual values are the efficiency cores';
    /// the performance cores have their own.
    #[test]
    fn hybrid_processors_are_judged_by_the_performance_cores_own_values() {
        let hybrid = |slow: u32, fast: u32, epp: u32, fast_epp: u32| power::CpuPower {
            fast_max_state: Some(fast),
            fast_epp: Some(fast_epp),
            ..power(slow, 5, 2, epp, 0)
        };
        let f = cpu_power(&hybrid(99, 100, 90, 33), false, false);
        assert_eq!(find(&f, "cpu_max_state").severity, Severity::PotentialImprovement);
        assert!(find(&f, "cpu_max_state").found.contains("efficiency cores"));
        assert!(!has(&f, "cpu_fast_max_state") && !has(&f, "cpu_epp") && !has(&f, "cpu_power"));

        let f = cpu_power(&hybrid(100, 80, 33, 90), false, false);
        let c = find(&f, "cpu_fast_max_state");
        assert_eq!((c.severity, &c.fix), (Severity::NeedsAttention, &None), "Warden's fix doesn't reach these cores");
        assert!(!has(&f, "cpu_power"), "never called full speed");
        assert_eq!(find(&f, "cpu_epp").fix, None);

        let f = cpu_power(&hybrid(100, 100, 33, 33), false, false);
        assert_eq!(f.len(), 1);
        assert_eq!(find(&f, "cpu_power").severity, Severity::Healthy);
    }

    #[test]
    fn this_pcs_power_settings_are_healthy() {
        // Read from the dev PC (Ultimate Performance): 100 / 0 / aggressive / EPP 10 / ASPM off.
        let f = cpu_power(&power(100, 0, 2, 10, 0), false, false);
        assert_eq!(f.len(), 1, "{f:#?}");
        assert_eq!(find(&f, "cpu_power").severity, Severity::Healthy);
    }

    #[test]
    fn power_limits_need_attention_on_desktops_and_are_informational_on_laptops() {
        let f = cpu_power(&power(99, 5, 0, 90, 2), false, false);
        assert_eq!(find(&f, "cpu_max_state").severity, Severity::NeedsAttention);
        assert_eq!(find(&f, "cpu_boost").severity, Severity::NeedsAttention);
        assert_eq!(find(&f, "cpu_epp").severity, Severity::PotentialImprovement);
        assert_eq!(find(&f, "aspm").severity, Severity::Informational);
        assert!(!has(&f, "cpu_power"), "not healthy while capped");
        let l = cpu_power(&power(99, 5, 0, 50, 2), true, false);
        assert_eq!(find(&l, "cpu_max_state").severity, Severity::Informational);
        assert!(!has(&l, "aspm"), "laptop power saving is expected");
        assert!(!has(&l, "cpu_epp"));
        let full = cpu_power(&power(100, 100, 1, 0, 0), false, false);
        assert_eq!(find(&full, "cpu_min_state").severity, Severity::Informational);
    }

    #[test]
    fn aspm_maximum_is_healthy_with_an_arc_card() {
        // Intel recommends Maximum power savings for Arc idle power (000092564).
        let mut f = cpu_power(&power(100, 5, 1, 50, 2), false, false);
        assert_eq!(find(&f, "aspm").severity, Severity::Informational);
        assert!(!find(&f, "aspm").why.contains("adds latency"));
        aspm_on_arc(&mut f);
        let a = find(&f, "aspm");
        assert_eq!(a.severity, Severity::Healthy);
        assert!(a.found.contains("Intel recommends"), "{}", a.found);
        assert_eq!(a.link, Some(ARC_ASPM_LINK));
        let arc = |name: &str| crate::hw::GpuFacts {
            vendor: crate::hw::gpu_vendor(name),
            name: name.into(),
            driver_raw: None,
            driver_vendor_version: None,
            driver_date: None,
        };
        assert!(arc("Intel(R) Arc(TM) B580 Graphics").is_intel_arc());
        assert!(arc("Intel(R) Arc(TM) A770 Graphics").is_intel_arc());
        assert!(!arc("Intel(R) UHD Graphics 770").is_intel_arc());
        assert!(arc("Intel(R) Arc(TM) Pro B60 Graphics").is_intel_arc());
        assert!(!arc("Intel(R) Arc(TM) Graphics").is_intel_arc(), "Core Ultra integrated graphics");
        assert!(!arc("Intel(R) Arc(TM) 140V GPU (16GB)").is_intel_arc(), "Lunar Lake integrated graphics");
        assert!(!arc("NVIDIA GeForce RTX 4070 Search Arch").is_intel_arc());
    }

    #[test]
    fn power_findings_offer_their_correction_only_where_it_applies() {
        use crate::corrections::{BOOST, EPP, MAX_STATE};
        let f = cpu_power(&power(99, 5, 0, 90, 0), false, false);
        assert_eq!(find(&f, "cpu_max_state").fix, Some(Fix::Tweak(MAX_STATE)));
        assert_eq!(find(&f, "cpu_boost").fix, Some(Fix::Tweak(BOOST)));
        assert_eq!(find(&f, "cpu_epp").fix, Some(Fix::Tweak(EPP)));
        // Laptops: reported, never corrected.
        let l = cpu_power(&power(99, 5, 0, 90, 0), true, false);
        assert_eq!(find(&l, "cpu_max_state").fix, None);
        assert_eq!(find(&l, "cpu_boost").fix, None);
        // EPP too: Recommendations and profiles refuse it on laptops (0.8.1 hunt A4).
        assert_eq!(find(&l, "cpu_epp").fix, None);
        assert_eq!(find(&l, "cpu_epp").severity, Severity::Informational);
        assert!(!find(&l, "cpu_epp").todo.as_deref().unwrap().contains("Warden's power plan"));
        // No safe default: guidance instead of Apply.
        let mut p = power(100, 5, 0, 90, 0);
        p.boost_default = Some(0);
        p.epp_default = Some(90);
        let n = cpu_power(&p, false, false);
        assert_eq!(find(&n, "cpu_boost").fix, None);
        assert_eq!(find(&n, "cpu_epp").fix, Some(Fix::Open("performance")));
        // ...but never Warden's high-performance plan on a laptop or a dual-CCD X3D.
        for (laptop, x3d) in [(true, false), (false, true), (true, true)] {
            let e = cpu_power(&p, laptop, x3d);
            let e = find(&e, "cpu_epp");
            assert_eq!(e.fix, None, "laptop {laptop}, x3d {x3d}");
            assert!(!e.todo.as_deref().unwrap().contains("Warden's power plan"), "laptop {laptop}, x3d {x3d}");
        }
        assert!(find(&cpu_power(&p, false, true), "cpu_epp").todo.as_deref().unwrap().contains("Balanced"));
        // Every correction answers the finding it's linked from.
        for fd in f.iter().chain(trim(false, true).iter()) {
            if let Some(Fix::Tweak(id)) = fd.fix {
                assert_eq!(crate::corrections::finding_key(id), Some(fd.key.trim_start_matches("hw:")), "{id}");
            }
        }
        assert_eq!(trim(false, true).unwrap().fix, Some(Fix::Tweak(crate::corrections::TRIM)));
    }

    #[test]
    fn intel_vmin_scope_follows_intels_list() {
        for m in [
            "13th Gen Intel(R) Core(TM) i9-13900K",
            "14th Gen Intel(R) Core(TM) i7-14700KF",
            "14th Gen Intel(R) Core(TM) i9-14900KS",
            "13th Gen Intel(R) Core(TM) i7-13700",
            "14th Gen Intel(R) Core(TM) i5-14600K",
            "13th Gen Intel(R) Core(TM) i9-13900T",
            // Named without the generation prefix (as the BIOS guide reads them).
            "Intel(R) Core(TM) i9-14900K",
            "Intel(R) Core(TM) i7-14700F",
            "Intel(R) Core(TM) i5-14600KF",
        ] {
            assert!(vmin_affected(m), "{m}");
        }
        for m in [
            "13th Gen Intel(R) Core(TM) i5-13400F",
            "13th Gen Intel(R) Core(TM) i9-13980HX",
            "13th Gen Intel(R) Core(TM) i7-1360P",
            "12th Gen Intel(R) Core(TM) i9-12900K",
            "Intel(R) Core(TM) Ultra 9 285K",
            "AMD Ryzen 7 9800X3D 8-Core Processor",
            "13th Gen Intel(R) Core(TM) i3-13100",
            "Intel(R) Core(TM) i5-14400F",
            "Intel(R) Core(TM) i9-14900HX",
            "Intel(R) Core(TM) i9-12900K",
            "AMD Ryzen 9 7950X 16-Core Processor",
        ] {
            assert!(!vmin_affected(m), "{m}");
        }
    }

    #[test]
    fn intel_vmin_microcode_threshold() {
        let m = "14th Gen Intel(R) Core(TM) i9-14900K";
        assert_eq!(microcode(m, &Ok(0x129)).unwrap().severity, Severity::Critical);
        assert_eq!(microcode(m, &Ok(0x12F)).unwrap().severity, Severity::Healthy);
        assert_eq!(microcode(m, &Ok(0x137)).unwrap().severity, Severity::Healthy);
        assert_eq!(microcode(m, &Err("x".into())).unwrap().severity, Severity::UnableToVerify);
        assert!(microcode("AMD Ryzen 7 9800X3D 8-Core Processor", &Ok(0x0b40_4035)).is_none());
    }

    fn caps(conn: &str, res: (u32, u32), offered: &[f64]) -> MonitorCaps {
        MonitorCaps {
            label: "Dell AW2524HF".into(),
            primary: true,
            duplicated: false,
            adapter: Some("AMD Radeon RX 9070 XT".into()),
            connection: Some(conn.into()),
            resolution: Some(res),
            native: Some((1920, 1080)),
            refresh_hz: offered.last().copied(),
            offered: offered.to_vec(),
            bits_per_color: Some(8),
            edid: crate::probe::edid::parse(&crate::probe::edid::fixtures::aw2524hf()),
        }
    }

    #[test]
    fn reads_this_pcs_monitors() {
        for m in crate::platform::monitors() {
            let top = m.edid.as_ref().ok().and_then(|e| e.max_at_native()).map(|t| t.refresh_hz);
            println!(
                "{} {:?} {:?} offered {:?} edid {:?} top {top:?}",
                m.label,
                m.connection,
                m.resolution,
                m.offered.last(),
                m.edid.as_ref().err()
            );
            println!("  -> {:?}", monitor_caps(&m).map(|f| (f.severity, f.found)));
        }
    }

    #[test]
    fn gpu_names_are_classified_only_when_unambiguous() {
        use GpuKind::*;
        for (name, kind) in [
            ("AMD Radeon RX 9070 XT", Discrete),
            ("NVIDIA GeForce RTX 4070", Discrete),
            ("Intel(R) Arc(TM) A770 Graphics", Discrete),
            ("Intel(R) Arc(TM) B580 Graphics", Discrete),
            ("Intel(R) Arc(TM) A370M Graphics", Discrete),
            ("Intel(R) Arc(TM) Pro A40/A50 Graphics", Discrete),
            ("Intel(R) Arc(TM) 140V GPU (16GB)", Unknown),
            ("Intel(R) UHD Graphics 770", Integrated),
            ("Intel(R) Iris(R) Xe Graphics", Integrated),
            ("Intel(R) Arc(TM) Graphics", Integrated),
            ("Intel(R) Graphics", Integrated),
            ("AMD Radeon(TM) Graphics", Integrated),
            ("AMD Radeon 780M Graphics", Integrated),
            ("AMD Radeon(TM) Vega 8 Graphics", Integrated),
            ("AMD Radeon VII", Discrete),
            ("Radeon R9 390 Series", Discrete),
            ("AMD Radeon HD 7900 Series", Discrete),
            ("Radeon RX7600", Discrete),
            ("AMD Radeon HD 7660D", Integrated),
            ("AMD Radeon Vega Frontier Edition", Unknown),
            ("Microsoft Basic Display Adapter", Unknown),
            ("Parsec Virtual Display Adapter", Unknown),
        ] {
            assert_eq!(gpu_kind(name), kind, "{name}");
        }
    }

    #[test]
    fn monitor_on_motherboard_output_needs_both_sides_known() {
        let mut m = caps("HDMI", (1920, 1080), &[60.0]);
        let gpus = vec!["AMD Radeon RX 9070 XT".to_string(), "AMD Radeon(TM) Graphics".to_string()];
        // The dev PC: monitor on the RX 9070 XT.
        assert!(monitor_on_igpu(&[m.clone()], &gpus, true).is_none());
        m.adapter = Some("AMD Radeon(TM) Graphics".into());
        let f = monitor_on_igpu(&[m.clone()], &gpus, true).unwrap();
        assert_eq!(f.severity, Severity::NeedsAttention);
        assert!(f.found.contains("RX 9070 XT"));
        assert!(monitor_on_igpu(&[m.clone()], &gpus, false).is_none(), "laptop or unknown form factor");
        assert!(monitor_on_igpu(&[m.clone()], &gpus[1..], true).is_none(), "no graphics card");
        m.adapter = Some("Some Virtual Adapter".into());
        assert!(monitor_on_igpu(&[m], &gpus, true).is_none(), "unknown adapter");
    }

    #[test]
    fn a_side_monitor_on_the_motherboard_is_only_worth_knowing() {
        let gpus = vec!["AMD Radeon RX 9070 XT".to_string(), "AMD Radeon(TM) Graphics".to_string()];
        let main = caps("DisplayPort", (1920, 1080), &[500.0]);
        let mut side = caps("HDMI", (1920, 1080), &[60.0]);
        side.label = "Side".into();
        side.primary = false;
        side.adapter = Some("AMD Radeon(TM) Graphics".into());
        let f = monitor_on_igpu(&[main.clone(), side.clone()], &gpus, true).unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.starts_with("Side is driven by") && f.found.contains("main monitor is on the graphics card"));
        assert!(f.todo.unwrap().starts_with("Nothing to do"));
        // The other way round, or a main monitor on an adapter Warden doesn't know: as before.
        let (mut a, mut b) = (main, side);
        (a.primary, b.primary) = (false, true);
        assert_eq!(monitor_on_igpu(&[a.clone(), b.clone()], &gpus, true).unwrap().severity, Severity::NeedsAttention);
        (a.primary, b.primary) = (true, false);
        a.adapter = Some("Some Virtual Adapter".into());
        assert_eq!(monitor_on_igpu(&[a, b], &gpus, true).unwrap().severity, Severity::NeedsAttention);
    }

    #[test]
    fn write_cache_off_only_judged_on_internal_drives() {
        let wc = |enabled, removable| WriteCache {
            drive: 0,
            model: Some("SSD".into()),
            enabled,
            changeable: true,
            removable,
        };
        assert_eq!(write_cache(&[wc(true, false)]).unwrap().severity, Severity::Healthy);
        assert_eq!(write_cache(&[wc(false, false)]).unwrap().severity, Severity::PotentialImprovement);
        assert!(write_cache(&[wc(false, true)]).is_none(), "USB quick removal is Windows' default");
        assert!(write_cache(&[]).is_none());
    }

    fn nl(desc: &str, mbps: u64) -> NetLink {
        NetLink {
            description: desc.into(),
            connected: true,
            primary: true,
            speed_bps: mbps * 1_000_000,
            packets: 3_000_000,
            ..Default::default()
        }
    }

    #[test]
    fn pagefile_finding() {
        use crate::probe::pagefile::{parse, Pagefile};
        let gb = 1u64 << 30;
        let pf = |raw: &[&str], peak: u64| Pagefile {
            entries: parse(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
            commit_limit: 36 * gb,
            commit_peak: peak * gb,
            commit_now: 0,
        };
        // The dev PC: automatic, peak 82%.
        let ok = pagefile(&pf(&[r"?:\pagefile.sys"], 29), true);
        assert_eq!(ok.severity, Severity::Healthy);
        assert!(ok.fix.is_none() && ok.evidence.len() == 1, "no dump note when Windows manages it");
        let off = pagefile(&pf(&[], 10), true);
        assert_eq!(off.severity, Severity::PotentialImprovement);
        assert_eq!(off.fix, Some(Fix::Tweak(crate::corrections::PAGEFILE)));
        assert!(off.evidence.iter().any(|e| e.contains("crash dump")));
        assert_eq!(pagefile(&pf(&[], 33), false).severity, Severity::NeedsAttention);
        let fixed = pagefile(&pf(&[r"C:\pagefile.sys 4096 4096"], 10), false);
        assert_eq!(fixed.severity, Severity::Informational);
        assert!(fixed.fix.is_none(), "fixed and far from the limit: nothing to correct");
        let tight = pagefile(&pf(&[r"C:\pagefile.sys 4096 4096"], 32), false);
        assert_eq!(tight.severity, Severity::NeedsAttention);
        assert!(tight.fix.is_some());
    }

    #[test]
    fn network_link_rules() {
        // The dev PC: 2.5GbE at 2.5 Gbps, no errors, Wi-Fi off.
        let ok = network(&[nl("Realtek Gaming 2.5GbE Family Controller", 2500)], &[]);
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].severity, Severity::Healthy);
        assert!(ok[0].found.contains("2.5 Gbps"));
        // Gigabit adapter stuck at 100 Mbps: cause unknown, possibilities listed.
        let slow = network(&[nl("Realtek PCIe GbE Family Controller", 100)], &[]);
        assert_eq!(slow[0].severity, Severity::PotentialImprovement);
        assert!(slow[0].todo.as_deref().unwrap().contains("damaged cable"));
        // Same, with Speed & Duplex forced: that's named as the cause.
        let nic = crate::hw::NicFacts {
            description: "Realtek PCIe GbE Family Controller".into(),
            props: vec![crate::hw::NicProp {
                keyword: "*SpeedDuplex".into(),
                value: Some("4".into()),
                options: vec![("0".into(), "Auto Negotiation".into()), ("4".into(), "100 Mbps Full Duplex".into())],
                ..Default::default()
            }],
            ..Default::default()
        };
        let forced = network(&[nl("Realtek PCIe GbE Family Controller", 100)], std::slice::from_ref(&nic));
        assert!(forced[0].evidence[0].contains("100 Mbps Full Duplex"));
        assert_eq!(forced.len(), 1, "the slow-link finding already names the setting: {forced:#?}");
        // Fixed by hand on a link at full speed: information, advice only (Warden changes nothing).
        let mut fixed_nic = nic.clone();
        fixed_nic.props[0].value = Some("6".into());
        fixed_nic.props[0].options.push(("6".into(), "1.0 Gbps Full Duplex".into()));
        let fixed = network(&[nl("Realtek PCIe GbE Family Controller", 1000)], &[fixed_nic.clone()]);
        let f = fixed.iter().find(|f| f.title == "Wired link speed set by hand").unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.fix.is_none() && f.todo.as_deref().unwrap().contains("Auto Negotiation"));
        assert!(f.found.contains("1.0 Gbps Full Duplex"));
        assert!(fixed.iter().any(|f| f.severity == Severity::Healthy), "the link itself is still fine");
        // Fixed to half duplex: worth fixing.
        fixed_nic.props[0].value = Some("3".into());
        fixed_nic.props[0].options.push(("3".into(), "100 Mbps Half Duplex".into()));
        let half = network(&[nl("Realtek PCIe GbE Family Controller", 1000)], &[fixed_nic.clone()]);
        assert!(half
            .iter()
            .any(|f| f.title == "Wired link fixed to half duplex" && f.severity == Severity::PotentialImprovement));
        // Translated label (German driver): still half duplex, decided by the value.
        let mut german = fixed_nic.clone();
        german.props[0].options =
            vec![("0".into(), "Automatisch".into()), ("3".into(), "100 Mbit/s Halbduplex".into())];
        let de = network(&[nl("Realtek PCIe GbE Family Controller", 1000)], &[german]);
        assert!(de.iter().any(|f| f.title == "Wired link fixed to half duplex"), "{de:#?}");
        // The driver's own default isn't "set by hand".
        let mut default_nic = fixed_nic;
        default_nic.props[0].default = Some("3".into());
        let d = network(&[nl("Realtek PCIe GbE Family Controller", 1000)], &[default_nic]);
        assert!(!d.iter().any(|f| f.key.starts_with("hw:net_speed_fixed")), "{d:#?}");
        // Auto Negotiation set explicitly ("0"): nothing extra.
        let mut auto_nic = nic;
        auto_nic.props[0].value = Some("0".into());
        assert_eq!(network(&[nl("Realtek PCIe GbE Family Controller", 1000)], &[auto_nic]).len(), 1);
        // 1 Gbps on a 2.5GbE adapter is a router limit, not a problem.
        let i226 = network(&[nl("Intel(R) Ethernet Controller I226-V", 1000)], &[]);
        assert!(i226.iter().any(|f| f.severity == Severity::Healthy));
        assert!(i226.iter().all(|f| matches!(f.severity, Severity::Healthy | Severity::Informational)), "{i226:#?}");
        // Unknown rating: nothing judged, and not called healthy either.
        assert_eq!(network(&[nl("USB Ethernet", 100)], &[])[0].severity, Severity::Informational);
        assert_eq!(network(&[nl("USB Ethernet", 1000)], &[])[0].severity, Severity::Healthy);
        // 10 Mbps is a fault whatever the adapter's name says.
        for (name, supports) in [("USB Ethernet", false), ("Realtek PCIe GbE Family Controller", true)] {
            let f = &network(&[nl(name, 10)], &[])[0];
            assert_eq!(f.severity, Severity::NeedsAttention);
            assert!(f.why.contains("fills the whole link") && f.found.contains("supports 1 Gbps") == supports, "{f:?}");
        }
        // Slower than before Warden changed the adapter.
        let mut dropped = nl("Realtek PCIe GbE Family Controller", 100);
        dropped.slower_since = Some((1_000_000_000, 1_798_000_000));
        let f = &network(&[dropped], &[])[0];
        assert_eq!((f.title.as_str(), f.severity), ("Network link slower than before", Severity::NeedsAttention));
        assert!(f.found.contains("at 100 Mbps. It was 1 Gbps before") && f.found.contains("2026-"), "{}", f.found);
        assert!(f.todo.as_deref().unwrap().contains("revert Warden's network adapter settings"));
        // Errors.
        let mut bad = nl("Realtek PCIe GbE Family Controller", 1000);
        bad.errors = 5000;
        assert!(network(&[bad], &[]).iter().any(|f| f.title == "Network errors"));
        // Wi-Fi.
        let mut w = nl("Wi-Fi 6E", 0);
        w.wireless = true;
        w.wifi = Some(crate::probe::net::Wifi { signal: Some(35), channel: Some(6) });
        let wf = network(&[w.clone()], &[]);
        assert_eq!(wf[0].severity, Severity::NeedsAttention);
        assert!(wf[0].evidence.iter().any(|e| e.contains("2.4 GHz")));
        w.wifi.as_mut().unwrap().signal = Some(90);
        assert_eq!(network(&[w], &[])[0].severity, Severity::Informational);
    }

    /// 6 GHz uses channel numbers 1, 5, 9 and 13 too: no advice to move to 5 GHz there.
    #[test]
    fn a_channel_shared_by_2_4_and_6_ghz_gets_no_band_advice() {
        let mut w = nl("Wi-Fi 6E", 0);
        w.wireless = true;
        w.wifi = Some(crate::probe::net::Wifi { signal: Some(35), channel: Some(5) });
        let f = &network(&[w], &[])[0];
        assert_eq!(f.evidence, ["Signal 35%.", "Band: 2.4 GHz, or 6 GHz on a Wi-Fi 6E/7 router."]);
        assert!(!f.todo.as_deref().unwrap().contains("5 GHz"), "{:?}", f.todo);
    }

    #[test]
    fn wifi_without_a_reading() {
        use crate::probe::net::Wifi;
        let mut w = nl("RZ616 Wi-Fi 6E 160MHz", 0);
        w.wireless = true;
        // No signal reading: nothing is judged and nothing points at location settings.
        w.wifi = Some(Wifi { channel: Some(36), ..Default::default() });
        assert!(network(&[w.clone()], &[]).is_empty());
        // A reading: the normal judgement, from RSSI.
        w.wifi = Some(Wifi { signal: Some(30), channel: Some(36) });
        let f = network(&[w.clone()], &[]);
        assert_eq!(f[0].title, "Weak Wi-Fi signal");
        assert_eq!(f[0].fix, None);
        assert!(f[0].evidence.iter().all(|e| !e.to_lowercase().contains("location")), "{:?}", f[0].evidence);
        assert!(!f[0].todo.as_deref().unwrap().contains("5 GHz"), "already on 5 GHz or 6 GHz");
        // No channel: the signal alone, no band line.
        w.wifi = Some(Wifi { signal: Some(30), channel: None });
        let f = network(&[w.clone()], &[]);
        assert_eq!(f[0].evidence, vec!["Signal 30%.".to_string()]);
        // A Wi-Fi link that isn't the internet route stays silent either way.
        w.primary = false;
        assert!(network(&[w], &[]).iter().all(|f| f.key != "hw:net_wifi" && !f.title.contains("Wi-Fi")));
    }

    #[test]
    fn monitor_capability_against_offered_modes() {
        // The dev PC: 500 Hz advertised and offered over DisplayPort.
        let ok = monitor_caps(&caps("DisplayPort", (1920, 1080), &[60.0, 240.0, 499.99])).unwrap();
        assert_eq!(ok.severity, Severity::Healthy);
        // Capped at 240 Hz over DisplayPort: 500 Hz needs ~30 Gbit/s, 240 Hz fits DP 1.2: named as consistent.
        let dp = monitor_caps(&caps("DisplayPort", (1920, 1080), &[60.0, 240.0])).unwrap();
        assert_eq!(dp.severity, Severity::NeedsAttention);
        assert_eq!(dp.confidence.unwrap().0, Confidence::Likely);
        assert!(dp.evidence.iter().any(|e| e.contains("consistent with")), "{:?}", dp.evidence);
        // Capped at 360 Hz: neither standard limit explains it, so no cable or port is named.
        let odd = monitor_caps(&caps("DisplayPort", (1920, 1080), &[60.0, 360.0])).unwrap();
        assert_eq!(odd.severity, Severity::NeedsAttention);
        assert!(!odd.evidence.iter().any(|e| e.contains("consistent with")));
        assert!(odd.todo.as_deref().unwrap().contains("can't tell"));
        // HDMI capped at 240 Hz: 500 Hz exceeds HDMI 2.0, 240 Hz fits it.
        let hdmi = monitor_caps(&caps("HDMI", (1920, 1080), &[60.0, 240.0])).unwrap();
        assert!(hdmi.evidence.iter().any(|e| e.contains("HDMI 2.0")));
        // A laptop's own panel: no advice about its cable.
        assert!(monitor_caps(&caps("Internal (eDP)", (1920, 1080), &[60.0])).is_none());
        // Not at native resolution: not compared.
        assert!(monitor_caps(&caps("DisplayPort", (1280, 720), &[60.0])).is_none());
        // Duplicated with a slower display: no advice about its cable.
        let dup = MonitorCaps { duplicated: true, ..caps("DisplayPort", (1920, 1080), &[60.0]) };
        assert!(monitor_caps(&dup).is_none());
        // EDID not trusted: nothing said.
        let mut bad = caps("DisplayPort", (1920, 1080), &[60.0]);
        bad.edid = Err("the stored EDID belongs to a different monitor".into());
        assert!(monitor_caps(&bad).is_none());
    }

    #[test]
    fn frame_cap_is_refresh_scaled_at_360_to_500_hz() {
        assert_eq!(refresh_scaled_cap(360), 327);
        assert_eq!(refresh_scaled_cap(480), 423);
        assert_eq!(refresh_scaled_cap(500), 439);
        let at = |hz: Option<f64>| {
            let mut m = caps("DisplayPort", (1920, 1080), &[60.0, 500.0]);
            (m.refresh_hz, m.primary) = (hz, false);
            frame_cap(&m)
        };
        let f = at(Some(499.99)).unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.contains("500 Hz") && f.found.contains("about 439 FPS"), "{}", f.found);
        // VRR status can't be confirmed: the advice is still shown, with the caveat up front.
        assert!(
            f.found.contains("Windows doesn't report whether G-SYNC or FreeSync is on, so this assumes it is")
                && f.found.contains("if it's off, this cap doesn't apply"),
            "{}",
            f.found
        );
        assert!(f.todo.unwrap().starts_with("Optional"));
        assert_eq!(at(Some(359.97)).unwrap().evidence[1], "360 × 3600 / (360 + 3600) = 327 FPS (rounded down).");
        // Below 360 Hz only the main monitor, from 120 Hz.
        let main = |hz| {
            let mut m = caps("DisplayPort", (1920, 1080), &[60.0, 500.0]);
            (m.refresh_hz, m.primary) = (hz, true);
            frame_cap(&m)
        };
        for (hz, cap) in [(119.88, 116), (143.98, 138), (239.76, 225), (345.0, 314)] {
            let f = main(Some(hz)).unwrap();
            assert!(f.found.contains(&format!("about {cap} FPS")), "{}", f.found);
            assert!(!f.why.contains("360 Hz"), "{}", f.why);
        }
        // A side monitor, a slower or faster one, or an unknown rate: nothing said.
        for hz in [Some(240.0), Some(345.0), Some(540.0), None] {
            assert!(at(hz).is_none(), "{hz:?}");
        }
        for hz in [Some(60.0), Some(100.0), Some(540.0), None] {
            assert!(main(hz).is_none(), "{hz:?}");
        }
    }

    fn link(kind: LinkKind, attach: Attach, cur: u32, max: u32) -> PcieLink {
        PcieLink {
            name: "Dev".into(),
            drive: None,
            kind,
            attach,
            current_gen: Some(1),
            current_width: Some(cur),
            max_gen: Some(4),
            max_width: Some(max),
        }
    }

    #[test]
    fn pcie_width_rules_separate_idle_from_real_limits() {
        use Attach::*;
        use LinkKind::*;
        // The dev PC: GPU behind AMD's internal switch (not judged), NVMe x4 of x4, idle at Gen 1.
        let mut nvme = link(Nvme, RootPort, 4, 4);
        nvme.drive = Some("PNY CS2140 500GB SSD".into());
        let ok = pcie_links(&[link(Graphics, BehindSwitch, 16, 16), nvme], false);
        assert_eq!(ok.len(), 1);
        assert_eq!(find(&ok, "pcie").severity, Severity::Healthy);
        assert!(find(&ok, "pcie").found.contains("PNY CS2140"));
        assert!(!find(&ok, "pcie").found.contains("Dev"), "internal link isn't listed as healthy");

        let x4 = pcie_links(&[link(Graphics, RootPort, 4, 16)], false);
        assert_eq!(find(&x4, "pcie:Dev").severity, Severity::NeedsAttention);
        assert_eq!(find(&x4, "pcie:Dev").confidence.unwrap().0, Confidence::Likely);
        let x8 = pcie_links(&[link(Graphics, RootPort, 8, 16)], false);
        assert_eq!(find(&x8, "pcie:Dev").severity, Severity::Informational);
        let nv = pcie_links(&[link(Nvme, RootPort, 2, 4)], false);
        assert_eq!(find(&nv, "pcie:Dev").severity, Severity::Informational);
        assert!(pcie_links(&[link(Graphics, RootPort, 4, 16)], true).is_empty(), "laptops not judged");
        assert!(pcie_links(&[link(Graphics, BehindSwitch, 4, 16)], false).is_empty(), "internal link not judged");
        assert!(pcie_links(&[link(Graphics, Unknown, 4, 16)], false).is_empty());
        assert!(
            pcie_links(&[link(Graphics, RootPort, 8, 8)], false).iter().all(|f| f.severity == Severity::Healthy),
            "x8 card at x8"
        );
    }

    #[test]
    fn pcie_width_severity_follows_video_memory() {
        use Attach::*;
        use LinkKind::*;
        const GB: u64 = 1024 * 1024 * 1024;
        let eight = |_: &str| Some(8 * GB);
        let sixteen = |_: &str| Some(16 * GB);
        // A native x8 card (B580, RTX 4060) stuck at x1: reported by Intel forum users.
        let x1 = pcie_links(&[link(Graphics, RootPort, 1, 8)], false);
        assert_eq!(find(&x1, "pcie:Dev").severity, Severity::NeedsAttention);
        // x8 card at x4: serious with 8 GB, informational with 16 GB.
        let x4_8 = pcie_links_with(&[link(Graphics, RootPort, 4, 8)], false, &eight);
        assert_eq!(find(&x4_8, "pcie:Dev").severity, Severity::NeedsAttention);
        let x4_16 = pcie_links_with(&[link(Graphics, RootPort, 4, 8)], false, &sixteen);
        assert_eq!(find(&x4_16, "pcie:Dev").severity, Severity::Informational);
        // x16 card at x8: a potential improvement with 8 GB, informational otherwise.
        let x8_8 = pcie_links_with(&[link(Graphics, RootPort, 8, 16)], false, &eight);
        assert_eq!(find(&x8_8, "pcie:Dev").severity, Severity::PotentialImprovement);
        assert!(find(&x8_8, "pcie:Dev").found.contains("8 GB"));
        let x8_16 = pcie_links_with(&[link(Graphics, RootPort, 8, 16)], false, &sixteen);
        assert_eq!(find(&x8_16, "pcie:Dev").severity, Severity::Informational);
        // Unknown memory keeps the old rule; NVMe is never judged by video memory.
        assert_eq!(
            find(&pcie_links(&[link(Graphics, RootPort, 8, 16)], false), "pcie:Dev").severity,
            Severity::Informational
        );
        let nv = pcie_links_with(&[link(Nvme, RootPort, 2, 4)], false, &eight);
        assert_eq!(find(&nv, "pcie:Dev").severity, Severity::Informational);
        // Laptops are still not judged.
        assert!(pcie_links_with(&[link(Graphics, RootPort, 1, 8)], true, &eight).is_empty());
    }

    #[test]
    fn topology_findings() {
        let t = parse(&fixtures::dual_ccd(96, 32)).unwrap();
        let f = topology(&t, true, Some(26100));
        let l = find(&f, "cpu_layout");
        assert_eq!(l.severity, Severity::Informational);
        assert!(l.found.contains("96 MB"), "{}", l.found);
        let hybrid = parse(&fixtures::hybrid()).unwrap();
        assert_eq!(
            find(&topology(&hybrid, false, Some(19045)), "hybrid_win10").severity,
            Severity::PotentialImprovement
        );
        assert!(!has(&topology(&hybrid, false, Some(26100)), "hybrid_win10"));
        assert!(!has(&topology(&hybrid, false, None), "hybrid_win10"), "unknown build: no claim");
        let single = parse(&fixtures::dual_ccd(32, 32)).unwrap();
        assert_eq!(find(&topology(&single, false, Some(26100)), "cpu_layout").severity, Severity::Healthy);
    }

    /// Ryzen AI 9 HX 370: 16 MB for the Zen 5 cores, 8 MB for the Zen 5c ones, no 3D V-Cache.
    #[test]
    fn different_cache_sizes_alone_are_not_3d_v_cache() {
        let f = topology(&parse(&fixtures::dual_ccd(16, 8)).unwrap(), false, Some(26100));
        let l = find(&f, "cpu_layout");
        assert_eq!(l.severity, Severity::Healthy);
        assert!(l.found.contains("2 L3 caches (16 MB, 8 MB)"), "{}", l.found);
        assert!(!l.found.contains("V-Cache") && !l.why.contains("V-Cache"), "{l:#?}");
    }

    fn disk(model: &str, media: &str, health: Option<u64>) -> DiskInfo {
        DiskInfo { model: model.into(), size_bytes: Some(500 << 30), media: Some(media.into()), health }
    }

    #[test]
    fn drive_health_and_trim() {
        let inv = SystemInfo {
            disks: vec![disk("A", "NVMe SSD", Some(0)), disk("B", "NVMe SSD", Some(2)), disk("C", "HDD", Some(1))],
            ..Default::default()
        };
        let f = drive_health(&inv);
        assert_eq!(find(&f, "disk:B").severity, Severity::Critical);
        assert_eq!(find(&f, "disk:C").severity, Severity::NeedsAttention);
        assert!(find(&f, "disks").found.contains('A'));
        assert_eq!(trim(false, true).unwrap().severity, Severity::NeedsAttention);
        assert_eq!(trim(true, true).unwrap().severity, Severity::Healthy);
        assert!(trim(false, false).is_none(), "no SSD: TRIM doesn't matter");
    }

    #[test]
    fn free_space_thresholds() {
        let v = |l: &str, total_gb: u64, free_gb: u64, system: bool| Volume {
            letter: l.into(),
            total_bytes: total_gb << 30,
            free_bytes: free_gb << 30,
            system,
            disk: None,
        };
        // The dev PC: C: 39% free, D: 42% free.
        let ok = free_space(&[v("C:", 465, 182, true), v("D:", 954, 404, false)]);
        assert_eq!(ok.len(), 1);
        assert_eq!(find(&ok, "space").severity, Severity::Healthy);
        assert!(find(&ok, "space").why.contains("Every fixed drive"));
        let low = free_space(&[v("C:", 1000, 150, false), v("D:", 1000, 50, false), v("E:", 100, 15, true)]);
        assert!(!has(&low, "space:C:"), "15% free is fine");
        assert_eq!(find(&low, "space:D:").severity, Severity::PotentialImprovement, "5% on a data drive");
        assert_eq!(find(&low, "space:E:").severity, Severity::NeedsAttention, "system drive under 20 GB");
    }

    #[test]
    fn the_fine_drives_card_doesnt_speak_for_a_full_one() {
        let v = |l: &str, free_gb: u64, system: bool| Volume {
            letter: l.into(),
            total_bytes: 1000 << 30,
            free_bytes: free_gb << 30,
            system,
            disk: None,
        };
        let f = free_space(&[v("C:", 50, true), v("D:", 400, false)]);
        assert_eq!(find(&f, "space:C:").severity, Severity::NeedsAttention);
        let fine = find(&f, "space");
        assert!(fine.found.contains("D:") && !fine.found.contains("C:"), "{}", fine.found);
        assert!(!fine.why.contains("Every"), "{}", fine.why);
    }

    fn card(name: &str, vendor: u16, device: u16, driver_date: &str) -> crate::sysinfo::GpuInfo {
        crate::sysinfo::GpuInfo {
            name: name.into(),
            driver_version: Some("31.0.15.1694".into()),
            driver_date: Some(driver_date.into()),
            chip: crate::knowledge::gpu::lookup(vendor, device),
            pci: Some((vendor, device, None)),
            ..Default::default()
        }
    }

    #[test]
    fn gpu_support_comes_from_the_makers_notice_never_from_driver_age() {
        let gtx = |date| gpu_support(&[card("NVIDIA GeForce GTX 1080", 0x10DE, 0x1B80, date)]);
        let (old, new) = (gtx("2016-05-27"), gtx("2026-12-01"));
        assert_eq!(old.len(), 1);
        assert_eq!(old, new, "the driver's date changes nothing");
        assert_eq!(old[0].severity, Severity::Informational);
        assert_eq!(old[0].key, "hw:gpu_support:10DE:1B80");
        assert!(old[0].link.is_some_and(|l| l.starts_with("https://www.nvidia.com/")));
        let rx = gpu_support(&[card("Radeon RX 580 Series", 0x1002, 0x67DF, "2017-01-01")]);
        assert!(rx[0].link.is_some_and(|l| l.starts_with("https://www.amd.com/")));
        // Driver age alone never makes a finding: a very old driver on a card
        // whose maker published nothing, and a card Warden doesn't know.
        for g in [
            card("NVIDIA GeForce RTX 4090", 0x10DE, 0x2684, "2010-01-01"),
            card("NVIDIA GeForce RTX 2080", 0x10DE, 0x1E87, "2012-01-01"),
            card("AMD Radeon RX 5700 XT", 0x1002, 0x731F, "2012-01-01"),
            card("NVIDIA GeForce GTX 780", 0x10DE, 0x1004, "2013-05-23"),
            crate::sysinfo::GpuInfo {
                name: "Some GPU".into(),
                driver_date: Some("2001-01-01".into()),
                ..Default::default()
            },
        ] {
            assert!(gpu_support(std::slice::from_ref(&g)).is_empty(), "{}", g.name);
        }
    }

    #[test]
    fn nvidia_log_bug_is_named_for_exactly_the_reported_versions() {
        let gpu = |vendor, v: Option<&str>| crate::hw::GpuFacts {
            vendor,
            name: "NVIDIA GeForce RTX 4090".into(),
            driver_raw: None,
            driver_vendor_version: v.map(Into::into),
            driver_date: None,
        };
        use crate::hw::GpuVendor::{Amd, Nvidia};
        for v in ["621.14", "621.24", "621.35"] {
            let f = nvidia_log_writes(&[gpu(Nvidia, Some(v))]).unwrap();
            assert!(f.found.contains(v) && f.severity == Severity::PotentialImprovement);
        }
        for v in [Some("621.01"), Some("621.40"), Some("560.94"), None] {
            assert!(nvidia_log_writes(&[gpu(Nvidia, v)]).is_none(), "{v:?}");
        }
        assert!(nvidia_log_writes(&[gpu(Amd, Some("621.14"))]).is_none());
        // Windows' form of the version: 32.0.16.2114 is 621.14.
        let shown = crate::hw::vendor_driver_version(Nvidia, "32.0.16.2114");
        assert_eq!(shown.as_deref(), Some("621.14"));
    }

    #[test]
    fn handhelds_point_to_the_device_makers_drivers() {
        let mut inv = crate::sysinfo::SystemInfo::default();
        assert!(handheld(&inv).is_none());
        inv.system_maker = Some("ASUSTeK COMPUTER INC.".into());
        inv.board_maker = Some("ASUSTeK COMPUTER INC.".into());
        inv.board_model = Some("RC72LA".into());
        let f = handheld(&inv).unwrap();
        assert_eq!(f.severity, Severity::Informational);
        assert!(f.found.contains("ROG Ally X"), "{}", f.found);
        assert_eq!(f.link, Some("https://www.asus.com/us/supportonly/rc72la/helpdesk_bios/"));
        inv.board_model = Some("ROG STRIX B650E-F GAMING WIFI".into());
        assert!(handheld(&inv).is_none(), "a desktop ASUS board is not a handheld");
    }

    #[test]
    fn whole_evaluation_on_this_pcs_readings() {
        let platform = Platform {
            topology: parse(&fixtures::dual_ccd(96, 96)),
            power: Ok(power(100, 0, 2, 10, 0)),
            microcode: Ok(0x0b40_4035),
            trim: Ok(true),
            volumes: vec![],
            pcie: Ok(vec![]),
            monitors: vec![],
            write_caches: vec![],
            events: Ok(vec![]),
            net: Ok(vec![]),
            pagefile: Err("not read".into()),
            winhealth: None,
            gaming: None,
        };
        let inv = SystemInfo { disks: vec![disk("PNY CS2140 500GB SSD", "NVMe SSD", Some(0))], ..Default::default() };
        let facts = HwFacts {
            power: PowerFacts { battery_present: Some(false), on_ac: Some(true), battery_saver: None },
            ..Default::default()
        };
        let f = evaluate(&Hardware { platform: &platform, inventory: &inv, facts: &facts });
        assert!(f.iter().all(|f| !f.severity.needs_action()), "{f:#?}");
        assert!(f
            .iter()
            .all(|f| (f.origin == Origin::Hardware && (f.key.starts_with("hw:") || f.key.starts_with("ev:")))
                || (f.origin == Origin::WindowsHealth && f.key.starts_with("win:"))));
    }

    /// Design section 5, rule 5: missing data never produces a problem. Every
    /// reading failed (and the monitor's EDID too): nothing may claim one.
    #[test]
    fn a_machine_where_every_reading_failed_shows_no_problem() {
        fn e<T>() -> Result<T, String> {
            Err("couldn't read".into())
        }
        let winhealth = crate::probe::winhealth::WinHealth {
            pending_restart: e(),
            service_failures: e(),
            updates: e(),
            system_protection: e(),
            priority_separation: e(),
            system_responsiveness: e(),
            global_timer_resolution: e(),
            fast_send_datagram: e(),
            network_throttling: e(),
            network_throttling_by_warden: false,
            disabled_services: e(),
            restore_events: e(),
            restore_points: e(),
            checks: Default::default(),
            read_at: 0,
            clock_read_ns: None,
            update_hold: e(),
            uac: e(),
            os_build: None,
            os_edition: None,
            ipv6_disabled: e(),
            system_path: e(),
            hosts: e(),
            pxhlpa: None,
        };
        let monitor = MonitorCaps {
            label: "Display 1".into(),
            primary: true,
            duplicated: false,
            adapter: None,
            connection: None,
            resolution: None,
            native: None,
            refresh_hz: None,
            offered: vec![],
            bits_per_color: None,
            edid: e(),
        };
        let platform = Platform {
            topology: e(),
            power: e(),
            microcode: e(),
            trim: e(),
            volumes: vec![],
            pcie: e(),
            monitors: vec![monitor],
            write_caches: vec![],
            events: e(),
            net: e(),
            pagefile: e(),
            winhealth: Some(winhealth),
            gaming: Some(crate::probe::gaming::all_failed("access denied")),
        };
        let inv = SystemInfo::default();
        let facts = HwFacts::default();
        let f = evaluate(&Hardware { platform: &platform, inventory: &inv, facts: &facts });
        assert!(f.iter().all(|f| !f.severity.needs_action()), "{f:#?}");
        assert!(f.iter().all(|f| f.severity != Severity::Healthy), "nothing unread is called healthy: {f:#?}");
    }
}

#[cfg(test)]
mod intel_i22x_tests {
    use super::*;

    fn link(desc: &str) -> NetLink {
        NetLink {
            description: desc.into(),
            connected: true,
            primary: true,
            speed_bps: 2_500_000_000,
            packets: 1,
            ..Default::default()
        }
    }

    #[test]
    fn known_issue_note_only_for_i225_i226() {
        let f = network(&[link("Intel(R) Ethernet Controller I226-V")], &[]);
        let i = f.iter().find(|f| f.title.starts_with("Intel 2.5G")).unwrap();
        assert_eq!(i.severity, Severity::Informational);
        assert!(i.fix.is_none(), "information only, never an Apply button");
        assert!(i.todo.as_deref().unwrap().starts_with("Only if you see drops"));
        assert!(f.iter().any(|f| f.severity == Severity::Healthy), "the link itself is still fine");
        // EEE already off and the driver version shown.
        let nic = crate::hw::NicFacts {
            description: "Intel(R) Ethernet Controller (3) I225-V".into(),
            driver_version: Some("2.1.4.3".into()),
            props: vec![crate::hw::NicProp { keyword: "*EEE".into(), value: Some("0".into()), ..Default::default() }],
            ..Default::default()
        };
        let f = network(&[link("Intel(R) Ethernet Controller (3) I225-V")], &[nic]);
        let i = f.iter().find(|f| f.title.starts_with("Intel 2.5G")).unwrap();
        assert!(i.evidence.iter().any(|e| e.contains("2.1.4.3")));
        assert!(i.evidence.iter().any(|e| e.contains("already off")));
        assert!(!i.todo.as_deref().unwrap().contains("Energy-Efficient"));
        // Other adapters, and an I226 that isn't the internet link: nothing.
        assert!(network(&[link("Realtek Gaming 2.5GbE Family Controller")], &[])
            .iter()
            .all(|f| !f.title.starts_with("Intel 2.5G")));
        let mut side = link("Intel(R) Ethernet Controller I226-V");
        side.primary = false;
        assert!(network(&[side], &[]).iter().all(|f| !f.title.starts_with("Intel 2.5G")));
    }
}

#[cfg(test)]
mod offload_tests {
    use super::*;
    use crate::hw::{NicFacts, NicProp};

    fn prop(k: &str, value: Option<&str>, default: &str) -> NicProp {
        NicProp {
            keyword: k.into(),
            label: Some(format!("{} label", k.trim_start_matches('*'))),
            value: value.map(Into::into),
            default: Some(default.into()),
            options: vec![
                ("0".into(), "Disabled".into()),
                ("3".into(), "Rx & Tx Enabled".into()),
                ("1".into(), "Enabled".into()),
            ],
        }
    }

    fn run(props: Vec<NicProp>) -> Vec<Finding> {
        let l = NetLink {
            description: "Realtek PCIe GbE Family Controller".into(),
            connected: true,
            primary: true,
            speed_bps: 1_000_000_000,
            packets: 1,
            ..Default::default()
        };
        let nic = NicFacts { description: l.description.clone(), props, ..Default::default() };
        network(&[l], &[nic])
    }

    #[test]
    fn only_offloads_turned_off_against_the_driver_default() {
        let f = run(vec![
            prop("*TCPChecksumOffloadIPv4", Some("0"), "3"),
            prop("*LsoV2IPv4", Some("0"), "1"),
            prop("*UDPChecksumOffloadIPv4", Some("3"), "3"),
        ]);
        let o = f.iter().find(|f| f.title == "Network offloads turned off").unwrap();
        assert_eq!(o.evidence.len(), 2, "{:?}", o.evidence);
        assert!(o.evidence[0].contains("Disabled (driver default: Rx & Tx Enabled)"));
        assert!(o.why.contains("won't change your ping"));
        assert_eq!(o.fix, Some(Fix::Tweak(crate::corrections::OFFLOADS)), "Apply runs the correction");
        assert!(o.todo.as_deref().unwrap().contains("close any game first"));
        // A default that doesn't turn the offload on, or isn't one of the
        // driver's choices: not flagged (the correction couldn't set it).
        assert!(run(vec![prop("*LsoV2IPv4", Some("0"), "7")]).iter().all(|f| f.title != "Network offloads turned off"));
        assert!(run(vec![prop("*LsoV2IPv4", Some("0"), "2")]).iter().all(|f| f.title != "Network offloads turned off"));
        // Driver default off, or never set (driver default in effect): nothing.
        assert!(run(vec![prop("*LsoV2IPv4", Some("0"), "0")]).iter().all(|f| f.title != "Network offloads turned off"));
        assert!(run(vec![prop("*LsoV2IPv4", None, "1")]).iter().all(|f| f.title != "Network offloads turned off"));
        // Other keywords are ignored.
        assert!(run(vec![prop("*JumboPacket", Some("0"), "1514")])
            .iter()
            .all(|f| f.title != "Network offloads turned off"));
    }
}
