//! BIOS tuning guide: advice only. Warden never changes BIOS or UEFI settings,
//! never flashes firmware and never applies a recommendation. This module is
//! pure: it turns facts Windows reports into advice for this PC, using the
//! hardware knowledge catalogue (`crate::knowledge::catalogue`) for the
//! settings, their evidence, menu paths, vendor keys and board facts.
//! Navigation is labelled documentation-verified (the vendor's manual, cited)
//! or hardware-verified (checked on a real board); nothing is assumed to exist
//! on every board. The guide is worked out from the current reading every
//! time, so after a hardware change it describes the new hardware; a short
//! note says when the board or processor changed since the last start.
//! Research: `docs/research/0.8-bios-amd.md`, `docs/research/0.8-bios-intel.md`,
//! `research_notes/bios-menu-paths.md`.

use crate::firmware::FirmwareType;
use crate::hw::{CpuFacts, CpuVendor};
use crate::hw_profile::{Category, ChangeReport};
use crate::knowledge::board::BoardVendor;
use crate::knowledge::catalogue::{Catalogue, Computed, Kind, StatusRule};
use crate::knowledge::gpu::{Arch, Chip};
use crate::knowledge::rules::{self, Facts};

pub use crate::knowledge::catalogue::{
    BoardManual, Class, Evidence, OemKeys, OemVerified, Setting, VendorKeys, Verified,
};

/// A menu path for this PC's board, from the catalogue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Nav {
    pub vendor: BoardVendor,
    pub path: String,
    pub verified: Verified,
}

/// This PC's situation for one setting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    /// Worth changing here, and why.
    Suggested(String),
    /// Already as recommended, with the evidence.
    AlreadySet(String),
    /// Keep as is here, and why.
    Keep(String),
    /// Warden can't tell from Windows; what the user can check.
    Unknown(String),
}

#[derive(Debug, PartialEq)]
pub struct Advice<'c> {
    pub setting: &'c Setting,
    pub class: Class,
    pub status: Status,
    /// Paths for this PC's board vendor (empty: not documented for it).
    pub nav: Vec<Nav>,
}

/// What the guide needs, all read-only facts.
#[derive(Default)]
pub struct Input<'a> {
    pub cpu: Option<&'a CpuFacts>,
    pub board_maker: Option<&'a str>,
    pub board_model: Option<&'a str>,
    /// The PC maker Windows reports (Win32_ComputerSystem), for prebuilts and
    /// laptops.
    pub system_maker: Option<&'a str>,
    /// The PC's model (Win32_ComputerSystem), for recognising handhelds.
    pub system_model: Option<&'a str>,
    pub bios_version: Option<&'a str>,
    pub bios_date: Option<&'a str>,
    /// Memory: running and rated speed (MT/s), as the memory finding sees it.
    pub memory: Option<(u32, Option<u32>)>,
    /// Four DDR5 modules at a speed processors support for four
    /// (`findings::hardware::four_ddr5_at_supported_speed`).
    pub four_ddr5: bool,
    pub gpu: Option<(&'a str, Option<Chip>)>,
    pub firmware: Option<FirmwareType>,
    pub secure_boot: Option<bool>,
    pub laptop: Option<bool>,
    /// The processor's microcode, when it is older than Intel's fix for the
    /// 13th and 14th Gen desktop instability (`findings::hardware::vmin_outdated`).
    pub vmin_outdated: Option<u32>,
    /// What changed since the last start (`hw_profile::startup_check`).
    pub changes: Option<&'a ChangeReport>,
}

