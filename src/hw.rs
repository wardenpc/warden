//! Shared hardware facts (v0.5): the single source the recommendation engine,
//! catalogue applicability, driver health and network diagnostics read.
//!
//! Read-only. Built from `sysinfo::collect` (bounded in-process WMI queries)
//! plus fast native reads: network adapter driver keys in the registry and
//! `GetSystemPowerStatus`. Never touches game processes.
//!
//! Everything derived from names (CPU family, X3D, CCD count, driver display
//! versions) is done by pure functions with fixture tests, and every inference
//! says how sure it is rather than guessing silently.

use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

use crate::sysinfo::SystemInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CpuVendor {
    Amd,
    Intel,
    Other,
}

#[derive(Clone, Debug)]
pub struct CpuFacts {
    pub vendor: CpuVendor,
    pub model: String,
    pub cores: Option<u32>,
    pub threads: Option<u32>,
    /// AMD 3D V-Cache part ("X3D" in the model name).
    pub x3d: bool,
    /// Number of core complex dies, when it can be inferred from the model
    /// and core count. `None` = unknown (never guessed as 1).
    pub ccds: Option<u32>,
    /// Intel hybrid (P-cores + E-cores), inferred from threads < 2 x cores.
    pub hybrid: Option<bool>,
}

impl CpuFacts {
    /// AMD X3D with two CCDs (e.g. 7950X3D, 9950X3D): only one CCD has the
    /// extra cache, and AMD's driver steers games to it using Windows' core
    /// parking under the Balanced plan.
    pub fn dual_ccd_x3d(&self) -> bool {
        self.vendor == CpuVendor::Amd && self.x3d && self.ccds == Some(2) && !self.x3d_on_both_ccds()
    }

    /// "X3D2" parts (Ryzen 9 9950X3D2, 2026) have 3D V-Cache on both CCDs, so
    /// there is no cache CCD for games to be steered to. TechPowerUp measured
    /// gaming "nearly identical" without Game Bar; Game Bar still parks the
    /// second CCD, which saves power.
    pub fn x3d_on_both_ccds(&self) -> bool {
        self.vendor == CpuVendor::Amd && model_tokens(&self.model).any(|w| w.to_ascii_uppercase().ends_with("X3D2"))
    }
}

/// Is this PC's processor an AMD X3D with the extra cache on one of two CCDs
/// ([`CpuFacts::dual_ccd_x3d`])? Read once; false when it can't be read.
pub fn cache_on_one_of_two_ccds() -> bool {
    static R: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *R.get_or_init(|| {
        let name = crate::probe::cpu::name();
        let cores = crate::probe::cpu::read().ok().map(|t| t.cores.len() as u32);
        name.is_some_and(|n| cpu_facts(&n, cores, None).dual_ccd_x3d())
    })
}

/// The words of a processor name ("AMD", "Ryzen", "9950X3D2", ...).
fn model_tokens(model: &str) -> impl Iterator<Item = &str> {
    model.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty())
}

