//! Driver Health Monitor and device audit (v0.5). Informational only: Warden
//! never downloads, installs or rolls back drivers.
//!
//! What it can establish from this PC alone (evidence, not guesses):
//! - devices Windows reports a problem for (Device Manager error codes),
//!   including devices with no driver installed;
//! - a GPU running on Microsoft's basic display driver (no vendor driver);
//! - the installed driver versions, shown in the manufacturer's own numbering
//!   where that conversion is exact.
//!
//! What it does NOT do: claim a driver is outdated because it is old or
//! because a newer one exists. A driver is only flagged on version grounds
//! when it matches an entry in [`ADVISORIES`], each of which must cite an
//! official manufacturer or security advisory. Warden v0.5 ships that list
//! empty: no advisory has been verified for inclusion yet, so version
//! currency is reported as "not verified" rather than invented.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::hw::{GpuVendor, HwFacts};
use crate::sysinfo::DriverInfo;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DriverStatus {
    CriticalAttention,
    WorthReviewing,
    Unknown,
    NoActionNeeded,
}

impl DriverStatus {
    pub fn label(self) -> &'static str {
        match self {
            DriverStatus::CriticalAttention => "Critical attention",
            DriverStatus::WorthReviewing => "Worth reviewing",
            DriverStatus::NoActionNeeded => "No action needed",
            DriverStatus::Unknown => "Unknown / unable to verify",
        }
    }

    /// One-line plain meaning, for hover help.
    pub fn meaning(self) -> &'static str {
        match self {
            DriverStatus::CriticalAttention => "An important device, such as the graphics card or network adapter, reports a problem or has no proper driver.",
            DriverStatus::WorthReviewing => "Not urgent. A less important device reports a problem, it usually clears with a restart, or the device is turned off.",
            DriverStatus::NoActionNeeded => "No device errors and no known problems with this driver.",
            DriverStatus::Unknown => "Windows didn't report enough to check this device.",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Component {
    Gpu,
    Network,
    Audio,
    Chipset,
    Other,
}

impl Component {
    pub fn label(self) -> &'static str {
        match self {
            Component::Gpu => "Graphics",
            Component::Network => "Network",
            Component::Audio => "Audio",
            Component::Chipset => "Chipset / platform",
            Component::Other => "Other device",
        }
    }
}

/// A device Windows reports a problem for (its Device Manager problem code,
/// the same number as Win32_PnPEntity.ConfigManagerErrorCode, is not 0).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProblemDevice {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default, rename = "PNPClass")]
    pub pnp_class: Option<String>,
    #[serde(default)]
    pub config_manager_error_code: u32,
    #[serde(default, rename = "DeviceID")]
    pub device_id: Option<String>,
    /// The driver service, e.g. "usbaudio".
    #[serde(default)]
    pub service: Option<String>,
}

/// An official advisory: a driver below `fixed_in` (manufacturer numbering)
/// is affected. Every entry must cite its source.
#[derive(Clone, Debug)]
pub struct Advisory {
    pub vendor: GpuVendor,
    pub component: Component,
    pub fixed_in: &'static str,
    pub severity: DriverStatus,
    pub title: &'static str,
    pub source_url: &'static str,
}

/// Verified advisories bundled with this version. Empty on purpose: see the
/// module docs. Adding an entry requires a manufacturer/security source URL.
pub const ADVISORIES: &[Advisory] = &[];

#[derive(Clone, Debug, PartialEq)]
pub struct Assessment {
    /// Stable identity for notification de-duplication.
    pub key: String,
    pub component: Component,
    pub device: String,
    pub status: DriverStatus,
    pub installed_version: Option<String>,
    pub provider: Option<String>,
    /// Why this status (plain sentences).
    pub reasoning: Vec<String>,
    /// Where to read more / get drivers (manufacturer pages only).
    pub source: Option<&'static str>,
    /// What to do about the problem Windows reports for this device.
    pub advice: Option<&'static str>,
    /// Windows reports the device as disabled (code 22): usually a deliberate choice.
    pub disabled: bool,
}

#[derive(Clone, Debug, Default)]
pub struct DriverReport {
    pub items: Vec<Assessment>,
    pub problems_read: bool,
    pub errors: Vec<String>,
}

/// Read problem devices (blocking, bounded by a timeout). In-process through
/// the Configuration Manager API (cfgmgr32), the same data Device Manager and
/// Win32_PnPEntity show: present devices whose status has a problem number
/// (ConfigManagerErrorCode). No PowerShell, no WMI.
pub fn read_problem_devices() -> Result<Vec<ProblemDevice>, String> {
    // The calls are local and quick, but run them on a helper thread so a
    // stuck Plug and Play service can never hold the caller.
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("problem-devices".into())
        .spawn(move || {
            let _ = tx.send(read_problem_devices_now());
        })
        .map_err(|e| format!("couldn't start the device read: {e}"))?;
    rx.recv_timeout(Duration::from_secs(20)).map_err(|_| "the device read did not finish within 20 s".to_string())?
}