/// The guide's input from one system snapshot. The graphics card is the first
/// one whose chip Warden knows (a discrete card), else the first listed.
pub fn input(s: &crate::snapshot::SystemSnapshot) -> Input<'_> {
    let inv = &s.inventory;
    let gpu = inv.gpus.iter().find(|g| g.chip.is_some()).or(inv.gpus.first());
    Input {
        cpu: s.facts.cpu.as_ref(),
        board_maker: inv.board_maker.as_deref(),
        board_model: inv.board_model.as_deref(),
        system_maker: inv.system_maker.as_deref(),
        system_model: inv.system_model.as_deref(),
        bios_version: inv.bios_version.as_deref(),
        bios_date: inv.bios_date.as_deref(),
        memory: crate::findings::hardware::running_and_rated(&inv.memory_modules),
        four_ddr5: crate::findings::hardware::four_ddr5_at_supported_speed(&inv.memory_modules),
        gpu: gpu.map(|g| (g.name.as_str(), g.chip)),
        firmware: s.firmware,
        secure_boot: s.secure_boot.clone().ok().flatten(),
        laptop: s.facts.is_laptop(),
        vmin_outdated: crate::findings::hardware::vmin_outdated(s.facts.cpu.as_ref(), &s.platform.microcode),
        changes: Some(&s.hardware.changes),
    }
}

/// The platform, from the chipset in the board name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Platform {
    Am5,
    Am4,
    Lga1700,
    Lga1851,
}

impl Platform {
    /// The name the catalogue uses.
    pub fn id(self) -> &'static str {
        match self {
            Platform::Am5 => "am5",
            Platform::Am4 => "am4",
            Platform::Lga1700 => "lga1700",
            Platform::Lga1851 => "lga1851",
        }
    }
}

pub fn platform(chipset: &str) -> Option<Platform> {
    Some(match chipset {
        "A620" | "B650" | "B650E" | "X670" | "X670E" | "B840" | "B850" | "X870" | "X870E" => Platform::Am5,
        "A320" | "B350" | "X370" | "B450" | "X470" | "A520" | "B550" | "B550A" | "X570" => Platform::Am4,
        "H610" | "B660" | "H670" | "Z690" | "B760" | "H770" | "Z790" => Platform::Lga1700,
        "H810" | "B860" | "Z890" => Platform::Lga1851,
        _ => return None,
    })
}

pub struct Guide<'c> {
    pub vendor: Option<BoardVendor>,
    pub platform: Option<Platform>,
    /// The vendor's keys and reset steps for this platform, when documented.
    pub keys: Option<&'c VendorKeys>,
    /// The PC maker's entry key (prebuilts and laptops), with how sure it is.
    pub oem: Option<&'c OemKeys>,
    /// This board's own recovery facts, when Warden has its manual.
    pub board: Option<&'c BoardManual>,
    /// Why the guide is limited on this PC (laptop, prebuilt, unknown board).
    pub limited: Option<String>,
    /// A handheld gaming PC Warden recognises (its BIOS is the maker's own).
    pub handheld: Option<&'static crate::knowledge::handheld::Handheld>,
    /// Hardware this guide now describes that changed since the last start.
    pub changes: Vec<String>,
    pub advice: Vec<Advice<'c>>,
}

/// A board name whose platform doesn't fit the processor maker (an AM5 board
/// name with an Intel processor): the name isn't trusted, as in `hw_profile`.
fn board_conflicts(i: &Input) -> bool {
    let platform = i.board_model.and_then(crate::knowledge::board::chipset).and_then(platform);
    matches!(
        (platform, i.cpu.map(|c| c.vendor)),
        (Some(Platform::Am5 | Platform::Am4), Some(CpuVendor::Intel))
            | (Some(Platform::Lga1700 | Platform::Lga1851), Some(CpuVendor::Amd))
    )
}

/// The chipset and platform from the board name; neither when the name
/// contradicts the processor.
fn board_platform(i: &Input) -> (Option<&'static str>, Option<Platform>) {
    if board_conflicts(i) {
        return (None, None);
    }
    let chipset = i.board_model.and_then(crate::knowledge::board::chipset);
    (chipset, chipset.and_then(platform))
}

