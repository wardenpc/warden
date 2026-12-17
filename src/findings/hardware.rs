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
use crate::probe::net::NetLink;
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

pub(super) fn base_finding(
    key: impl Into<String>,
    area: Area,
    title: impl Into<String>,
    severity: Severity,
) -> Finding {
    base(key, area, title, severity)
}

fn base(key: impl Into<String>, area: Area, title: impl Into<String>, severity: Severity) -> Finding {
    Finding {
        key: format!("hw:{}", key.into()),
        origin: Origin::Hardware,
        area,
        title: title.into(),
        severity,
        confidence: (severity != Severity::UnableToVerify).then_some((Confidence::Confirmed, READ_DIRECTLY)),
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
    let mut out = Vec::new();
    if let Ok(t) = &h.platform.topology {
        out.extend(topology(t, h.facts.windows_build));
    }
    if let Some(model) = h.inventory.cpu.as_deref() {
        out.extend(microcode(model, &h.platform.microcode));
    }
    if let Ok(p) = &h.platform.power {
        let dual_x3d = h.facts.cpu.as_ref().is_some_and(crate::hw::CpuFacts::dual_ccd_x3d);
        out.extend(cpu_power(p, laptop, dual_x3d));
        if h.facts.gpus.iter().any(crate::hw::GpuFacts::is_intel_arc) {
            aspm_on_arc(&mut out);
        }
    }
    out.extend(memory(&h.inventory.memory_modules));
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
        let gpu = h.facts.gpus.first().map(|g| (g.name.as_str(), g.driver_raw.as_deref()));
        out.extend(super::events::evaluate(ev, &h.inventory.memory_modules, &h.platform.write_caches, gpu));
    }
    if let Ok(links) = &h.platform.pcie {
        let vram = |name: &str| {
            h.inventory.gpus.iter().find(|g| g.name.trim().eq_ignore_ascii_case(name.trim())).and_then(|g| g.vram_bytes)
        };
        out.extend(pcie_links_with(links, laptop, &vram));
    }
    out.extend(h.platform.monitors.iter().filter_map(monitor_caps));
    let gpus: Vec<String> = h.inventory.gpus.iter().map(|g| g.name.clone()).collect();
    out.extend(monitor_on_igpu(&h.platform.monitors, &gpus, h.facts.is_laptop() == Some(false)));
    out
}

// ---------------------------------------------------------------------------
// Processor
// ---------------------------------------------------------------------------

/// Windows 11's first build. Thread Director scheduling for hybrid CPUs is built for it.
const WINDOWS_11_BUILD: u32 = 22000;