fn read_problem_devices_now() -> Result<Vec<ProblemDevice>, String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
        CM_Get_DevNode_Status, CM_Get_Device_ID_ListW, CM_Get_Device_ID_List_SizeW, CM_Locate_DevNodeW,
        CM_GETIDLIST_FILTER_PRESENT, CM_LOCATE_DEVNODE_NORMAL, CR_BUFFER_SMALL, DN_HAS_PROBLEM,
    };
    use windows_sys::Win32::Devices::Properties::{
        DEVPKEY_Device_Class, DEVPKEY_Device_DeviceDesc, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_Service,
        DEVPKEY_NAME,
    };

    // The list can grow between the size and list calls (a device plugged
    // in): retry a few times on CR_BUFFER_SMALL.
    let mut list: Vec<u16> = Vec::new();
    let mut ok = false;
    for _ in 0..4 {
        let mut len = 0u32;
        // SAFETY: valid out pointer; null filter = all devices.
        let r = unsafe { CM_Get_Device_ID_List_SizeW(&mut len, std::ptr::null(), CM_GETIDLIST_FILTER_PRESENT) };
        if r != 0 {
            return Err(format!("device list size (CONFIGRET {r})"));
        }
        if len == 0 || len > 16 * 1024 * 1024 {
            return Err(format!("device list size out of range ({len})"));
        }
        list = vec![0u16; len as usize];
        // SAFETY: the buffer holds `len` UTF-16 units.
        let r =
            unsafe { CM_Get_Device_ID_ListW(std::ptr::null(), list.as_mut_ptr(), len, CM_GETIDLIST_FILTER_PRESENT) };
        if r == 0 {
            ok = true;
            break;
        }
        if r != CR_BUFFER_SMALL {
            return Err(format!("device list (CONFIGRET {r})"));
        }
    }
    if !ok {
        return Err("device list kept changing while it was read".into());
    }

    let mut out = Vec::new();
    for id in list.split(|c| *c == 0).filter(|s| !s.is_empty()) {
        let mut wid: Vec<u16> = id.to_vec();
        wid.push(0);
        let mut dn = 0u32;
        // SAFETY: NUL-terminated id, valid out pointer.
        if unsafe { CM_Locate_DevNodeW(&mut dn, wid.as_ptr(), CM_LOCATE_DEVNODE_NORMAL) } != 0 {
            continue; // removed since the list was taken
        }
        let (mut status, mut problem) = (0u32, 0u32);
        // SAFETY: valid out pointers and a located devnode.
        if unsafe { CM_Get_DevNode_Status(&mut status, &mut problem, dn, 0) } != 0 {
            continue;
        }
        if status & DN_HAS_PROBLEM == 0 || problem == 0 {
            continue;
        }
        let name = [DEVPKEY_NAME, DEVPKEY_Device_FriendlyName, DEVPKEY_Device_DeviceDesc]
            .iter()
            .find_map(|k| devnode_string(dn, k));
        out.push(ProblemDevice {
            name,
            pnp_class: devnode_string(dn, &DEVPKEY_Device_Class),
            config_manager_error_code: problem,
            device_id: Some(String::from_utf16_lossy(id)),
            service: devnode_string(dn, &DEVPKEY_Device_Service),
        });
    }
    Ok(out)
}

/// A string device property, or None when absent or empty.
fn devnode_string(dn: u32, key: &windows_sys::Win32::Devices::Properties::DEVPROPKEY) -> Option<String> {
    use windows_sys::Win32::Devices::DeviceAndDriverInstallation::CM_Get_DevNode_PropertyW;
    use windows_sys::Win32::Devices::Properties::DEVPROP_TYPE_STRING;
    let mut ty = 0u32;
    let mut size = 0u32;
    // SAFETY: a null buffer asks for the size.
    unsafe { CM_Get_DevNode_PropertyW(dn, key, &mut ty, std::ptr::null_mut(), &mut size, 0) };
    if !(2..=64 * 1024).contains(&size) {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    // SAFETY: the buffer holds `size` bytes.
    if unsafe { CM_Get_DevNode_PropertyW(dn, key, &mut ty, buf.as_mut_ptr(), &mut size, 0) } != 0
        || ty != DEVPROP_TYPE_STRING
    {
        return None;
    }
    let w: Vec<u16> = buf[..size as usize].as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let s = String::from_utf16_lossy(w.split(|c| *c == 0).next().unwrap_or_default());
    (!s.is_empty()).then_some(s)
}

/// Collect and assess (blocking; worker thread).
pub fn collect(facts: &HwFacts, inventory: &crate::sysinfo::SystemInfo) -> DriverReport {
    let (problems, problems_read, mut errors) = match read_problem_devices() {
        Ok(p) => (p, true, Vec::new()),
        Err(e) => (Vec::new(), false, vec![format!("Device problems couldn't be read: {e}")]),
    };
    errors.extend(facts.errors.iter().cloned());
    let mut items = assess(facts, inventory, &problems, problems_read, ADVISORIES);
    if let Some(build) = inventory.os_build.as_deref() {
        explain_usb_audio(&mut items, &problems, build, crate::debloat::probe::read_edition().as_deref());
    }
    crate::driver_history::annotate(&mut items);
    DriverReport { items, problems_read, errors }
}

/// Device Manager error codes (documented by Microsoft) that mean the device
/// isn't working. 22 (disabled) and 45 (not connected) are not failures.
fn code_meaning(code: u32) -> &'static str {
    match code {
        1 => "isn't configured correctly (code 1)",
        3 => "has a driver that may be corrupted, or Windows is low on memory (code 3)",
        10 => "can't start (code 10)",
        12 => "can't find enough free resources (code 12)",
        14 => "needs a restart to work (code 14)",
        18 => "needs its drivers reinstalled (code 18)",
        19 => "has damaged registry configuration (code 19)",
        21 => "is being removed by Windows (code 21)",
        22 => "is disabled (code 22)",
        24 => "isn't present or doesn't have all drivers installed (code 24)",
        28 => "has no driver installed (code 28)",
        29 => "is disabled in the firmware (code 29)",
        31 => "isn't working properly: Windows can't load its driver (code 31)",
        32 => "has a disabled driver service (code 32)",
        37 => "has a driver that failed to initialise (code 37)",
        39 => "has a driver that is missing or corrupted (code 39)",
        40 => "has driver service information missing in the registry (code 40)",
        41 => "has a driver loaded but the hardware wasn't found (code 41)",
        43 => "was stopped by Windows because it reported problems (code 43)",
        38 => "has an old copy of its driver still in memory (code 38)",
        42 => "is a duplicate of a device that is already running (code 42)",
        44 => "was shut down by an app or service (code 44)",
        45 => "isn't connected (code 45)",
        47 => "is ready to be unplugged but is still connected (code 47)",
        48 => "has a driver blocked for known compatibility problems (code 48)",
        51 => "is waiting for another device to start (code 51)",
        52 => "has a driver whose digital signature couldn't be verified (code 52)",
        54 => "failed and is being reset (code 54)",
        _ => "reports a problem",
    }
}