/// This PC as the catalogue's rules see it.
pub fn facts(i: &Input) -> Facts {
    let vendor = i.board_maker.and_then(crate::knowledge::board::vendor);
    let (chipset, platform) = board_platform(i);
    let mut families = Vec::new();
    if let Some(c) = i.cpu {
        if let Some(n) = ryzen_series(&c.model) {
            families.push(format!("ryzen_{n}000"));
        }
        if c.vendor == CpuVendor::Intel {
            match intel_generation(&c.model) {
                Some(IntelGen::RaptorLake) => families.push("intel_raptor_lake".into()),
                Some(IntelGen::ArrowLake) => families.push("intel_arrow_lake_desktop".into()),
                None => {}
            }
        }
    }
    Facts {
        cpu_vendor: i.cpu.and_then(|c| match c.vendor {
            CpuVendor::Amd => Some("amd"),
            CpuVendor::Intel => Some("intel"),
            _ => None,
        }),
        cpu_model: i.cpu.map(|c| c.model.clone()),
        cpu_families: families,
        x3d: i.cpu.map(|c| c.x3d),
        dual_ccd_x3d: i.cpu.map(CpuFacts::dual_ccd_x3d),
        platform: platform.map(Platform::id),
        chipset,
        board_vendor: vendor.map(rules::vendor_id),
        board_model: i.board_model.map(str::to_string),
        gpu_arch: i.gpu.and_then(|(_, chip)| chip).map(|c| rules::arch_id(c.arch)),
        laptop: i.laptop,
    }
}

/// The PC maker's entry from the catalogue, by the system maker or else the
/// board maker Windows reports (prefix, case ignored).
fn oem_keys<'c>(cat: &'c Catalogue, i: &Input) -> Option<&'c OemKeys> {
    [i.system_maker, i.board_maker].into_iter().flatten().find_map(|maker| {
        let m = maker.trim().to_ascii_lowercase();
        cat.oem_keys.iter().find(|o| o.match_makers.iter().any(|p| m.starts_with(&p.to_ascii_lowercase())))
    })
}

/// A manufacturer name without its company suffix, as people say it:
/// "Dell Inc." -> "Dell", "Example Technology Co., Ltd." -> "Example Technology".
fn plain_maker(maker: &str) -> &str {
    const SUFFIXES: &[&str] = &["inc", "corp", "corporation", "co", "ltd", "llc", "limited", "gmbh", "ag", "sa"];
    let mut s = maker.trim();
    loop {
        let t = s.trim_end_matches([',', '.', ' ']);
        let (head, last) = t.rsplit_once(' ').unwrap_or(("", t));
        if head.is_empty() || !SUFFIXES.iter().any(|x| last.trim_end_matches('.').eq_ignore_ascii_case(x)) {
            return t;
        }
        s = head;
    }
}

/// Short notes for hardware the guide describes that changed since the last
/// start. The guide itself always follows the current reading. `oem_maker`:
/// the PC maker's short name when the guide treats this as a prebuilt or
/// laptop ("Dell"); their board model is a part number, so the note names
/// the PC instead.
pub fn change_notes(i: &Input, oem_maker: Option<&str>) -> Vec<String> {
    let Some(r) = i.changes else { return Vec::new() };
    let mut notes = Vec::new();
    if r.affects(Category::Board) {
        let retail = i.board_maker.and_then(crate::knowledge::board::vendor);
        let board = match (retail, oem_maker, i.board_maker, i.board_model) {
            (Some(v), _, _, Some(model)) => format!("the {} {model}", v.name()),
            (None, Some(maker), _, Some(model)) => format!("your {maker} PC (model {model})"),
            (None, Some(maker), _, None) => format!("your {maker} PC"),
            (None, None, Some(maker), Some(model)) => match plain_maker(maker) {
                "" => format!("the {model}"),
                maker => format!("the {maker} {model}"),
            },
            (_, _, _, Some(model)) => format!("the {model}"),
            _ => "the board Windows reports now".to_string(),
        };
        notes.push(format!(
            "The motherboard changed since the last start. This guide now describes {board}; recovery steps \
             and menu paths for the previous board no longer apply."
        ));
    }
    if r.affects(Category::Cpu) {
        let cpu = i.cpu.map(|c| format!("the {}", c.model.trim())).unwrap_or_else(|| "the new processor".into());
        notes.push(format!("The processor changed since the last start. The advice below is for {cpu}."));
    }
    notes
}