impl CpuFacts {
    /// Short description of the cache layout for summaries, if it matters.
    pub fn vcache_label(&self) -> Option<&'static str> {
        if self.x3d_on_both_ccds() {
            Some("3D V-Cache on both CCDs")
        } else if self.dual_ccd_x3d() {
            Some("3D V-Cache on one of two CCDs")
        } else if self.x3d {
            Some("3D V-Cache")
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
    /// "Microsoft Basic Display Adapter": no vendor driver is installed.
    MicrosoftBasic,
    Other,
}

#[derive(Clone, Debug)]
pub struct GpuFacts {
    pub vendor: GpuVendor,
    pub name: String,
    /// Windows driver version as reported by Windows (e.g. 32.0.15.6094).
    pub driver_raw: Option<String>,
    /// The manufacturer's own version number, when it can be derived exactly
    /// (NVIDIA 560.94, Intel 101.6299). None for AMD: Adrenalin versions can't
    /// be derived from the Windows version.
    pub driver_vendor_version: Option<String>,
    pub driver_date: Option<String>,
}

impl GpuFacts {
    /// An Intel Arc graphics card: "Arc" followed by an Alchemist or Battlemage
    /// card model ("Intel(R) Arc(TM) B580 Graphics", "Arc(TM) Pro B60"). Arc-branded
    /// integrated graphics ("Intel(R) Arc(TM) Graphics", "Arc(TM) 140V GPU") are not cards.
    pub fn is_intel_arc(&self) -> bool {
        let card_model = |w: &str| {
            let mut c = w.chars();
            matches!(c.next(), Some('A' | 'a' | 'B' | 'b'))
                && (3..=4).contains(&w.len())
                && c.all(|d| d.is_ascii_digit())
        };
        let mut words = self.name.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty());
        self.vendor == GpuVendor::Intel && words.any(|w| w.eq_ignore_ascii_case("arc")) && words.any(card_model)
    }

    /// A GeForce RTX 40 series or newer card, desktop or laptop: the ones with
    /// DLSS Frame Generation. Workstation cards (RTX 4000, RTX A4000) use the
    /// same numbers for other generations, so they don't count.
    pub fn is_rtx_40_or_newer(&self) -> bool {
        let mut words = model_tokens(&self.name).skip_while(|w| !w.eq_ignore_ascii_case("geforce")).skip(1);
        self.vendor == GpuVendor::Nvidia
            && words.next().is_some_and(|w| w.eq_ignore_ascii_case("rtx"))
            && words.next().is_some_and(|w| w.len() == 4 && w.parse::<u32>().is_ok_and(|n| n >= 4000))
    }
}

/// One advanced property of a network adapter driver (standardized `*Keyword`
/// or vendor keyword) as declared in the driver's `Ndi\Params`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NicProp {
    pub keyword: String,
    /// Display name from the driver (ParamDesc), e.g. "Energy Efficient Ethernet".
    pub label: Option<String>,
    /// The value set in the adapter's key, if any. None = driver default.
    pub value: Option<String>,
    pub default: Option<String>,
    /// (value, label) choices for enum properties; empty for numbers/strings.
    pub options: Vec<(String, String)>,
}

impl NicProp {
    /// The value in effect: the set value, else the driver default.
    pub fn effective(&self) -> Option<&str> {
        self.value.as_deref().or(self.default.as_deref())
    }

    /// Label for the value in effect ("Disabled"), falling back to the raw value.
    pub fn effective_label(&self) -> Option<String> {
        let v = self.effective()?;
        Some(self.options.iter().find(|(k, _)| k == v).map(|(_, l)| l.clone()).unwrap_or_else(|| v.to_string()))
    }

    /// True when the driver offers `value` as a choice.
    pub fn offers(&self, value: &str) -> bool {
        self.options.iter().any(|(k, _)| k == value)
    }
}

#[derive(Clone, Debug, Default)]
pub struct NicFacts {
    /// NetCfgInstanceId ({GUID}), also the Tcpip interface key name.
    pub guid: String,
    pub description: String,
    /// Driver key path under HKLM (Control\Class\{4d36e972-...}\NNNN).
    pub class_path: String,
    pub wireless: bool,
    pub props: Vec<NicProp>,
    /// PnPCapabilities: 0x18 / 24 means "allow the computer to turn off this
    /// device to save power" is cleared. None = not set (Windows default).
    pub pnp_capabilities: Option<u32>,
    /// The driver version from the adapter's driver key (DriverVersion), e.g. "2.1.4.3".
    pub driver_version: Option<String>,
}