const REINSTALL: &str = "In Device Manager, uninstall the device, then choose Action > Scan for hardware changes. If \
                         that doesn't help, install the driver from the device or PC manufacturer.";

/// What to do about a problem code, from Microsoft's "Error codes in Device
/// Manager in Windows".
fn code_advice(code: u32) -> &'static str {
    match code {
        1 | 10 => {
            "Update its driver: in Device Manager, open the device > Driver > Update Driver, or get it from the device \
             or PC manufacturer."
        }
        3 => "Close some programs or restart the PC. If it stays, reinstall the driver from the manufacturer.",
        12 => {
            "Another device uses the same resources. Turn off or unplug the one you don't need. If there isn't one, \
             the BIOS may have to give the device more resources: check for a BIOS update."
        }
        14 | 38 | 42 | 44 | 54 => "Restart the PC.",
        18 | 19 | 31 | 32 | 37 | 39 | 40 | 41 => REINSTALL,
        21 => "This is temporary. Wait a few seconds and press Refresh. If it stays, restart the PC.",
        22 => {
            "Fine if you disabled it on purpose. To turn it on again, right-click it in Device Manager and choose \
             Enable device."
        }
        24 => {
            "If you no longer use it, uninstall it in Device Manager. Otherwise check that it's connected properly and \
             that its driver is installed."
        }
        28 => "Install the driver from the device or PC manufacturer, or check Windows Update.",
        29 => "Turn the device on in the BIOS. The PC or board manual shows where.",
        43 => {
            "Restart the PC. If it comes back, uninstall the device in Device Manager and choose Action > Scan for \
             hardware changes. If that doesn't help either, the device itself may be faulty: ask its manufacturer."
        }
        47 => "Unplug the device and plug it back in. If that doesn't help, restart the PC.",
        48 | 52 => "Install the latest driver from the device manufacturer.",
        51 => "Fix the other devices with a problem first: this one starts once they do.",
        _ => "Open the device in Device Manager: it shows the error and what to try.",
    }
}

/// The September 2026 update broke some USB Audio Class 1.0 devices (code 10);
/// the November 10, 2026 updates fixed them. (build, first broken, first fixed
/// revision), from Microsoft's release health pages (read 2026-12-22):
/// KB5124008 to KB5132061, for 26H1 KB5124012 to KB5132059, for Windows 10
/// 22H2 KB5122878 to KB5131096. 26H2 had the fault from its first build.
/// Windows 11 23H2 was affected too, but those pages give no builds for it.
const USB_AUDIO_BROKEN: [(u32, u32, u32); 5] =
    [(26100, 9445, 9974), (26200, 9445, 9974), (26300, 0, 9974), (28000, 2954, 3501), (19045, 7725, 7846)];

const USB_AUDIO_UPDATE: &str = "A Windows update broke some USB headsets and sound cards. Installing the latest \
                                Windows update (Settings > Windows Update) fixes that. If the problem stays, update \
                                the device's driver in Device Manager, or get it from the device manufacturer.";

const USB_AUDIO_NEW_VERSION: &str =
    "A Windows update broke some USB headsets and sound cards, and this Windows version no longer gets the fix. \
     Install the newer version of Windows 11 that Settings > Windows Update offers. If the problem stays, update the \
     device's driver in Device Manager, or get it from the device manufacturer.";

/// The advice for that fault on this Windows (`build` as "26200.9445"), or
/// None when this build doesn't have it.
fn usb_audio_advice(build: &str, edition: Option<&str>) -> Option<&'static str> {
    let (b, ubr) = build.trim().split_once('.')?;
    let (b, ubr) = (b.parse::<u32>().ok()?, ubr.parse::<u32>().ok()?);
    USB_AUDIO_BROKEN.iter().find(|(n, from, fixed)| *n == b && (*from..*fixed).contains(&ubr))?;
    let ended = edition.is_some_and(|e| crate::findings::windows::updates_ended(b, e).is_some());
    Some(if ended { USB_AUDIO_NEW_VERSION } else { USB_AUDIO_UPDATE })
}