fn topology(t: &Topology, build: Option<u32>) -> Vec<Finding> {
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

    if let Some(big) = t.larger_l3() {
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
    let mut capped = false;

    if let Some(max) = p.max_state.filter(|m| *m < 100) {
        capped = true;
        let mut f = base("cpu_max_state", Area::Processor, "Maximum processor state", limit);
        f.found = format!("The active power plan limits the processor to {max}% when plugged in.");
        f.why = "Below 100%, Windows stops the processor from boosting, so it runs well under its rated speed in \
                 games. Some guides set 99% on purpose to stop boost for lower temperatures."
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
    if let Some(epp) = p.epp.filter(|e| *e >= 80) {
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
/// (including HX), 12th Gen, Core Ultra.
pub(crate) fn vmin_affected(model: &str) -> bool {
    let up = model.to_ascii_uppercase();
    if !(up.contains("13TH GEN") || up.contains("14TH GEN")) {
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
                 0x12F or later, and use Intel Default Settings for power limits. Warden can't update the BIOS."
                    .into(),
            );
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
        let prefix = &up[i..];
        if (prefix.starts_with("KF4")
            || prefix.starts_with("KF5")
            || prefix.starts_with("HX4")
            || prefix.starts_with("HX5"))
            && i + 3 < b.len()
        {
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
    let why_single = "One memory channel halves the bandwidth the processor has. Games are sensitive to it, 1% \
                      lows most: tests measured about 3-4% on a Ryzen 7 9800X3D, whose large cache hides much of \
                      it, and dual channel raised 1% lows by up to 28% on a Core Ultra 9 285K.";
    if mods.len() == 1 {
        let mut f = base("mem_channels", Area::Memory, "Single-channel memory", Severity::NeedsAttention);
        f.confidence = Some((Confidence::Confirmed, FIRMWARE_REPORTED));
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
    let from_parts: Vec<u32> = mods.iter().filter_map(|m| m.part_number.as_deref().and_then(rated_from_part)).collect();
    // A reported speed is evidence of a rating only when it's above the running speed.
    let reported = mods.iter().filter_map(|m| m.speed_mts).max().filter(|s| *s > running);
    Some((running, from_parts.iter().copied().min().into_iter().chain(reported).max()))
}

/// Below the rated speed by more than rounding.
pub(crate) fn below_rated(running: u32, rated: u32) -> bool {
    running + 100 < rated
}

fn speed(mods: &[MemoryModule]) -> Option<Finding> {
    let (running, rated) = running_and_rated(mods)?;
    let kind = ddr_name(mods[0].mem_type);
    let label = kind.map(|k| format!("{k}-")).unwrap_or_default();
    let evidence: Vec<String> = mods.iter().map(module_line).collect();

    match rated {
        Some(r) if below_rated(running, r) => {
            let mut f = base("mem_speed", Area::Memory, "Memory below its rated speed", Severity::PotentialImprovement);
            f.confidence = Some((
                Confidence::Likely,
                "The rating is taken from the part number or the speed the module reports; Warden can't read \
                 the kit's profile directly.",
            ));
            f.found = format!("Memory runs at {running} MT/s; the modules indicate {label}{r}.");
            f.why = "Kits rated above the standard speed need their EXPO (AMD) or XMP (Intel) profile turned on in \
                     the BIOS. Without it they run at the slower standard speed, which costs frame rate in \
                     CPU-heavy games."
                .into();
            f.todo = Some(
                "In the BIOS, enable the memory profile: EXPO or XMP (ASUS: AI Overclock Tuner or D.O.C.P., MSI: \
                 A-XMP or EXPO, Gigabyte: XMP/EXPO Profile, ASRock: DRAM Profile). System > BIOS guide shows \
                 the menu from your board maker's manual where Warden has it. Warden can't change BIOS settings."
                    .into(),
            );
            f.tradeoffs = Some(
                "The profile is an overclock the kit is sold for. If the PC becomes unstable, turn it off again or \
                 update the BIOS."
                    .into(),
            );
            f.evidence = evidence;
            f.validation = Some(RECHECK_HW.into());
            Some(f)
        }
        Some(r) => {
            let mut f = base("mem_speed", Area::Memory, "Memory speed", Severity::Healthy);
            f.confidence = Some((Confidence::Likely, FIRMWARE_REPORTED));
            f.found = format!("Memory runs at {running} MT/s, its rated {label}{r}.");
            f.why = "The memory runs at the speed it's sold for.".into();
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

fn monitor_caps(m: &MonitorCaps) -> Option<Finding> {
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
        f.found =
            format!("Windows offers up to {:.0} Hz at {res}, the highest the monitor advertises.", offered.round());
        f.why = "Nothing between the graphics card and the monitor is holding back the refresh rate.".into();
        f.evidence = vec![format!("Highest refresh in the monitor's EDID at {res}: {:.0} Hz.", top.refresh_hz)];
        return Some(f);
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
        // Arc discrete cards carry a model number (A380, A770, B580); Arc and
        // other graphics built into Core processors don't.
        let arc_model = n.split_whitespace().any(|w| {
            let w = w.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            w.len() >= 4 && matches!(w.as_bytes()[0], b'a' | b'b') && w[1..].chars().all(|c| c.is_ascii_digit())
        });
        if has("arc") && arc_model {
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
    let names: Vec<String> = on_igpu.iter().map(|m| m.label.clone()).collect();
    let mut f =
        base("monitor_igpu", Area::Display, "Monitor on the motherboard's video output", Severity::NeedsAttention);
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

fn speed_text(bps: u64) -> String {
    match bps {
        b if b >= 1_000_000_000 => format!("{} Gbps", (b as f64 / 1e9 * 10.0).round() / 10.0),
        b => format!("{} Mbps", b / 1_000_000),
    }
}

/// NDIS standardized *SpeedDuplex values other than 0 (auto).
fn forced_speed(nics: &[crate::hw::NicFacts], description: &str) -> Option<String> {
    let nic = nics.iter().find(|n| n.description.eq_ignore_ascii_case(description))?;
    let p = nic.props.iter().find(|p| p.keyword.eq_ignore_ascii_case("*SpeedDuplex"))?;
    let v = p.value.as_deref().filter(|v| *v != "0")?;
    let label = p.options.iter().find(|(val, _)| val == v).map(|(_, l)| l.clone()).unwrap_or_else(|| v.to_string());
    Some(label)
}

fn network(links: &[NetLink], nics: &[crate::hw::NicFacts]) -> Vec<Finding> {
    let mut out = Vec::new();
    let mut fine = Vec::new();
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
            match rated {
                Some(r) if r >= 1000 && mbps > 0 && mbps <= 100 => {
                    let mut f = base(
                        "net_link",
                        Area::Network,
                        "Wired link running at 100 Mbps or less",
                        Severity::PotentialImprovement,
                    );
                    f.confidence = Some((Confidence::Likely, "The link speed is read directly; the cause isn't."));
                    f.found = format!(
                        "{} is connected at {}, though it supports {}.",
                        l.description,
                        speed_text(l.speed_bps),
                        speed_text(r * 1_000_000)
                    );
                    f.why = "At 100 Mbps, downloads and game updates are capped, and the link is slower to clear \
                             bursts. Latency in games changes very little."
                        .into();
                    match forced_speed(nics, &l.description) {
                        Some(s) => {
                            f.evidence.push(format!("The adapter's Speed & Duplex setting is fixed at \"{s}\"."));
                            f.todo = Some(
                                "Set Speed & Duplex back to Auto Negotiation (Network > Adapter configuration shows \
                                 the setting)."
                                    .into(),
                            );
                        }
                        None => {
                            f.evidence
                                .push("Speed & Duplex is on automatic, so the link negotiated this speed.".into());
                            f.todo = Some(
                                "A link stuck at 100 Mbps usually means a damaged cable (a broken wire pair) or a \
                                 100 Mbps port on the router, switch or wall socket. Try another cable and port."
                                    .into(),
                            );
                        }
                    }
                    f.validation = Some(RECHECK_HW.into());
                    out.push(f);
                }
                _ if mbps > 0 => fine.push(format!("{} connected at {}", l.description, speed_text(l.speed_bps))),
                _ => {}
            }
        } else if let Some(w) = &l.wifi {
            let mut ev = vec![format!("Signal {}%, link {} Mbps down / {} Mbps up.", w.signal, w.rx_mbps, w.tx_mbps)];
            if let Some(s) = w.standard {
                ev.push(format!("Standard: {s}."));
            }
            if let Some(b) = w.band() {
                ev.push(format!("Band: {b}."));
            }
            let weak = w.signal < 50;
            let mut f = base(
                "net_wifi",
                Area::Network,
                if weak { "Weak Wi-Fi signal" } else { "Gaming over Wi-Fi" },
                if weak { Severity::NeedsAttention } else { Severity::Informational },
            );
            f.confidence = Some((Confidence::Confirmed, "Reported by Windows' Wi-Fi service."));
            f.found = format!("The internet connection runs over Wi-Fi, with {}% signal.", w.signal);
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
            f.todo = Some("An Ethernet cable gives the steadiest connection. Otherwise move closer to the router or use its 5 GHz network.".into());
            out.push(f);
        }
    }
    if !fine.is_empty() {
        let mut f = base("net_link", Area::Network, "Wired link speed", Severity::Healthy);
        f.found = format!("{}.", fine.join("; "));
        f.why = "The wired link isn't slowing the connection.".into();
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
        f.why = "Every fixed drive has at least 10% free.".into();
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

    fn find<'a>(v: &'a [Finding], key: &str) -> &'a Finding {
        v.iter().find(|f| f.key == format!("hw:{key}")).unwrap_or_else(|| panic!("no {key} in {v:#?}"))
    }

    fn has(v: &[Finding], key: &str) -> bool {
        v.iter().any(|f| f.key == format!("hw:{key}"))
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
    fn expo_off_is_a_likely_improvement() {
        let f = memory(&[
            module("P0 CHANNEL A", "DIMMA2", "F5-6000J3038F16G", 4800, 4800),
            module("P0 CHANNEL B", "DIMMB2", "F5-6000J3038F16G", 4800, 4800),
        ]);
        let s = find(&f, "mem_speed");
        assert_eq!(s.severity, Severity::PotentialImprovement);
        assert_eq!(s.confidence.unwrap().0, Confidence::Likely);
        assert!(s.found.contains("4800") && s.found.contains("DDR5-6000"), "{}", s.found);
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
        }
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
            adapter: Some("AMD Radeon RX 9070 XT".into()),
            connection: Some(conn.into()),
            resolution: Some(res),
            native: Some((1920, 1080)),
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
        let forced = network(&[nl("Realtek PCIe GbE Family Controller", 100)], &[nic]);
        assert!(forced[0].evidence[0].contains("100 Mbps Full Duplex"));
        // 1 Gbps on a 2.5GbE adapter is a router limit, not a problem.
        assert_eq!(network(&[nl("Intel(R) Ethernet Controller I226-V", 1000)], &[])[0].severity, Severity::Healthy);
        // Unknown rating: nothing judged.
        assert_eq!(network(&[nl("USB Ethernet", 100)], &[])[0].severity, Severity::Healthy);
        // Errors.
        let mut bad = nl("Realtek PCIe GbE Family Controller", 1000);
        bad.errors = 5000;
        assert!(network(&[bad], &[]).iter().any(|f| f.title == "Network errors"));
        // Wi-Fi.
        let mut w = nl("Wi-Fi 6E", 0);
        w.wireless = true;
        w.wifi = Some(crate::probe::net::Wifi { signal: 35, channel: Some(6), ..Default::default() });
        let wf = network(&[w.clone()], &[]);
        assert_eq!(wf[0].severity, Severity::NeedsAttention);
        assert!(wf[0].evidence.iter().any(|e| e.contains("2.4 GHz")));
        w.wifi.as_mut().unwrap().signal = 90;
        assert_eq!(network(&[w], &[])[0].severity, Severity::Informational);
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
        // Not at native resolution: not compared.
        assert!(monitor_caps(&caps("DisplayPort", (1280, 720), &[60.0])).is_none());
        // EDID not trusted: nothing said.
        let mut bad = caps("DisplayPort", (1920, 1080), &[60.0]);
        bad.edid = Err("the stored EDID belongs to a different monitor".into());
        assert!(monitor_caps(&bad).is_none());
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
        let f = topology(&t, Some(26100));
        let l = find(&f, "cpu_layout");
        assert_eq!(l.severity, Severity::Informational);
        assert!(l.found.contains("96 MB"), "{}", l.found);
        let hybrid = parse(&fixtures::hybrid()).unwrap();
        assert_eq!(find(&topology(&hybrid, Some(19045)), "hybrid_win10").severity, Severity::PotentialImprovement);
        assert!(!has(&topology(&hybrid, Some(26100)), "hybrid_win10"));
        assert!(!has(&topology(&hybrid, None), "hybrid_win10"), "unknown build: no claim");
        let single = parse(&fixtures::dual_ccd(32, 32)).unwrap();
        assert_eq!(find(&topology(&single, Some(26100)), "cpu_layout").severity, Severity::Healthy);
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
        let low = free_space(&[v("C:", 1000, 150, false), v("D:", 1000, 50, false), v("E:", 100, 15, true)]);
        assert!(!has(&low, "space:C:"), "15% free is fine");
        assert_eq!(find(&low, "space:D:").severity, Severity::PotentialImprovement, "5% on a data drive");
        assert_eq!(find(&low, "space:E:").severity, Severity::NeedsAttention, "system drive under 20 GB");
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
            disabled_services: e(),
            restore_events: e(),
            restore_points: e(),
            checks: Default::default(),
            read_at: 0,
            boot_options: e(),
        };
        let monitor = MonitorCaps {
            label: "Display 1".into(),
            adapter: None,
            connection: None,
            resolution: None,
            native: None,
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