/// The guide for this PC from catalogue `cat`.
pub fn build<'c>(cat: &'c Catalogue, i: &Input) -> Guide<'c> {
    // A handheld reports a board maker (ASUS for the ROG Ally), but its BIOS
    // is the device maker's own: treated like a laptop, no board vendor.
    let handheld = crate::knowledge::handheld::identify(i.system_maker, i.system_model, i.board_maker, i.board_model);
    let mut f = facts(i);
    if handheld.is_some() {
        f.board_vendor = None;
        f.laptop = Some(true);
    }
    let vendor = if handheld.is_some() { None } else { i.board_maker.and_then(crate::knowledge::board::vendor) };
    let (chipset, platform) = board_platform(i);
    let laptop = i.laptop == Some(true) || handheld.is_some();
    // Board-specific steps need a board name Warden can trust.
    let conflict = board_conflicts(i);
    // A laptop's or prebuilt's own BIOS: only the maker's entry key.
    // Handhelds: no keyboard keys apply, so no PC maker's key either.
    let oem = if handheld.is_none() && (laptop || vendor.is_none()) { oem_keys(cat, i) } else { None };
    let limited = if let Some(h) = handheld {
        let mut s = format!(
            "This is {} {} {}, a handheld gaming PC. Its BIOS is {}'s own and desktop board manuals \
             don't apply, so Warden shows only general advice. BIOS and driver updates come from {}'s \
             support page for this model: AMD says its own Adrenalin driver package doesn't support handhelds.",
            if h.maker.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" },
            h.maker,
            h.name,
            h.maker,
            h.maker
        );
        if let Some(tools) = h.tools {
            s.push(' ');
            s.push_str(tools);
        }
        Some(s)
    } else if laptop {
        Some(
            "This is a laptop. Laptop BIOS menus usually hide memory and processor tuning, and the maker sets \
             power and cooling for that model; desktop board manuals don't apply. Warden shows only general \
             advice; check the maker's support page for what your model allows."
                .to_string(),
        )
    } else if let (None, Some(o)) = (vendor, oem) {
        Some(format!(
            "This looks like a {} PC with the maker's own BIOS, whose menus differ by model. Warden shows only \
             general advice and how to get into the BIOS; check {}'s support page for your model, and don't \
             guess at settings you can't find.",
            o.maker, o.maker
        ))
    } else if conflict {
        Some(
            "The board name Windows reports doesn't fit the processor (an AMD board name with an Intel \
             processor, or the reverse), so Warden doesn't trust it: board-specific menu paths and recovery \
             steps are left out. Your board's manual has them."
                .to_string(),
        )
    } else if vendor.is_none() {
        Some(
            "Warden doesn't recognise the board maker (this may be a prebuilt PC with the maker's own BIOS). \
             Settings below may be named differently or be missing; don't guess at settings you can't find."
                .to_string(),
        )
    } else if platform.is_none() {
        Some("Warden couldn't tell the board's chipset from its name, so platform-specific advice is left out.".into())
    } else {
        None
    };
    let mut advice = Vec::new();
    for setting in &cat.settings {
        if !setting.applies.matches(&f) {
            continue;
        }
        let (class, status) = match &setting.status {
            StatusRule::Computed(Computed::BiosUpdate) => match i.vmin_outdated {
                Some(r) => (Class::Recommended, vmin_update_status(i, r)),
                None => (setting.class, bios_update_status(i)),
            },
            // Handhelds have their memory on board (ASUS and Lenovo spec pages):
            // there is no memory profile to turn on.
            StatusRule::Computed(Computed::MemoryProfile) if handheld.is_some() => continue,
            StatusRule::Computed(Computed::MemoryProfile) => match memory_profile_status(i, chipset) {
                Some(s @ Status::Keep(_)) => (Class::LeaveAsIs, s),
                Some(s) => (setting.class, s),
                None => continue,
            },
            StatusRule::Computed(Computed::Rebar) => match rebar_status(i, setting.class, &f) {
                Some(cs) => cs,
                None => continue,
            },
            StatusRule::Computed(Computed::KeepSecurity) => (setting.class, keep_security_status(i)),
            StatusRule::Variants(v) => match v.iter().find(|v| v.applies.matches(&f)) {
                Some(v) => (setting.class, status_of(v.kind, &v.text)),
                None => continue,
            },
        };
        // Desktop board manuals don't describe a laptop's BIOS.
        let nav = if laptop {
            Vec::new()
        } else {
            cat.menu_paths
                .iter()
                .filter(|n| n.setting == setting.id && Some(n.vendor) == vendor && n.applies.matches(&f))
                .map(|n| Nav { vendor: n.vendor, path: n.path.clone(), verified: n.verified.clone() })
                .collect()
        };
        advice.push(Advice { setting, class, status, nav });
    }
    // Keys are per vendor and platform (and series): AM5 keys are never shown
    // for an Intel board of the same maker.
    let keys = if laptop {
        None
    } else {
        cat.vendor_keys.iter().find(|k| {
            Some(k.vendor) == vendor
                && platform.is_some_and(|p| k.platform.eq_ignore_ascii_case(p.id()))
                && k.applies.matches(&f)
        })
    };
    // Recovery facts only for this exact board, never a similar one.
    let board = if laptop || conflict {
        None
    } else {
        i.board_model.and_then(|m| {
            let m = rules::normalize_model(m);
            cat.boards
                .iter()
                .find(|b| Some(b.vendor) == vendor && b.match_models.iter().any(|x| rules::normalize_model(x) == m))
        })
    };
    Guide {
        vendor,
        platform,
        keys,
        oem,
        board,
        limited,
        handheld,
        changes: change_notes(i, oem.map(|o| o.maker.as_str())),
        advice,
    }
}