impl NicFacts {
    pub fn prop(&self, keyword: &str) -> Option<&NicProp> {
        self.props.iter().find(|p| p.keyword.eq_ignore_ascii_case(keyword))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerFacts {
    /// A system battery exists (laptop/handheld). None = Windows didn't say.
    pub battery_present: Option<bool>,
    pub on_ac: Option<bool>,
    /// Battery saver (Windows 11: Energy saver) is on (`SystemStatusFlag`,
    /// Windows 10 and later). None = Windows didn't say.
    pub battery_saver: Option<bool>,
}

#[derive(Clone, Debug, Default)]
pub struct HwFacts {
    pub cpu: Option<CpuFacts>,
    pub gpus: Vec<GpuFacts>,
    /// Windows build number (e.g. 26100).
    pub windows_build: Option<u32>,
    pub board: Option<String>,
    pub bios: Option<String>,
    /// Network adapters in use: connected now, with an IPv4 address.
    pub nics: Vec<NicFacts>,
    pub power: PowerFacts,
    /// Win32_ComputerSystem.PCSystemType: 1 desktop, 2 mobile, 3 workstation.
    pub pc_system_type: Option<u64>,
    pub errors: Vec<String>,
}

impl HwFacts {
    /// A laptop or handheld, the one rule every page uses. A battery means yes,
    /// except that a UPS on USB looks like one too: so not on a PC whose
    /// firmware says desktop and whose board is a desktop board by maker and
    /// chipset. With only one of those two signs the battery decides, because
    /// calling a laptop a desktop would offer it changes to its power limits.
    pub fn is_laptop(&self) -> Option<bool> {
        use crate::knowledge::board;
        let desktop_board =
            || self.board.as_deref().is_some_and(|b| board::vendor(b).is_some() && board::chipset(b).is_some());
        match self.pc_system_type {
            Some(2) => Some(true),
            Some(1 | 3) if self.power.battery_present == Some(true) && desktop_board() => Some(false),
            _ => self.power.battery_present,
        }
    }
}

/// Collect everything (blocking; run on a worker thread).
#[cfg(test)]
pub fn collect() -> HwFacts {
    collect_all().0
}

/// Facts plus the inventory they were derived from (blocking; worker thread).
pub fn collect_all() -> (HwFacts, SystemInfo) {
    let info = crate::sysinfo::collect();
    let mut f = from_sysinfo(&info);
    match read_nics() {
        Ok(n) => f.nics = n,
        Err(e) => f.errors.push(format!("Network adapter details: {e}")),
    }
    f.power = read_power();
    (f, info)
}

/// Pure: facts derivable from the inventory.
pub fn from_sysinfo(info: &SystemInfo) -> HwFacts {
    HwFacts {
        cpu: info.cpu.as_deref().map(|m| cpu_facts(m, info.cpu_cores, info.cpu_threads)),
        gpus: info
            .gpus
            .iter()
            .map(|g| {
                let vendor = gpu_vendor(&g.name);
                GpuFacts {
                    vendor,
                    name: g.name.clone(),
                    driver_raw: g.driver_version.clone(),
                    driver_vendor_version: g.driver_version.as_deref().and_then(|v| vendor_driver_version(vendor, v)),
                    driver_date: g.driver_date.clone(),
                }
            })
            .collect(),
        windows_build: info.os_build.as_deref().and_then(parse_build),
        board: info.board.clone(),
        bios: info.bios.clone(),
        nics: Vec::new(),
        power: PowerFacts::default(),
        pc_system_type: info.pc_system_type,
        errors: info.errors.clone(),
    }
}

// ---------------------------------------------------------------------------
// CPU
// ---------------------------------------------------------------------------

pub fn cpu_facts(model: &str, cores: Option<u32>, threads: Option<u32>) -> CpuFacts {
    let m = model.trim();
    let lower = m.to_ascii_lowercase();
    let vendor = if lower.contains("amd") || lower.contains("ryzen") || lower.contains("threadripper") {
        CpuVendor::Amd
    } else if lower.contains("intel") {
        CpuVendor::Intel
    } else {
        CpuVendor::Other
    };
    // "9800X3D", and "9950X3D2" (V-Cache on both CCDs).
    let x3d = vendor == CpuVendor::Amd
        && model_tokens(m).any(|w| {
            let w = w.to_ascii_uppercase();
            w.ends_with("X3D") || w.ends_with("X3D2")
        });
    let ccds = if vendor == CpuVendor::Amd { amd_ccds(&lower, cores) } else { None };
    let hybrid = match (vendor, cores, threads) {
        (CpuVendor::Intel, Some(c), Some(t)) if c > 0 => Some(t < 2 * c && t > c),
        _ => None,
    };
    CpuFacts { vendor, model: m.to_string(), cores, threads, x3d, ccds, hybrid }
}

/// CCD count for Ryzen parts. Chiplet Ryzens (desktop, HX laptops, Ryzen AI
/// Max) use CCDs of at most 8 cores, so more than 8 cores means two CCDs.
/// Monolithic laptop chips (U/HS/H, Ryzen AI non-Max) have one die. Anything
/// else (Threadripper/EPYC, missing core count) is unknown.
fn amd_ccds(lower: &str, cores: Option<u32>) -> Option<u32> {
    if !lower.contains("ryzen") || lower.contains("threadripper") {
        return None;
    }
    let cores = cores?;
    let monolithic = if lower.contains("ryzen ai") {
        !lower.contains("max")
    } else {
        let model_tok = lower
            .split_whitespace()
            .find(|w| w.len() >= 4 && w.as_bytes()[..4].iter().all(u8::is_ascii_digit))
            .unwrap_or("");
        let suffix = model_tok.trim_start_matches(|c: char| c.is_ascii_digit());
        matches!(suffix, "u" | "h" | "hs" | "ge" | "g")
    };
    if monolithic {
        Some(1)
    } else if cores > 8 {
        Some(2)
    } else {
        Some(1)
    }
}

// ---------------------------------------------------------------------------
// GPU and driver versions
// ---------------------------------------------------------------------------

pub fn gpu_vendor(name: &str) -> GpuVendor {
    let l = name.to_ascii_lowercase();
    if l.contains("microsoft basic display") || l.contains("microsoft basic render") {
        GpuVendor::MicrosoftBasic
    } else if l.contains("nvidia") || l.contains("geforce") || l.contains("quadro") || l.contains("rtx ") {
        GpuVendor::Nvidia
    } else if l.contains("amd") || l.contains("radeon") || l.contains("ati ") {
        GpuVendor::Amd
    } else if l.contains("intel") || l.contains("arc ") {
        GpuVendor::Intel
    } else {
        GpuVendor::Other
    }
}

/// The manufacturer's version number derived exactly from the Windows driver
/// version, or None when there is no exact mapping.
/// - NVIDIA: last 5 digits of (3rd field . 4th field padded to 4): 32.0.15.6094 -> 560.94
/// - Intel graphics: 3rd.4th when the 3rd field is >= 100: 32.0.101.6299 -> 101.6299
pub fn vendor_driver_version(vendor: GpuVendor, raw: &str) -> Option<String> {
    let parts: Vec<&str> = raw.trim().split('.').collect();
    if parts.len() != 4 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    match vendor {
        GpuVendor::Nvidia => {
            if parts[3].len() > 4 {
                return None;
            }
            let joined = format!("{}{:0>4}", parts[2], parts[3]);
            if joined.len() < 5 {
                return None;
            }
            let last5 = &joined[joined.len() - 5..];
            Some(format!("{}.{}", &last5[..3], &last5[3..]))
        }
        GpuVendor::Intel => {
            let third: u32 = parts[2].parse().ok()?;
            (third >= 100).then(|| format!("{}.{}", parts[2], parts[3]))
        }
        _ => None,
    }
}

/// Numeric comparison of dotted versions (missing fields count as 0). None if
/// either isn't purely numeric.
pub fn cmp_versions(a: &str, b: &str) -> Option<std::cmp::Ordering> {
    let parse = |s: &str| -> Option<Vec<u64>> { s.trim().split('.').map(|p| p.parse::<u64>().ok()).collect() };
    let (mut x, mut y) = (parse(a)?, parse(b)?);
    let n = x.len().max(y.len());
    x.resize(n, 0);
    y.resize(n, 0);
    Some(x.cmp(&y))
}

fn parse_build(s: &str) -> Option<u32> {
    s.trim().split('.').next()?.parse().ok()
}

// ---------------------------------------------------------------------------
// Network adapters (driver keys; read-only)
// ---------------------------------------------------------------------------

pub const NET_CLASS: &str = r"SYSTEM\CurrentControlSet\Control\Class\{4d36e972-e325-11ce-bfc1-08002be10318}";

/// Advanced properties Warden shows in diagnostics (others are ignored).
/// Standardized keywords are documented by Microsoft (NDIS "Standardized INF
/// keywords"); the vendor ones are common names for green/power features.
pub const INTERESTING_PROPS: &[&str] = &[
    "*SpeedDuplex",
    "*EEE",
    "*InterruptModeration",
    "*RSS",
    "*NumRssQueues",
    "*RscIPv4",
    "*RscIPv6",
    "*ReceiveBuffers",
    "*TransmitBuffers",
    "*FlowControl",
    "*LsoV2IPv4",
    "*LsoV2IPv6",
    "*IPChecksumOffloadIPv4",
    "*TCPChecksumOffloadIPv4",
    "*TCPChecksumOffloadIPv6",
    "*UDPChecksumOffloadIPv4",
    "*UDPChecksumOffloadIPv6",
    "*JumboPacket",
    "*SelectiveSuspend",
    "*WakeOnMagicPacket",
    "*WakeOnPattern",
    "*DeviceSleepOnDisconnect",
    "EnableGreenEthernet",
    "GreenEthernet",
    "AdvancedEEE",
    "EEELinkAdvertisement",
    "PowerSavingMode",
    "ULPMode",
    "EnablePME",
    "ITR",
];

/// Driver keys of the network adapters in use: an IPv4 address and connected
/// now (`tweaks::active_interface_guids`). A disconnected adapter with a stale
/// DHCP lease is left out.
pub fn read_nics() -> Result<Vec<NicFacts>, String> {
    let active = crate::tweaks::active_interface_guids()?;
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let class = hklm.open_subkey_with_flags(NET_CLASS, KEY_READ).map_err(|e| format!("adapter list: {e}"))?;
    let mut out = Vec::new();
    for sub in class.enum_keys().flatten() {
        if sub.len() != 4 || !sub.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Ok(k) = class.open_subkey_with_flags(&sub, KEY_READ) else { continue };
        let Ok(guid) = k.get_value::<String, _>("NetCfgInstanceId") else { continue };
        if !active.iter().any(|a| a.eq_ignore_ascii_case(&guid)) {
            continue;
        }
        let description = k.get_value::<String, _>("DriverDesc").unwrap_or_else(|_| guid.clone());
        let if_type = reg_u32_or_sz(&k, "*IfType");
        let props = read_props(&k);
        out.push(NicFacts {
            guid,
            description,
            class_path: format!(r"{NET_CLASS}\{sub}"),
            wireless: if_type == Some(71),
            props,
            pnp_capabilities: reg_u32_or_sz(&k, "PnPCapabilities"),
            driver_version: k.get_value::<String, _>("DriverVersion").ok().filter(|v| !v.trim().is_empty()),
        });
    }
    Ok(out)
}

fn reg_u32_or_sz(k: &RegKey, name: &str) -> Option<u32> {
    k.get_value::<u32, _>(name).ok().or_else(|| k.get_value::<String, _>(name).ok().and_then(|s| s.trim().parse().ok()))
}

fn read_props(k: &RegKey) -> Vec<NicProp> {
    let Ok(params) = k.open_subkey_with_flags(r"Ndi\Params", KEY_READ) else { return Vec::new() };
    let mut out = Vec::new();
    for kw in params.enum_keys().flatten() {
        if !INTERESTING_PROPS.iter().any(|i| i.eq_ignore_ascii_case(&kw)) {
            continue;
        }
        let Ok(p) = params.open_subkey_with_flags(&kw, KEY_READ) else { continue };
        let options = p
            .open_subkey_with_flags("enum", KEY_READ)
            .map(|e| {
                let mut v: Vec<(String, String)> =
                    e.enum_values().flatten().map(|(name, val)| (name, val.to_string().trim().to_string())).collect();
                v.sort_by(|a, b| a.0.cmp(&b.0));
                v
            })
            .unwrap_or_default();
        out.push(NicProp {
            value: k
                .get_value::<String, _>(&kw)
                .ok()
                .or_else(|| k.get_value::<u32, _>(&kw).ok().map(|d| d.to_string())),
            label: p.get_value::<String, _>("ParamDesc").ok(),
            default: p.get_value::<String, _>("default").ok(),
            keyword: kw,
            options,
        });
    }
    out.sort_by_key(|p| INTERESTING_PROPS.iter().position(|i| i.eq_ignore_ascii_case(&p.keyword)));
    out
}

// ---------------------------------------------------------------------------
// Power source
// ---------------------------------------------------------------------------

/// Is the PC plugged in now? None: Windows doesn't say.
pub fn on_ac_now() -> Option<bool> {
    read_power().on_ac
}

fn read_power() -> PowerFacts {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    let mut s: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    if unsafe { GetSystemPowerStatus(&mut s) } == 0 {
        return PowerFacts::default();
    }
    power_from(s.ACLineStatus, s.BatteryFlag, s.SystemStatusFlag)
}

/// Pure: ACLineStatus 0/1/255, BatteryFlag 128 = no system battery, 255 =
/// unknown, SystemStatusFlag 0 = battery saver off, 1 = on.
fn power_from(ac_line: u8, battery_flag: u8, status_flag: u8) -> PowerFacts {
    PowerFacts {
        battery_present: match battery_flag {
            255 => None,
            f => Some(f & 128 == 0),
        },
        on_ac: match ac_line {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
        battery_saver: match status_flag {
            0 => Some(false),
            1 => Some(true),
            _ => None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn amd_x3d_and_ccds() {
        let c = cpu_facts("AMD Ryzen 9 7950X3D 16-Core Processor", Some(16), Some(32));
        assert!(c.x3d && c.ccds == Some(2) && c.dual_ccd_x3d());
        let c = cpu_facts("AMD Ryzen 9 9950X3D 16-Core Processor            ", Some(16), Some(32));
        assert!(c.dual_ccd_x3d(), "trailing padding from WMI");
        let c = cpu_facts("AMD Ryzen 9 7900X3D 12-Core Processor", Some(12), Some(24));
        assert!(c.dual_ccd_x3d());
        for single in [
            "AMD Ryzen 7 7800X3D 8-Core Processor",
            "AMD Ryzen 7 9800X3D 8-Core Processor",
            "AMD Ryzen 7 5800X3D 8-Core Processor",
        ] {
            let c = cpu_facts(single, Some(8), Some(16));
            assert!(c.x3d && c.ccds == Some(1) && !c.dual_ccd_x3d(), "{single}");
        }
        let c = cpu_facts("AMD Ryzen 9 7950X 16-Core Processor", Some(16), Some(32));
        assert!(!c.x3d && c.ccds == Some(2) && !c.dual_ccd_x3d());
        assert_eq!(c.vcache_label(), None);
    }

    #[test]
    fn x3d2_has_vcache_on_both_ccds() {
        // Ryzen 9 9950X3D2 (2026): 96 MB L3 on each CCD, nothing to steer games to.
        // The name string is assumed from AMD's pattern: unverified until a beta
        // tester's ProcessorNameString arrives.
        let c = cpu_facts("AMD Ryzen 9 9950X3D2 16-Core Processor", Some(16), Some(32));
        assert!(c.x3d, "recognised as X3D");
        assert!(c.x3d_on_both_ccds());
        assert_eq!(c.ccds, Some(2));
        assert!(!c.dual_ccd_x3d(), "no V-Cache steering warnings");
        assert_eq!(c.vcache_label(), Some("3D V-Cache on both CCDs"));
        // Ryzen 7 9850X3D (2026): single CCD, like the 9800X3D.
        let c = cpu_facts("AMD Ryzen 7 9850X3D 8-Core Processor", Some(8), Some(16));
        assert!(c.x3d && c.ccds == Some(1) && !c.dual_ccd_x3d() && !c.x3d_on_both_ccds());
        assert_eq!(c.vcache_label(), Some("3D V-Cache"));
        assert_eq!(
            cpu_facts("AMD Ryzen 9 9950X3D 16-Core Processor", Some(16), Some(32)).vcache_label(),
            Some("3D V-Cache on one of two CCDs")
        );
    }

    #[test]
    fn monolithic_amd_laptops_are_one_die() {
        assert_eq!(cpu_facts("AMD Ryzen AI 9 HX 370 w/ Radeon 890M", Some(12), Some(24)).ccds, Some(1));
        assert_eq!(cpu_facts("AMD Ryzen 7 7840HS w/ Radeon 780M Graphics", Some(8), Some(16)).ccds, Some(1));
        assert_eq!(cpu_facts("AMD Ryzen 9 7945HX with Radeon Graphics", Some(16), Some(32)).ccds, Some(2));
        assert_eq!(cpu_facts("AMD Ryzen AI Max+ 395 w/ Radeon 8060S", Some(16), Some(32)).ccds, Some(2));
        assert_eq!(cpu_facts("AMD Ryzen 9 7950X", None, None).ccds, None, "no core count: unknown, not 1");
        assert_eq!(cpu_facts("AMD Ryzen Threadripper 7980X 64-Cores", Some(64), Some(128)).ccds, None);
    }

    #[test]
    fn intel_hybrid() {
        let c = cpu_facts("13th Gen Intel(R) Core(TM) i7-13700K", Some(16), Some(24));
        assert_eq!((c.vendor, c.hybrid, c.x3d, c.ccds), (CpuVendor::Intel, Some(true), false, None));
        assert_eq!(cpu_facts("Intel(R) Core(TM) i7-9700K CPU @ 3.60GHz", Some(8), Some(8)).hybrid, Some(false));
        assert_eq!(cpu_facts("Intel(R) Core(TM) i9-9900K CPU @ 3.60GHz", Some(8), Some(16)).hybrid, Some(false));
    }

    #[test]
    fn gpu_vendors() {
        assert_eq!(gpu_vendor("NVIDIA GeForce RTX 4070"), GpuVendor::Nvidia);
        let new = |name: &str| {
            let g = GpuFacts {
                vendor: gpu_vendor(name),
                name: name.into(),
                driver_raw: None,
                driver_vendor_version: None,
                driver_date: None,
            };
            g.is_rtx_40_or_newer()
        };
        for yes in [
            "NVIDIA GeForce RTX 4060",
            "NVIDIA GeForce RTX 4070 Ti SUPER",
            "NVIDIA GeForce RTX 4050 Laptop GPU",
            "NVIDIA GeForce RTX 5090",
        ] {
            assert!(new(yes), "{yes}");
        }
        for no in [
            "NVIDIA GeForce RTX 3090 Ti",
            "NVIDIA GeForce GTX 1660",
            "NVIDIA GeForce GT 1030",
            "Quadro RTX 4000",
            "NVIDIA RTX 4000 SFF Ada Generation",
            "NVIDIA RTX A4000",
            "AMD Radeon RX 7900 XTX",
            "",
        ] {
            assert!(!new(no), "{no}");
        }
        assert_eq!(gpu_vendor("AMD Radeon RX 7800 XT"), GpuVendor::Amd);
        assert_eq!(gpu_vendor("Intel(R) Arc(TM) A770 Graphics"), GpuVendor::Intel);
        assert_eq!(gpu_vendor("Microsoft Basic Display Adapter"), GpuVendor::MicrosoftBasic);
        assert_eq!(gpu_vendor("Parsec Virtual Display Adapter"), GpuVendor::Other);
    }

    #[test]
    fn manufacturer_driver_versions() {
        let nv = |s| vendor_driver_version(GpuVendor::Nvidia, s);
        assert_eq!(nv("32.0.15.6094").as_deref(), Some("560.94"));
        assert_eq!(nv("31.0.15.5222").as_deref(), Some("552.22"));
        assert_eq!(nv("27.21.14.5671").as_deref(), Some("456.71"));
        assert_eq!(nv("32.0.15.7283").as_deref(), Some("572.83"));
        assert_eq!(nv("32.0.15.628").as_deref(), Some("506.28"), "4th field zero-padded");
        assert_eq!(nv("garbage"), None);
        assert_eq!(nv("32.0.15"), None);
        assert_eq!(vendor_driver_version(GpuVendor::Intel, "32.0.101.6299").as_deref(), Some("101.6299"));
        assert_eq!(vendor_driver_version(GpuVendor::Intel, "26.20.16.9999"), None, "pre-DCH scheme: no exact map");
        assert_eq!(vendor_driver_version(GpuVendor::Amd, "32.0.21025.1024"), None, "AMD: never guessed");
    }

    #[test]
    fn version_compare() {
        use std::cmp::Ordering::*;
        assert_eq!(cmp_versions("560.94", "552.22"), Some(Greater));
        assert_eq!(cmp_versions("101.6299", "101.6299.0"), Some(Equal));
        assert_eq!(cmp_versions("10.0.2", "10.0.10"), Some(Less), "numeric, not lexical");
        assert_eq!(cmp_versions("1.2a", "1.2"), None);
    }

    #[test]
    fn power_flags() {
        assert_eq!(
            power_from(1, 128, 0),
            PowerFacts { battery_present: Some(false), on_ac: Some(true), battery_saver: Some(false) }
        );
        assert_eq!(
            power_from(0, 1, 1),
            PowerFacts { battery_present: Some(true), on_ac: Some(false), battery_saver: Some(true) }
        );
        assert_eq!(power_from(255, 255, 7), PowerFacts { battery_present: None, on_ac: None, battery_saver: None });
    }

    #[test]
    fn nic_prop_effective_value() {
        let p = NicProp {
            keyword: "*EEE".into(),
            label: Some("Energy Efficient Ethernet".into()),
            value: None,
            default: Some("1".into()),
            options: vec![("0".into(), "Disabled".into()), ("1".into(), "Enabled".into())],
        };
        assert_eq!(p.effective(), Some("1"));
        assert_eq!(p.effective_label().as_deref(), Some("Enabled"));
        assert!(p.offers("0") && !p.offers("2"));
    }

    #[test]
    fn build_numbers() {
        assert_eq!(parse_build("26100.4652"), Some(26100));
        assert_eq!(parse_build("19045"), Some(19045));
        assert_eq!(parse_build(""), None);
    }

    /// Read-only: print this PC's facts. `cargo test live_hw -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_hw() {
        let f = collect();
        println!("cpu = {:?}", f.cpu);
        for g in &f.gpus {
            println!("gpu = {g:?}");
        }
        println!("build = {:?} power = {:?}", f.windows_build, f.power);
        for n in &f.nics {
            println!("nic {} wireless={} pnp={:?}", n.description, n.wireless, n.pnp_capabilities);
            for p in &n.props {
                println!("   {:<28} {:?} -> {:?}", p.keyword, p.label, p.effective_label());
            }
        }
        println!("errors = {:?}", f.errors);
    }
}