/// A USB device run by Windows' USB Audio 1.0 driver (usbaudio.sys) that can't
/// start. USB Audio 2.0 and makers' own drivers have other services.
fn usb_audio_cannot_start(p: &ProblemDevice) -> bool {
    p.config_manager_error_code == 10
        && p.service.as_deref().is_some_and(|s| s.eq_ignore_ascii_case("usbaudio"))
        && p.device_id.as_deref().is_some_and(|d| d.to_ascii_uppercase().starts_with(r"USB\"))
}

/// Names that Windows fault as the first thing to try, on the rows of the
/// devices it can explain.
fn explain_usb_audio(items: &mut [Assessment], problems: &[ProblemDevice], build: &str, edition: Option<&str>) {
    let Some(advice) = usb_audio_advice(build, edition) else { return };
    let generic = code_advice(10);
    for p in problems.iter().filter(|p| usb_audio_cannot_start(p)) {
        // Its problem row, and its row in the driver list (that has only the name).
        let name = p.name.as_deref().unwrap_or("Unknown device");
        let key = format!("problem|{}|10", p.device_id.as_deref().unwrap_or(name));
        let its_row =
            |a: &Assessment| a.key == key || (a.key.starts_with("drv|") && a.device.eq_ignore_ascii_case(name));
        for a in items.iter_mut().filter(|a| its_row(a) && a.advice == Some(generic)) {
            a.advice = Some(advice);
            for r in a.reasoning.iter_mut().filter(|r| *r == generic) {
                *r = advice.to_string();
            }
        }
    }
}

/// Codes that a restart, a short wait or plugging the device in again clears:
/// never critical, whatever the device. (42, 44 and 54 need a restart too, but
/// there the device itself failed.)
fn clears_easily(code: u32) -> bool {
    matches!(code, 14 | 21 | 38 | 47)
}

fn component_of_class(class: &str) -> Component {
    match class.to_ascii_lowercase().as_str() {
        "display" => Component::Gpu,
        "net" => Component::Network,
        "media" | "audioendpoint" => Component::Audio,
        "system" => Component::Chipset,
        _ => Component::Other,
    }
}

fn vendor_page(v: GpuVendor) -> Option<&'static str> {
    match v {
        GpuVendor::Nvidia => Some("https://www.nvidia.com/en-us/drivers/"),
        GpuVendor::Amd => Some("https://www.amd.com/en/support/download/drivers.html"),
        GpuVendor::Intel => Some("https://www.intel.com/content/www/us/en/support/detect.html"),
        _ => None,
    }
}

const NOT_VERIFIED: &str = "Warden doesn't check online for newer releases and has no verified advisory for this \
                            driver, so it can't confirm the version is current. Update when the release notes fix \
                            something that affects you.";

/// Pure assessment.
pub fn assess(
    facts: &HwFacts,
    inventory: &crate::sysinfo::SystemInfo,
    problems: &[ProblemDevice],
    problems_read: bool,
    advisories: &[Advisory],
) -> Vec<Assessment> {
    let mut out = Vec::new();

    // 1. Devices Windows reports a problem for.
    for p in problems {
        let code = p.config_manager_error_code;
        if code == 0 || code == 45 {
            continue;
        }
        let name = p.name.clone().unwrap_or_else(|| "Unknown device".into());
        let class = p.pnp_class.clone().unwrap_or_default();
        let component = component_of_class(&class);
        let important =
            matches!(component, Component::Gpu | Component::Network | Component::Audio | Component::Chipset);
        let status = match code {
            // A deliberate choice in most cases: listed, not flagged (as on Diagnostics).
            22 => DriverStatus::NoActionNeeded,
            _ if clears_easily(code) => DriverStatus::WorthReviewing,
            28 if class.is_empty() || component == Component::Other => DriverStatus::WorthReviewing,
            _ if important => DriverStatus::CriticalAttention,
            _ => DriverStatus::WorthReviewing,
        };
        let advice = code_advice(code);
        let reasoning = vec![format!("Windows reports that this device {}.", code_meaning(code)), advice.to_string()];
        out.push(Assessment {
            key: format!("problem|{}|{code}", p.device_id.as_deref().unwrap_or(&name)),
            component,
            device: name,
            status,
            installed_version: None,
            provider: None,
            reasoning,
            source: None,
            advice: Some(advice),
            disabled: code == 22,
        });
    }

    // 2. Graphics.
    let handheld = crate::knowledge::handheld::identify(
        inventory.system_maker.as_deref(),
        inventory.system_model.as_deref(),
        inventory.board_maker.as_deref(),
        inventory.board_model.as_deref(),
    );
    for g in &facts.gpus {
        if g.vendor == GpuVendor::MicrosoftBasic {
            // Another adapter with its driver can still run the games.
            let only = facts.gpus.iter().all(|g| g.vendor == GpuVendor::MicrosoftBasic);
            out.push(Assessment {
                key: format!("gpu-basic|{}", g.name),
                component: Component::Gpu,
                device: g.name.clone(),
                status: if only { DriverStatus::CriticalAttention } else { DriverStatus::WorthReviewing },
                installed_version: g.driver_raw.clone(),
                provider: Some("Microsoft".into()),
                reasoning: vec![
                    if only {
                        "Windows is using its basic display driver because no graphics driver is installed. Games \
                         will run poorly or not at all."
                    } else {
                        "Windows is using its basic display driver for one of your graphics adapters because no \
                         driver is installed for it. Games on that adapter will run poorly or not at all."
                    }
                    .into(),
                    "Install the driver for your graphics card from its manufacturer.".into(),
                ],
                source: None,
                advice: None,
                disabled: false,
            });
            continue;
        }
        let shown = g.driver_vendor_version.clone().or_else(|| g.driver_raw.clone());
        let mut item = Assessment {
            key: format!("gpu|{}|{}", g.name, g.driver_raw.as_deref().unwrap_or("")),
            component: Component::Gpu,
            device: g.name.clone(),
            status: DriverStatus::NoActionNeeded,
            installed_version: shown.clone(),
            provider: None,
            reasoning: Vec::new(),
            source: vendor_page(g.vendor),
            advice: None,
            disabled: false,
        };
        match (&g.driver_raw, &g.driver_vendor_version) {
            (None, _) => {
                item.status = DriverStatus::Unknown;
                item.reasoning.push("The driver version couldn't be read.".into());
            }
            (Some(raw), vv) => {
                // Verdict first, then the version, then the date.
                let advisory = matching_advisory(advisories, g.vendor, Component::Gpu, vv.as_deref());
                if let Some(a) = advisory {
                    item.status = a.severity;
                    item.reasoning.push(format!("{} (fixed in {}).", a.title, a.fixed_in));
                    item.source = Some(a.source_url);
                } else if let Some(code) = problem_code(problems, &g.name) {
                    item.status = DriverStatus::WorthReviewing;
                    item.advice = Some(code_advice(code));
                    item.reasoning.push("Windows reports a problem with this device (see above).".into());
                } else if problems_read {
                    item.reasoning.push("No device errors reported.".into());
                } else {
                    item.status = DriverStatus::Unknown;
                    item.reasoning.push("Device problems couldn't be read, so its health is unverified.".into());
                }
                if let Some(v) = vv {
                    item.reasoning.push(format!("Driver {v} (Windows version {raw})."));
                } else if g.vendor == GpuVendor::Amd {
                    item.reasoning.push(format!(
                        "Windows driver version {raw}. AMD's Adrenalin version number can't be derived from it \
                         exactly, so Warden doesn't guess it."
                    ));
                }
                if let Some(d) = &g.driver_date {
                    item.reasoning.push(format!("Driver dated {d}. Age alone isn't treated as a problem."));
                }
                if advisory.is_none() && problems_read {
                    item.reasoning.push(NOT_VERIFIED.into());
                }
            }
        }
        // The maker's published support status for this card's chip (exact
        // PCI id). Informational: it never changes the status, and the
        // driver's age plays no part.
        let notice = inventory
            .gpus
            .iter()
            .find(|i| i.name.trim().eq_ignore_ascii_case(g.name.trim()))
            .and_then(|i| i.chip)
            .and_then(|c| crate::knowledge::gpu_support::notice(c.arch));
        if let Some(n) = notice {
            item.reasoning.push(n.text.to_string());
            if item.source == vendor_page(g.vendor) {
                item.source = Some(n.url);
            }
        }
        // A handheld's drivers come from its maker (AMD's release notes).
        if g.vendor == GpuVendor::Amd && handheld.is_some() {
            item.reasoning.push(
                "AMD says its Adrenalin package doesn't support handheld gaming devices; get drivers from the \
                 device maker."
                    .into(),
            );
            if item.source == vendor_page(g.vendor) {
                item.source =
                    handheld.and_then(|h| h.support_url).or(Some(crate::knowledge::handheld::AMD_HANDHELD_NOTE));
            }
        }
        out.push(item);
    }

    // 3. Network, audio and chipset drivers from the inventory.
    let listed = |d: &DriverInfo, c: Component| -> Assessment {
        let problem = problem_code(problems, &d.device);
        let (status, mut reasoning) = match (&d.version, problems_read) {
            (None, _) => (DriverStatus::Unknown, vec!["The driver version couldn't be read.".to_string()]),
            (Some(_), false) => {
                (DriverStatus::Unknown, vec!["Device problems couldn't be read, so its health is unverified.".into()])
            }
            (Some(_), true) if problem.is_some() => {
                (DriverStatus::WorthReviewing, vec!["Windows reports a problem with this device (see above).".into()])
            }
            (Some(_), true) => (DriverStatus::NoActionNeeded, vec!["No device errors reported.".into()]),
        };
        if status == DriverStatus::NoActionNeeded {
            reasoning.push(NOT_VERIFIED.into());
        }
        Assessment {
            key: format!("drv|{}|{}", d.device, d.version.as_deref().unwrap_or("")),
            component: c,
            device: d.device.clone(),
            status,
            installed_version: d.version.clone(),
            provider: d.provider.clone(),
            reasoning,
            source: None,
            advice: problem.map(code_advice),
            disabled: false,
        }
    };
    for d in &inventory.network_adapters {
        out.push(listed(d, Component::Network));
    }
    for d in &inventory.other_drivers {
        let c = if d.device.to_ascii_lowercase().contains("audio") || d.device.to_ascii_lowercase().contains("sound") {
            Component::Audio
        } else {
            Component::Chipset
        };
        out.push(listed(d, c));
    }

    out.sort_by(|a, b| a.status.cmp(&b.status).then(a.device.cmp(&b.device)));
    out
}

/// The problem code Windows reports for this device, if any.
fn problem_code(problems: &[ProblemDevice], device: &str) -> Option<u32> {
    // 22 = turned off by the user, 45 = not connected.
    problems
        .iter()
        .filter(|p| p.name.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(device)))
        .map(|p| p.config_manager_error_code)
        .find(|c| !matches!(c, 0 | 22 | 45))
}