fn status_of(kind: Kind, text: &str) -> Status {
    let t = text.to_string();
    match kind {
        Kind::Suggested => Status::Suggested(t),
        Kind::AlreadySet => Status::AlreadySet(t),
        Kind::Keep => Status::Keep(t),
        Kind::Unknown => Status::Unknown(t),
    }
}

fn bios_version_text(i: &Input) -> String {
    match (i.bios_version, i.bios_date) {
        (Some(v), Some(d)) => format!("BIOS {v} from {d}."),
        (Some(v), None) => format!("BIOS {v}."),
        _ => "Warden couldn't read the BIOS version.".into(),
    }
}

/// The processor still runs microcode from before Intel's fix: the same advice
/// as the critical issue on Diagnostics (`findings::hardware`, `intel_vmin`).
fn vmin_update_status(i: &Input, revision: u32) -> Status {
    Status::Suggested(format!(
        "{} This processor runs microcode {revision:#x}. Intel recommends 0x12F or later, which a newer BIOS brings: \
         it prevents the damage from elevated voltage that affects these processors. If your drive is encrypted, \
         have the BitLocker recovery key at hand first.",
        bios_version_text(i)
    ))
}

fn bios_update_status(i: &Input) -> Status {
    let ver = bios_version_text(i);
    Status::Unknown(format!(
        "{ver} Warden can't check online whether a newer one exists; your board maker's support page for this \
         exact model lists versions and what each fixes."
    ))
}