/// The worst advisory whose fix is newer than `installed` (manufacturer
/// numbering). An unknown installed version never matches: unknown is not
/// outdated.
pub fn matching_advisory<'a>(
    advisories: &'a [Advisory],
    vendor: GpuVendor,
    component: Component,
    installed: Option<&str>,
) -> Option<&'a Advisory> {
    let installed = installed?;
    advisories
        .iter()
        .filter(|a| a.vendor == vendor && a.component == component)
        .filter(|a| crate::hw::cmp_versions(installed, a.fixed_in) == Some(std::cmp::Ordering::Less))
        .min_by_key(|a| a.severity)
}

// ---------------------------------------------------------------------------
// Notifications: only genuinely important NEW findings, once each
// ---------------------------------------------------------------------------

#[derive(Debug, Default, Serialize, Deserialize, PartialEq)]
struct Seen {
    #[serde(default)]
    keys: BTreeSet<String>,
}

fn seen_path() -> PathBuf {
    crate::util::data_dir().join("driver-findings-seen.json")
}

/// Pure: findings worth a notification that weren't present last time.
/// Only Critical attention and Worth reviewing count.
pub fn new_important<'a>(previous: &BTreeSet<String>, current: &'a [Assessment]) -> Vec<&'a Assessment> {
    current
        .iter()
        .filter(|a| matches!(a.status, DriverStatus::CriticalAttention | DriverStatus::WorthReviewing))
        .filter(|a| !previous.contains(&a.key))
        .collect()
}