fn memory_profile_status(i: &Input, chipset: Option<&str>) -> Option<Status> {
    let (running, rated) = i.memory?;
    // The same judgement as the memory finding on Diagnostics.
    if let (Some(true), Some(r)) = (i.laptop, rated) {
        if crate::findings::hardware::below_rated(running, r) {
            return Some(Status::Keep(format!(
                "Your memory runs at {running} MT/s; the modules indicate {r} MT/s. {}",
                crate::findings::hardware::LAPTOP_MEMORY_NOTE
            )));
        }
    }
    // Intel's H610 and H810 don't support memory overclocking (Intel ARK), so
    // their boards may not offer a profile at all.
    let h_series = if matches!(chipset, Some("H610" | "H810")) {
        " Intel's H610 and H810 chipsets don't support memory overclocking, so this board may not offer the profile."
    } else {
        ""
    };
    Some(match rated {
        Some(r) if crate::findings::hardware::below_rated(running, r) && i.four_ddr5 => Status::Keep(format!(
            "Your four memory modules run at {running} MT/s; they indicate {r} MT/s. {} Leave it as it is.",
            crate::findings::hardware::FOUR_DDR5_NOTE
        )),
        Some(r) if crate::findings::hardware::below_rated(running, r) => Status::Suggested(format!(
            "Your memory runs at {running} MT/s; the modules indicate {r} MT/s. Turning on the profile runs \
             them at the speed they're sold for.{h_series}"
        )),
        Some(r) if crate::findings::hardware::above_rated(running, r) => {
            Status::AlreadySet(format!("Your memory runs at {running} MT/s, faster than its rated {r} MT/s."))
        }
        Some(r) => Status::AlreadySet(format!("Your memory already runs at {running} MT/s, its rated {r} MT/s.")),
        None => Status::Unknown(format!(
            "Your memory runs at {running} MT/s. Warden couldn't tell its rated speed; the box or the part \
             number on the module shows it.{h_series}"
        )),
    })
}

/// Whether this processor is known to support Resizable BAR with this card:
/// every AM5, LGA1700 and LGA1851 one; on AM4 Ryzen 5000, and with Radeon and
/// Arc also Ryzen 3000 except the older 3200G and 3400G (NVIDIA lists Ryzen
/// 5000 only). False is "not known", not "no".
fn rebar_processor(f: &Facts, arch: Arch) -> bool {
    let family = |x: &str| f.cpu_families.iter().any(|c| c == x);
    match f.platform {
        Some("am4") => {
            let nvidia = matches!(arch, Arch::Ampere | Arch::Ada | Arch::Blackwell);
            let model = f.cpu_model.as_deref().unwrap_or("");
            let older = ["3200G", "3400G"].iter().any(|m| model.contains(m));
            family("ryzen_5000") || (family("ryzen_3000") && !nvidia && !older)
        }
        p => p.is_some(),
    }
}

/// Resizable BAR for this PC. `class` is the catalogue's; Intel Arc needs it
/// (Recommended) and legacy boot rules it out (Leave as it is).
fn rebar_status(i: &Input, class: Class, f: &Facts) -> Option<(Class, Status)> {
    let (_, chip) = i.gpu?;
    let arch = chip?.arch;
    if i.firmware == Some(FirmwareType::Bios) {
        return Some((
            Class::LeaveAsIs,
            Status::Keep(
                "Windows started in legacy (CSM) mode. Resizable BAR needs UEFI mode, and switching modes \
                 needs the system disk converted first, so Warden doesn't suggest it here."
                    .into(),
            ),
        ));
    }
    let check = "Warden can't read whether it's on: AMD Software (Performance > Tuning or System) or the NVIDIA \
                 Control Panel (System Information) shows it.";
    let known = rebar_processor(f, arch);
    let needs = "It also needs a processor and BIOS that support it, and Warden can't tell whether yours do.";
    Some(match arch {
        Arch::Alchemist | Arch::Battlemage if !known => (
            Class::Recommended,
            Status::Unknown(format!(
                "Intel Arc graphics need Resizable BAR for their normal performance. {needs} {check}"
            )),
        ),
        Arch::Alchemist | Arch::Battlemage => (
            Class::Recommended,
            Status::Suggested(format!("Intel Arc graphics need Resizable BAR for their normal performance. {check}")),
        ),
        Arch::Rdna2 | Arch::Rdna3 | Arch::Rdna4 | Arch::Ampere | Arch::Ada | Arch::Blackwell if !known => {
            (class, Status::Unknown(format!("Your graphics card supports it. {needs} {check}")))
        }
        Arch::Rdna2 | Arch::Rdna3 | Arch::Rdna4 | Arch::Ampere | Arch::Ada | Arch::Blackwell => (
            class,
            Status::Suggested(format!(
                "Your graphics card supports it. The effect depends on the game: usually a few percent, from about \
                 4% less to 17.5% more in one 2026 test of ten games. {check}"
            )),
        ),
        // Older generations (Polaris to RDNA 1, Maxwell to Turing): Warden has
        // no source that they support Resizable BAR, so nothing is said, as
        // for a card it doesn't know (the behaviour before 0.9.0 named them).
        Arch::Polaris | Arch::Vega | Arch::Rdna1 | Arch::Maxwell | Arch::Pascal | Arch::Volta | Arch::Turing => {
            return None
        }
    })
}

fn keep_security_status(i: &Input) -> Status {
    match i.secure_boot {
        Some(true) => Status::AlreadySet("Secure Boot is on.".into()),
        Some(false) if i.firmware == Some(FirmwareType::Bios) => Status::Keep(
            "Secure Boot is off, and Windows started in legacy (CSM) mode, which can't use it. Switching to \
             UEFI needs the system disk converted first (Microsoft's MBR2GPT tool), so it isn't a BIOS-only \
             change. Some games and anti-cheats (Call of Duty, Battlefield 6, Riot Vanguard, FACEIT) require Secure Boot."
                .into(),
        ),
        Some(false) => Status::Suggested(
            "Secure Boot is off. Some games and anti-cheats (Call of Duty, Battlefield 6, Riot Vanguard, FACEIT) require it. Turning it on \
             changes what BitLocker measures, so have your recovery key first if your drive is encrypted. If \
             Windows doesn't start afterwards, turn it off again."
                .into(),
        ),
        None => Status::Keep("Warden couldn't read the Secure Boot state.".into()),
    }
}

/// "Ryzen 7 9800X3D" -> 9, "Ryzen 5 7600" -> 7 (desktop series digit).
fn ryzen_series(model: &str) -> Option<u32> {
    let after = model.split("Ryzen").nth(1)?;
    // "Ryzen 7 PRO 9745" is a Ryzen 9000 too.
    let num = after.split_whitespace().filter(|w| !w.eq_ignore_ascii_case("PRO")).nth(1)?;
    let digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
    (digits.len() == 4).then(|| digits[..1].parse().ok()).flatten()
}

#[derive(Debug, PartialEq, Eq)]
enum IntelGen {
    /// 13th and 14th Gen Core desktop (affected by the Vmin shift issue).
    RaptorLake,
    /// Core Ultra 200S (Arrow Lake desktop).
    ArrowLake,
}

fn intel_generation(model: &str) -> Option<IntelGen> {
    let m = model.to_ascii_lowercase();
    if let Some(pos) = m.find("ultra") {
        // "Intel(R) Core(TM) Ultra 9 285K": a 3-digit model from 200 with a
        // desktop suffix (K, KF, F or none); V, H and U are laptop parts.
        let token = m[pos..]
            .split_whitespace()
            .find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()) && w.len() >= 3)?;
        let (num, suffix) = token.split_at(token.chars().take_while(|c| c.is_ascii_digit()).count());
        let desktop = matches!(suffix, "" | "k" | "kf" | "f");
        return (num.len() == 3 && num.starts_with('2') && desktop).then_some(IntelGen::ArrowLake);
    }
    let pos = m.find("i3-").or(m.find("i5-")).or(m.find("i7-")).or(m.find("i9-"))?;
    let tail = m[pos + 3..].split_whitespace().next()?;
    let num: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
    // Intel's guidance covers desktop parts; H, HX, U and P are laptop processors.
    let laptop = tail[num.len()..].contains(['h', 'u', 'p']);
    (num.len() == 5 && (num.starts_with("13") || num.starts_with("14")) && !laptop).then_some(IntelGen::RaptorLake)
}

#[cfg(test)]
fn built_in_catalogue() -> &'static Catalogue {
    static C: std::sync::OnceLock<Catalogue> = std::sync::OnceLock::new();
    C.get_or_init(|| crate::knowledge::catalogue::built_in().expect("built-in catalogue"))
}

/// `build` with the built-in catalogue (tests).
#[cfg(test)]
fn test_build(i: &Input) -> Guide<'static> {
    build(built_in_catalogue(), i)
}

#[cfg(test)]
mod golden;
#[cfg(test)]
mod matrix;
#[cfg(test)]
mod tests;