/// Compare with the stored keys, store the current important ones, return
/// the new ones. A resolved finding drops out, so it notifies again only if it
/// comes back.
pub fn take_new_findings(current: &[Assessment]) -> Vec<Assessment> {
    take_new_findings_at(&seen_path(), current)
}

fn take_new_findings_at(path: &Path, current: &[Assessment]) -> Vec<Assessment> {
    let previous: Seen =
        crate::safe_fs::read_data_text(path).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let fresh: Vec<Assessment> = new_important(&previous.keys, current).into_iter().cloned().collect();
    let keys = current
        .iter()
        .filter(|a| matches!(a.status, DriverStatus::CriticalAttention | DriverStatus::WorthReviewing))
        .map(|a| a.key.clone())
        .collect();
    let next = Seen { keys };
    if next != previous {
        if let Ok(json) = serde_json::to_string_pretty(&next) {
            let _ = crate::safe_fs::replace_file(path, json.as_bytes());
        }
    }
    fresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hw::GpuFacts;
    use crate::sysinfo::SystemInfo;

    fn gpu(vendor: GpuVendor, name: &str, raw: Option<&str>) -> GpuFacts {
        GpuFacts {
            vendor,
            name: name.into(),
            driver_raw: raw.map(String::from),
            driver_vendor_version: raw.and_then(|r| crate::hw::vendor_driver_version(vendor, r)),
            driver_date: Some("2019-01-01".into()),
        }
    }

    fn facts(gpus: Vec<GpuFacts>) -> HwFacts {
        HwFacts { gpus, ..Default::default() }
    }

    fn problem(name: &str, class: &str, code: u32) -> ProblemDevice {
        ProblemDevice {
            name: Some(name.into()),
            pnp_class: Some(class.into()),
            config_manager_error_code: code,
            device_id: Some(format!("ID\\{name}")),
            service: None,
        }
    }

    #[test]
    fn a_usb_headset_broken_by_a_windows_update_is_told_so() {
        let usb = |service: &str, code| ProblemDevice {
            device_id: Some(r"USB\VID_1234&PID_5678&MI_00\6&1".into()),
            service: Some(service.into()),
            ..problem("USB Headset", "MEDIA", code)
        };
        let listed = SystemInfo {
            other_drivers: vec![DriverInfo {
                device: "USB Headset".into(),
                version: Some("10.0.26100.1".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let run = |p: ProblemDevice, build: &str, edition: Option<&str>| {
            let problems = [p];
            let mut items = assess(&HwFacts::default(), &listed, &problems, true, &[]);
            explain_usb_audio(&mut items, &problems, build, edition);
            items.into_iter().find(|a| a.key.starts_with("problem|")).unwrap()
        };
        let generic = code_advice(10);
        // Inside the range, both ends.
        for build in ["26100.9445", "26200.9445", "26200.9973", "26300.1", "28000.2954", "28000.3500", "19045.7845"] {
            let a = run(usb("usbaudio", 10), build, Some("Enterprise"));
            assert_eq!(a.advice, Some(USB_AUDIO_UPDATE), "{build}");
            assert_eq!(a.reasoning.last().map(String::as_str), a.advice, "the page shows the same");
            assert_eq!(a.status, DriverStatus::CriticalAttention);
        }
        // Before it, fixed, a version Microsoft gives no builds for, unreadable.
        for build in [
            "26200.9444",
            "26200.9974",
            "26300.9974",
            "28000.2953",
            "28000.3501",
            "19045.7724",
            "19045.7846",
            "22631.9999",
            "26200",
            "",
        ] {
            assert_eq!(run(usb("usbaudio", 10), build, Some("Core")).advice, Some(generic), "{build}");
        }
        // Home and Pro 24H2 stopped getting updates before the fix.
        for edition in ["Core", "Professional"] {
            assert_eq!(run(usb("usbaudio", 10), "26100.9711", Some(edition)).advice, Some(USB_AUDIO_NEW_VERSION));
            assert_eq!(run(usb("usbaudio", 10), "26200.9711", Some(edition)).advice, Some(USB_AUDIO_UPDATE));
        }
        assert_eq!(run(usb("usbaudio", 10), "26100.9711", None).advice, Some(USB_AUDIO_UPDATE), "edition unread");
        // Another driver, code or connection isn't this fault.
        assert_eq!(run(usb("usbaudio2", 10), "26200.9500", None).advice, Some(generic));
        assert_eq!(run(usb("usbaudio", 43), "26200.9500", None).advice, Some(code_advice(43)));
        let onboard = ProblemDevice { service: None, ..usb("", 10) };
        assert_eq!(run(onboard, "26200.9500", None).advice, Some(generic));
        for text in [USB_AUDIO_UPDATE, USB_AUDIO_NEW_VERSION] {
            assert!(!text.to_lowercase().contains("uninstall"), "never suggest removing an update");
        }
        // The driver list's own row for the headset says the same.
        let problems = [usb("usbaudio", 10)];
        let mut items = assess(&HwFacts::default(), &listed, &problems, true, &[]);
        explain_usb_audio(&mut items, &problems, "26200.9500", None);
        assert!(items.iter().any(|a| a.key.starts_with("drv|")));
        assert!(items.iter().all(|a| a.advice == Some(USB_AUDIO_UPDATE)));
    }

    #[test]
    fn basic_display_driver_is_critical() {
        let f = facts(vec![gpu(GpuVendor::MicrosoftBasic, "Microsoft Basic Display Adapter", Some("10.0.26100.1"))]);
        let a = assess(&f, &SystemInfo::default(), &[], true, &[]);
        assert_eq!(a[0].status, DriverStatus::CriticalAttention);
        // Beside a card with its driver, only that adapter is affected.
        let f = facts(vec![
            gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4070", Some("32.0.15.8278")),
            gpu(GpuVendor::MicrosoftBasic, "Microsoft Basic Display Adapter", Some("10.0.26100.1")),
        ]);
        let a = assess(&f, &SystemInfo::default(), &[], true, &[]);
        let basic = a.iter().find(|x| x.key.starts_with("gpu-basic")).unwrap();
        assert_eq!(basic.status, DriverStatus::WorthReviewing);
        assert!(basic.reasoning[0].contains("one of your graphics adapters"));
    }

    #[test]
    fn old_driver_alone_is_not_flagged() {
        // Dated 2019 and an old version: still not "outdated" without evidence.
        let f = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce GTX 1080", Some("26.21.14.4120"))]);
        let a = assess(&f, &SystemInfo::default(), &[], true, &[]);
        assert_eq!(a[0].status, DriverStatus::NoActionNeeded);
        assert_eq!(a[0].installed_version.as_deref(), Some("441.20"), "manufacturer numbering");
        assert!(a[0].reasoning.iter().any(|r| r.contains("can't confirm the version is current")));
        assert!(a[0].reasoning.iter().any(|r| r.contains("Age alone isn't treated as a problem")));
    }

    #[test]
    fn makers_support_notice_is_information_and_never_depends_on_age() {
        let inv = |device| SystemInfo {
            gpus: vec![crate::sysinfo::GpuInfo {
                name: "NVIDIA GeForce GTX 1080".into(),
                chip: crate::knowledge::gpu::lookup(0x10DE, device),
                ..Default::default()
            }],
            ..Default::default()
        };
        for raw in ["26.21.14.4120", "32.0.15.8278"] {
            let f = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce GTX 1080", Some(raw))]);
            let a = assess(&f, &inv(0x1B80), &[], true, &[]);
            assert_eq!(a[0].status, DriverStatus::NoActionNeeded, "a notice never changes the status");
            assert!(a[0].reasoning.iter().any(|r| r.contains("quarterly security updates")), "{:?}", a[0].reasoning);
            assert!(a[0].source.is_some_and(|s| s.starts_with("https://www.nvidia.com/")));
        }
        // An old driver on a card with no notice: nothing about support.
        let f = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce GTX 1080", Some("26.21.14.4120"))]);
        let a = assess(&f, &inv(0x2684), &[], true, &[]);
        assert!(!a[0].reasoning.iter().any(|r| r.contains("security updates")));
    }

    #[test]
    fn unknown_version_is_unknown_not_outdated() {
        let f = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4070", None)]);
        let a = assess(&f, &SystemInfo::default(), &[], true, &[]);
        assert_eq!(a[0].status, DriverStatus::Unknown);
        let adv = [Advisory {
            vendor: GpuVendor::Nvidia,
            component: Component::Gpu,
            fixed_in: "999.99",
            severity: DriverStatus::CriticalAttention,
            title: "x",
            source_url: "https://example.invalid",
        }];
        assert!(matching_advisory(&adv, GpuVendor::Nvidia, Component::Gpu, None).is_none());
    }

    #[test]
    fn advisories_match_by_manufacturer_version() {
        let adv = [
            Advisory {
                vendor: GpuVendor::Nvidia,
                component: Component::Gpu,
                fixed_in: "552.22",
                severity: DriverStatus::CriticalAttention,
                title: "Fixture security bulletin",
                source_url: "https://example.invalid/bulletin",
            },
            Advisory {
                vendor: GpuVendor::Amd,
                component: Component::Gpu,
                fixed_in: "999.0",
                severity: DriverStatus::CriticalAttention,
                title: "other vendor",
                source_url: "https://example.invalid",
            },
        ];
        let fixed = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3080", Some("31.0.15.5222"))]); // 552.22
        assert_eq!(assess(&fixed, &SystemInfo::default(), &[], true, &adv)[0].status, DriverStatus::NoActionNeeded);
        let older = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3080", Some("31.0.15.2802"))]); // 528.02
        let a = assess(&older, &SystemInfo::default(), &[], true, &adv);
        assert_eq!(a[0].status, DriverStatus::CriticalAttention);
        assert_eq!(a[0].source, Some("https://example.invalid/bulletin"));
        let newer = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 3080", Some("32.0.15.6094"))]); // 560.94
        assert_eq!(assess(&newer, &SystemInfo::default(), &[], true, &adv)[0].status, DriverStatus::NoActionNeeded);
    }

    #[test]
    fn device_problems_are_classified() {
        let p = vec![
            problem("Realtek PCIe GbE", "Net", 43),
            problem("Some USB gadget", "USB", 10),
            problem("Bluetooth radio", "Bluetooth", 22),
            problem("Unknown device", "", 28),
            problem("Ghost", "Net", 45),
        ];
        let a = assess(&HwFacts::default(), &SystemInfo::default(), &p, true, &[]);
        let st = |n: &str| a.iter().find(|x| x.device == n).map(|x| x.status);
        assert_eq!(problem_code(&p, "Bluetooth radio"), None, "turned off on purpose is no driver problem");
        assert_eq!(problem_code(&p, "Realtek PCIe GbE"), Some(43));
        assert_eq!(st("Realtek PCIe GbE"), Some(DriverStatus::CriticalAttention));
        assert_eq!(st("Some USB gadget"), Some(DriverStatus::WorthReviewing));
        assert_eq!(st("Bluetooth radio"), Some(DriverStatus::NoActionNeeded), "disabled is listed, not flagged");
        assert_eq!(st("Unknown device"), Some(DriverStatus::WorthReviewing));
        assert_eq!(st("Ghost"), None, "not-connected devices are normal");
        assert_eq!(a[0].status, DriverStatus::CriticalAttention, "worst first");
    }

    /// Microsoft's fix for each code ("Error codes in Device Manager in Windows").
    #[test]
    fn each_problem_code_gets_microsofts_advice() {
        let gpu_name = "NVIDIA GeForce RTX 4070";
        let one = |code| {
            let f = facts(vec![gpu(GpuVendor::Nvidia, gpu_name, Some("32.0.15.8278"))]);
            assess(&f, &SystemInfo::default(), &[problem(gpu_name, "Display", code)], true, &[])
        };
        let of = |code| one(code).into_iter().find(|a| a.key.starts_with("problem|")).unwrap();
        // A restart or plugging it in again: not critical, and no driver install.
        for (code, says) in [(14, "Restart the PC"), (21, "Wait a few seconds"), (38, "Restart"), (47, "Unplug")] {
            let a = of(code);
            assert_eq!(a.status, DriverStatus::WorthReviewing, "{code}");
            assert!(a.advice.unwrap().contains(says) && !a.advice.unwrap().contains("driver"), "{code}: {a:?}");
            assert!(a.reasoning[0].contains(&format!("(code {code})")), "{code}: {a:?}");
            // The card's own row says the same.
            let card = one(code).into_iter().find(|a| a.key.starts_with("gpu|")).unwrap();
            assert_eq!(card.advice, a.advice);
        }
        for (code, says) in [
            (10, "Update its driver"),
            (12, "same resources"),
            (18, "Scan for hardware changes"),
            (24, "uninstall it in Device Manager"),
            (28, "Install the driver"),
            (31, "Scan for hardware changes"),
            (43, "may be faulty"),
            (52, "latest driver"),
        ] {
            let a = of(code);
            assert_eq!(a.status, DriverStatus::CriticalAttention, "{code}");
            assert!(a.advice.unwrap().contains(says), "{code}: {a:?}");
        }
        // Turned off by the user: no fault, and no driver to install.
        let off = of(22);
        assert!(off.disabled && off.status == DriverStatus::NoActionNeeded);
        assert!(off.advice.unwrap().contains("Enable device") && !off.advice.unwrap().contains("driver"));
        assert!(one(45).iter().all(|a| !a.key.starts_with("problem|")), "not connected is normal");
    }

    #[test]
    fn unreadable_problems_make_health_unknown() {
        let f = facts(vec![gpu(GpuVendor::Nvidia, "NVIDIA GeForce RTX 4070", Some("32.0.15.6094"))]);
        let mut inv = SystemInfo::default();
        inv.network_adapters.push(DriverInfo {
            device: "Intel Ethernet".into(),
            version: Some("12.19.1.37".into()),
            date: None,
            provider: Some("Intel".into()),
        });
        let a = assess(&f, &inv, &[], false, &[]);
        assert!(a.iter().all(|x| x.status == DriverStatus::Unknown), "{a:?}");
    }

    #[test]
    fn notifications_are_deduplicated() {
        let dir = std::env::temp_dir().join(format!("warden-drv-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("seen.json");
        let _ = std::fs::remove_file(&path);
        let p = vec![problem("Realtek PCIe GbE", "Net", 43)];
        let a = assess(&HwFacts::default(), &SystemInfo::default(), &p, true, &[]);
        assert_eq!(take_new_findings_at(&path, &a).len(), 1, "new: notify");
        assert_eq!(take_new_findings_at(&path, &a).len(), 0, "same finding: never twice");
        assert_eq!(take_new_findings_at(&path, &[]).len(), 0, "resolved");
        assert_eq!(take_new_findings_at(&path, &a).len(), 1, "came back: notify again");
        let healthy = assess(&HwFacts::default(), &SystemInfo::default(), &[], true, &[]);
        assert!(new_important(&BTreeSet::new(), &healthy).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bundled_advisories_cite_sources() {
        for a in ADVISORIES {
            assert!(a.source_url.starts_with("https://"), "{}", a.title);
        }
    }
}
