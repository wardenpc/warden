//! Configuration corrections (v0.6, phase 4): catalogue entries that fix a
//! misconfiguration a finding detected, and nothing else.
//!
//! A correction's status is `Applied` exactly when the finding's problem is
//! absent, so the existing recommendation engine, profiles (Keep / no-op when
//! there's nothing to correct), ownership and conflict rules, History and
//! Revert all work unchanged. The catalogue lists hide a correction unless its
//! problem is present or Warden applied it.
//!
//! Processor settings are values of the active power plan, written through
//! the documented power API (the same values Control Panel's advanced power
//! settings change). A new backup kind records the plan, the setting and its
//! original plugged-in (AC) value before anything is written:
//! `Backup.extras["correction.<id>"]`, with an empty marker in
//! `Backup.tweaks[<id>]` like the power plan tweak, so older Warden versions
//! keep the record when they save.
//!
//! After writing, Warden re-activates the plan (Windows applies changed
//! values of the active plan only then) and reads the value back. If any
//! step fails, the original value is written back and the record removed.

use serde::{Deserialize, Serialize};
use windows_sys::core::GUID;

use crate::backup::{Backup, RegValue};

pub const BOOST: &str = "fix_cpu_boost";
pub const MAX_STATE: &str = "fix_cpu_max_state";
pub const EPP: &str = "fix_cpu_epp";
pub const TRIM: &str = "fix_trim";
pub const PAGEFILE: &str = "fix_pagefile";
/// 0.8: TCP auto-tuning, ECN and congestion provider back to Windows' defaults.
pub const TCP_DEFAULTS: &str = "fix_tcp_defaults";
/// 0.8: Wi-Fi power saving off while plugged in (a power plan value).
pub const WIFI_POWER: &str = "fix_wifi_power";
/// 0.8.4: Win32PrioritySeparation back to Windows' default (2) when another
/// tool set long processor time slices (a registry value).
pub const PRIORITY_DEFAULT: &str = "fix_priority_separation";
/// 0.8.4: AFD FastSendDatagramThreshold back to Windows' default, 1024 (a
/// registry value).
pub const DATAGRAM_DEFAULT: &str = "fix_fast_send_datagram";
/// 0.9.0: checksum and large-send offloads on the internet link's wired
/// adapter back to the driver's own defaults (adapter driver keywords).
pub const OFFLOADS: &str = "fix_nic_offloads";

/// Every correction id, in catalogue order.
pub const ALL: [&str; 10] =
    [BOOST, MAX_STATE, EPP, TRIM, PAGEFILE, TCP_DEFAULTS, WIFI_POWER, PRIORITY_DEFAULT, DATAGRAM_DEFAULT, OFFLOADS];

pub fn is_correction(id: &str) -> bool {
    ALL.contains(&id)
}

/// Power plan values handled through the power API (TRIM is a registry value).
pub fn is_power_value(id: &str) -> bool {
    matches!(id, BOOST | MAX_STATE | EPP | WIFI_POWER)
}

/// Processor limits in the power plan (on a laptop these can be deliberate).
pub fn is_processor_value(id: &str) -> bool {
    matches!(id, BOOST | MAX_STATE | EPP)
}

/// The finding (key without its origin prefix) each correction answers.
#[cfg(test)]
pub fn finding_key(id: &str) -> Option<&'static str> {
    match id {
        BOOST => Some("cpu_boost"),
        MAX_STATE => Some("cpu_max_state"),
        EPP => Some("cpu_epp"),
        TRIM => Some("trim"),
        PAGEFILE => Some("pagefile"),
        PRIORITY_DEFAULT => Some("priority_separation"),
        DATAGRAM_DEFAULT => Some("fast_send_datagram"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// GUIDs
// ---------------------------------------------------------------------------

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID { data1: d1, data2: d2, data3: d3, data4: d4 }
}

const SUB_PROCESSOR: GUID = guid(0x54533251, 0x82be, 0x4824, [0x96, 0xc1, 0x47, 0xb6, 0x0b, 0x74, 0x0d, 0x00]);
const MAX_STATE_GUID: GUID = guid(0xbc5038f7, 0x23e0, 0x4960, [0x96, 0xda, 0x33, 0xab, 0xaf, 0x59, 0x35, 0xec]);
const BOOST_GUID: GUID = guid(0xbe337238, 0x0d82, 0x4146, [0xa9, 0x60, 0x4f, 0x37, 0x49, 0xd4, 0x70, 0xc7]);
const EPP_GUID: GUID = guid(0x36687f9e, 0xe3a5, 0x4dbf, [0xb1, 0xdc, 0x15, 0xeb, 0x38, 0x1c, 0x68, 0x63]);
/// Wireless Adapter Settings > Power Saving Mode. Indices (read from
/// `powercfg /query` on Windows 11 25H2, en-US): 0 Maximum Performance,
/// 1 Low, 2 Medium, 3 Maximum Power Saving.
const SUB_WIFI: GUID = guid(0x19cbb8fa, 0x5279, 0x450e, [0x9f, 0xac, 0x8a, 0x3d, 0x5f, 0xed, 0xd0, 0xc1]);
const WIFI_PSM_GUID: GUID = guid(0x12bbebe6, 0x58d6, 0x4636, [0x95, 0xbb, 0x32, 0x17, 0xef, 0x86, 0x7c, 0x1a]);
/// The Balanced personality: where Windows keeps its default values for plans
/// based on Balanced (and the fallback for plans whose base can't be told).
const BALANCED: GUID = guid(0x381b4222, 0xf694, 0x41f0, [0x96, 0x85, 0xff, 0x5b, 0xb2, 0x60, 0xdf, 0x2e]);
const HIGH_PERF: GUID = guid(0x8c5e7fda, 0xe8bf, 0x4a96, [0x9a, 0x85, 0xa6, 0xe2, 0x3a, 0x8c, 0x63, 0x5c]);
const POWER_SAVER: GUID = guid(0xa1841308, 0x3541, 0x4fab, [0xbc, 0x81, 0xf7, 0x15, 0x56, 0xf2, 0x0b, 0x4a]);

pub fn guid_to_string(g: &GUID) -> String {
    format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7]
    )
}

pub fn guid_from_str(s: &str) -> Option<GUID> {
    let s = s.trim().trim_start_matches('{').trim_end_matches('}');
    let p: Vec<&str> = s.split('-').collect();
    if p.len() != 5 || [8, 4, 4, 4, 12] != [p[0].len(), p[1].len(), p[2].len(), p[3].len(), p[4].len()] {
        return None;
    }
    let tail = format!("{}{}", p[3], p[4]);
    let mut d4 = [0u8; 8];
    for (i, b) in d4.iter_mut().enumerate() {
        *b = u8::from_str_radix(tail.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(GUID {
        data1: u32::from_str_radix(p[0], 16).ok()?,
        data2: u16::from_str_radix(p[1], 16).ok()?,
        data3: u16::from_str_radix(p[2], 16).ok()?,
        data4: d4,
    })
}

fn same(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

/// A correction stored in the active power plan: it has to be judged again
/// once another plan is active.
pub fn in_power_plan(id: &str) -> bool {
    setting_of(id).is_some()
}

fn setting_of(id: &str) -> Option<(GUID, GUID)> {
    match id {
        BOOST => Some((SUB_PROCESSOR, BOOST_GUID)),
        MAX_STATE => Some((SUB_PROCESSOR, MAX_STATE_GUID)),
        EPP => Some((SUB_PROCESSOR, EPP_GUID)),
        WIFI_POWER => Some((SUB_WIFI, WIFI_PSM_GUID)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Power API access (real in Warden, a map in tests)
// ---------------------------------------------------------------------------

pub trait PowerIo {
    fn active(&mut self) -> Result<GUID, String>;
    /// The plan's plugged-in (AC) value.
    fn read(&mut self, scheme: &GUID, sub: &GUID, setting: &GUID) -> Result<u32, String>;
    /// Windows' default AC value for plans of this personality.
    fn default_value(&mut self, personality: &GUID, sub: &GUID, setting: &GUID) -> Result<u32, String>;
    fn write(&mut self, scheme: &GUID, sub: &GUID, setting: &GUID, value: u32) -> Result<(), String>;
    fn activate(&mut self, scheme: &GUID) -> Result<(), String>;
    /// Whether Windows still lists this power plan. Err: it couldn't be told.
    fn plan_exists(&mut self, scheme: &GUID) -> Result<bool, String>;
}

pub struct WinPower;

impl PowerIo for WinPower {
    fn active(&mut self) -> Result<GUID, String> {
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::System::Power::PowerGetActiveScheme;
        let mut p: *mut GUID = std::ptr::null_mut();
        // SAFETY: Windows allocates the GUID; freed below.
        let r = unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut p) };
        if r != 0 || p.is_null() {
            return Err(format!("Couldn't read the active power plan (error {r})"));
        }
        // SAFETY: valid pointer from Windows.
        let g = unsafe { *p };
        // SAFETY: allocated by PowerGetActiveScheme.
        unsafe { LocalFree(p as _) };
        Ok(g)
    }

    fn read(&mut self, scheme: &GUID, sub: &GUID, setting: &GUID) -> Result<u32, String> {
        use windows_sys::Win32::System::Power::PowerReadACValueIndex;
        let mut v = 0u32;
        // SAFETY: valid pointers for the call.
        let r = unsafe { PowerReadACValueIndex(std::ptr::null_mut(), scheme, sub, setting, &mut v) };
        if r == 0 {
            Ok(v)
        } else {
            Err(format!("Windows didn't return the setting (error {r})"))
        }
    }

    fn default_value(&mut self, personality: &GUID, sub: &GUID, setting: &GUID) -> Result<u32, String> {
        use windows_sys::Win32::System::Power::PowerReadACDefaultIndex;
        let mut v = 0u32;
        // SAFETY: valid pointers for the call.
        let r = unsafe { PowerReadACDefaultIndex(std::ptr::null_mut(), personality, sub, setting, &mut v) };
        if r == 0 {
            Ok(v)
        } else {
            Err(format!("Windows didn't return the default (error {r})"))
        }
    }

    fn write(&mut self, scheme: &GUID, sub: &GUID, setting: &GUID, value: u32) -> Result<(), String> {
        use windows_sys::Win32::System::Power::PowerWriteACValueIndex;
        // SAFETY: valid pointers for the call.
        let r = unsafe { PowerWriteACValueIndex(std::ptr::null_mut(), scheme, sub, setting, value) };
        if r == 0 {
            Ok(())
        } else {
            Err(format!("Windows refused the change (error {r})"))
        }
    }

    fn activate(&mut self, scheme: &GUID) -> Result<(), String> {
        use windows_sys::Win32::System::Power::PowerSetActiveScheme;
        // SAFETY: valid pointer for the call.
        let r = unsafe { PowerSetActiveScheme(std::ptr::null_mut(), scheme) };
        if r == 0 {
            Ok(())
        } else {
            Err(format!("Windows didn't re-apply the power plan (error {r})"))
        }
    }

    fn plan_exists(&mut self, scheme: &GUID) -> Result<bool, String> {
        use windows_sys::Win32::Foundation::ERROR_NO_MORE_ITEMS;
        use windows_sys::Win32::System::Power::{PowerEnumerate, ACCESS_SCHEME};
        for index in 0..4096u32 {
            let mut g: GUID = GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] };
            let mut size = std::mem::size_of::<GUID>() as u32;
            // SAFETY: `g` is a GUID-sized buffer and `size` says so.
            let r = unsafe {
                PowerEnumerate(
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    std::ptr::null(),
                    ACCESS_SCHEME,
                    index,
                    &mut g as *mut GUID as *mut u8,
                    &mut size,
                )
            };
            if r == ERROR_NO_MORE_ITEMS {
                return Ok(false);
            }
            if r != 0 {
                return Err(format!("Windows didn't list the power plans (error {r})"));
            }
            if same(&g, scheme) {
                return Ok(true);
            }
        }
        Err("Windows listed too many power plans".into())
    }
}

/// Personality whose defaults apply: the plan itself for Windows' own plans,
/// Balanced otherwise (most custom and OEM plans are copies of Balanced).
fn personality(scheme: &GUID) -> GUID {
    if same(scheme, &HIGH_PERF) || same(scheme, &POWER_SAVER) {
        *scheme
    } else {
        BALANCED
    }
}

// ---------------------------------------------------------------------------
// What to write
// ---------------------------------------------------------------------------

/// Pure: the value a correction writes, or `None` when the setting isn't
/// wrong (`Ok(None)`) or can't be corrected safely (`Err`).
pub fn target(id: &str, current: u32, default: Option<u32>) -> Result<Option<u32>, &'static str> {
    match id {
        MAX_STATE => Ok((current < 100).then_some(100)),
        BOOST if current != 0 => Ok(None),
        BOOST => match default {
            Some(d) if d != 0 => Ok(Some(d)),
            _ => Err("Windows' default for this plan has boost disabled too, so there's no default to go back to"),
        },
        EPP if current < 80 => Ok(None),
        EPP => match default {
            Some(d) if d < 80 => Ok(Some(d)),
            _ => Err("Windows' default for this plan favours efficiency too, so there's no default to go back to"),
        },
        // Any power saving level while plugged in becomes Maximum Performance.
        WIFI_POWER => Ok((current != 0).then_some(0)),
        _ => Err("Not a processor setting"),
    }
}

pub fn value_label(id: &str, v: u32) -> String {
    match id {
        BOOST => crate::probe::power::boost_label(v).to_string(),
        MAX_STATE => format!("{v}%"),
        EPP => format!("{v} (0 = performance, 100 = efficiency)"),
        WIFI_POWER => match v {
            0 => "Maximum Performance".into(),
            1 => "Low Power Saving".into(),
            2 => "Medium Power Saving".into(),
            3 => "Maximum Power Saving".into(),
            n => format!("level {n}"),
        },
        _ => v.to_string(),
    }
}

fn setting_name(id: &str) -> &'static str {
    match id {
        BOOST => "Processor performance boost mode",
        MAX_STATE => "Maximum processor state",
        EPP => "Energy performance preference",
        WIFI_POWER => "Wi-Fi power saving mode (plugged in)",
        _ => "Setting",
    }
}

/// What a backed-up processor setting looked like before Warden changed it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerRecord {
    pub scheme: String,
    pub original: u32,
    pub written: u32,
}

fn extra_key(id: &str) -> String {
    format!("correction.{id}")
}

pub fn record_of(b: &Backup, id: &str) -> Option<PowerRecord> {
    serde_json::from_str(b.extras.get(&extra_key(id))?).ok()
}

#[cfg(test)]
pub fn has_record(b: &Backup, id: &str) -> bool {
    b.extras.contains_key(&extra_key(id))
}

/// Why [`apply`] refuses a setting it changed in a plan that isn't active now.
pub const OTHER_PLAN: &str = "Warden changed this setting in another power plan. Revert that first.";

/// Would [`apply`] refuse `id` with [`OTHER_PLAN`]?
pub fn recorded_in_other_plan(io: &mut impl PowerIo, b: &Backup, id: &str) -> bool {
    record_of(b, id).is_some_and(|r| io.active().is_ok_and(|a| guid_to_string(&a) != r.scheme))
}

/// Status of a processor correction: Applied when the setting isn't wrong,
/// NotApplied when it is and a default exists, Unsupported when it's wrong
/// but there's no safe value, Unknown when it can't be read.
pub fn status(io: &mut impl PowerIo, id: &str) -> crate::tweaks::Status {
    match io.active() {
        Ok(scheme) => status_in(io, id, &scheme),
        Err(_) => crate::tweaks::Status::Unknown,
    }
}

/// [`status`] in the plan Warden corrected, when that isn't the active one
/// (None: it is, or Warden corrected nothing). A plan that no longer exists
/// is `PlanGone`.
pub fn recorded_status(
    io: &mut impl PowerIo,
    b: &Backup,
    id: &str,
) -> Option<(crate::tweaks::Status, Option<crate::tweaks::Elsewhere>)> {
    use crate::tweaks::{Elsewhere, Status};
    if !recorded_in_other_plan(io, b, id) {
        return None;
    }
    let scheme = guid_from_str(&record_of(b, id)?.scheme)?;
    Some(match status_in(io, id, &scheme) {
        Status::Applied => (Status::Applied, Some(Elsewhere::OtherPlan)),
        Status::Unknown if io.plan_exists(&scheme) == Ok(false) => (Status::Unsupported, Some(Elsewhere::PlanGone)),
        s => (s, None),
    })
}

fn status_in(io: &mut impl PowerIo, id: &str, scheme: &GUID) -> crate::tweaks::Status {
    use crate::tweaks::Status;
    let Some((sub, setting)) = setting_of(id) else { return Status::Unknown };
    let Ok(current) = io.read(scheme, &sub, &setting) else { return Status::Unknown };
    let default = io.default_value(&personality(scheme), &sub, &setting).ok();
    match target(id, current, default) {
        Ok(None) => Status::Applied,
        Ok(Some(_)) => Status::NotApplied,
        Err(_) => Status::Unsupported,
    }
}

/// Apply a processor correction to the active plan. Returns (original, new)
/// descriptions for History. `save` persists the backup (the real file in
/// Warden, nothing in tests).
pub fn apply(
    io: &mut impl PowerIo,
    b: &mut Backup,
    id: &str,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<Option<(String, String)>, String> {
    let (sub, setting) = setting_of(id).ok_or("Not a processor setting")?;
    let scheme = io.active()?;
    let scheme_s = guid_to_string(&scheme);
    let current = io.read(&scheme, &sub, &setting)?;
    let default = io.default_value(&personality(&scheme), &sub, &setting).ok();
    // Nothing wrong (for example a profile switched plans first): nothing to do.
    let Some(value) = target(id, current, default)? else { return Ok(None) };

    // First write wins: an earlier record for the same plan keeps its original.
    let earlier = record_of(b, id);
    let original = match &earlier {
        Some(r) if r.scheme == scheme_s => r.original,
        Some(_) => return Err(OTHER_PLAN.into()),
        None => current,
    };
    let rec = PowerRecord { scheme: scheme_s, original, written: value };
    b.extras.insert(extra_key(id), serde_json::to_string(&rec).map_err(|e| e.to_string())?);
    b.tweaks.entry(id.to_string()).or_default();
    // The backup exists before anything is written.
    save(b)?;

    let result = io
        .write(&scheme, &sub, &setting, value)
        .and_then(|_| io.activate(&scheme))
        .and_then(|_| io.read(&scheme, &sub, &setting))
        .and_then(|now| {
            if now == value {
                Ok(())
            } else {
                Err(format!("Windows reports {} after the change", value_label(id, now)))
            }
        });
    if let Err(e) = result {
        // Roll back to the value found just now, then drop a record this call made.
        let rolled = io.write(&scheme, &sub, &setting, current).and_then(|_| io.activate(&scheme));
        if earlier.is_none() && rolled.is_ok() {
            b.extras.remove(&extra_key(id));
            b.tweaks.remove(id);
            let _ = save(b);
        }
        return Err(match rolled {
            Ok(()) => format!("{e}. The setting was put back as it was."),
            Err(r) => format!("{e}. Putting it back also failed ({r}); Revert will try again."),
        });
    }
    let name = setting_name(id);
    Ok(Some((format!("{name}: {}", value_label(id, current)), format!("{name}: {}", value_label(id, value)))))
}

/// Put back the original value Warden recorded, in the plan it was changed
/// in. A plan that no longer exists has nothing left to restore.
pub fn revert(
    io: &mut impl PowerIo,
    b: &mut Backup,
    id: &str,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    let (sub, setting) = setting_of(id).ok_or("Not a processor setting")?;
    let rec = record_of(b, id).ok_or("No Warden backup for this setting (it wasn't changed by Warden)")?;
    let scheme = guid_from_str(&rec.scheme).ok_or("The backup names an unreadable power plan")?;
    let done = |b: &mut Backup| {
        b.extras.remove(&extra_key(id));
        b.tweaks.remove(id);
    };
    let current = match io.read(&scheme, &sub, &setting) {
        Ok(v) => v,
        Err(e) => {
            // Only a plan Windows no longer lists has nothing left to restore.
            // Any other failure (access denied, a busy power service) keeps
            // the record, so the original is never lost to a passing error.
            if io.plan_exists(&scheme) == Ok(false) {
                done(b);
                return save(b);
            }
            return Err(format!(
                "Windows didn't return this setting ({e}), so nothing was restored. Revert will try again."
            ));
        }
    };
    if current != rec.written {
        // Changed after Warden's change (by the user or another program): that
        // choice is kept, and Warden stops managing it (security audit C2).
        done(b);
        save(b)?;
        return Err(format!(
            "This setting was changed to {} after Warden's change, so Warden left it as it is.",
            value_label(id, current)
        ));
    }
    io.write(&scheme, &sub, &setting, rec.original)?;
    if io.active().is_ok_and(|a| same(&a, &scheme)) {
        io.activate(&scheme)?;
    }
    let now = io.read(&scheme, &sub, &setting)?;
    if now != rec.original {
        return Err(format!("Windows reports {} after restoring", value_label(id, now)));
    }
    done(b);
    save(b)
}

/// For the findings: the plan's default value of a processor setting.
pub fn default_for_active(id: &str) -> Option<u32> {
    let (sub, setting) = setting_of(id)?;
    let mut io = WinPower;
    let scheme = io.active().ok()?;
    io.default_value(&personality(&scheme), &sub, &setting).ok()
}

// ---------------------------------------------------------------------------
// Page file
// ---------------------------------------------------------------------------

/// What the page file correction writes: Windows' default, "automatically
/// manage paging file size for all drives" (on the system drive in practice).
pub const PAGEFILE_DEFAULT: &str = r"?:\pagefile.sys";

/// Pure: the page file needs correcting: there is none, or every page file
/// has a fixed size and commit has come near the limit.
pub fn pagefile_needs_fix(p: &crate::probe::pagefile::Pagefile) -> bool {
    use crate::probe::pagefile::NEAR_LIMIT;
    p.disabled() || (!p.managed() && p.peak_share() >= NEAR_LIMIT)
}

/// The `PagingFiles` value (the registry in Warden, a cell in tests).
pub trait MultiIo {
    fn read(&mut self) -> Result<Option<Vec<String>>, String>;
    fn write(&mut self, v: &[String]) -> Result<(), String>;
    fn delete(&mut self) -> Result<(), String>;
}

pub struct WinPagingFiles;

impl MultiIo for WinPagingFiles {
    fn read(&mut self) -> Result<Option<Vec<String>>, String> {
        crate::probe::pagefile::read_raw()
    }
    fn write(&mut self, v: &[String]) -> Result<(), String> {
        use winreg::enums::{KEY_SET_VALUE, KEY_WOW64_64KEY};
        let k = crate::backup::root_key("HKLM")?
            .open_subkey_with_flags(crate::probe::pagefile::MM_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)
            .map_err(|e| format!("Memory Management key: {e}"))?;
        k.set_value(crate::probe::pagefile::VALUE, &v.to_vec()).map_err(|e| format!("PagingFiles: {e}"))
    }
    fn delete(&mut self) -> Result<(), String> {
        use winreg::enums::{KEY_SET_VALUE, KEY_WOW64_64KEY};
        let k = crate::backup::root_key("HKLM")?
            .open_subkey_with_flags(crate::probe::pagefile::MM_KEY, KEY_SET_VALUE | KEY_WOW64_64KEY)
            .map_err(|e| format!("Memory Management key: {e}"))?;
        match k.delete_value(crate::probe::pagefile::VALUE) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("PagingFiles: {e}")),
            _ => Ok(()),
        }
    }
}

/// The page file's backup: its value before Warden changed it (None: absent).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PagefileRecord {
    pub original: Option<Vec<String>>,
    pub written: Vec<String>,
}

fn describe_paging(v: Option<&[String]>) -> String {
    let e = crate::probe::pagefile::parse(v.unwrap_or(&[]));
    if e.is_empty() {
        return "No page file".into();
    }
    e.iter()
        .map(|e| match &e.size {
            crate::probe::pagefile::Size::Automatic => "Automatic (Windows' default)".to_string(),
            crate::probe::pagefile::Size::SystemManaged => format!("System managed on {}", e.drive),
            crate::probe::pagefile::Size::Custom { min_mb, max_mb } => format!("{} {min_mb}-{max_mb} MB", e.drive),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn pagefile_record(b: &Backup) -> Option<PagefileRecord> {
    serde_json::from_str(b.extras.get(&extra_key(PAGEFILE))?).ok()
}

/// Apply the page file correction. `needed` is the finding's verdict read
/// just before (`pagefile_needs_fix`); nothing is done without it.
pub fn pagefile_apply(
    io: &mut impl MultiIo,
    b: &mut Backup,
    needed: bool,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<Option<(String, String)>, String> {
    if !needed {
        return Ok(None);
    }
    let current = io.read()?;
    let value = vec![PAGEFILE_DEFAULT.to_string()];
    if current.as_deref() == Some(value.as_slice()) {
        return Ok(None);
    }
    let earlier = pagefile_record(b);
    let original = earlier.as_ref().map(|r| r.original.clone()).unwrap_or_else(|| current.clone());
    let rec = PagefileRecord { original, written: value.clone() };
    b.extras.insert(extra_key(PAGEFILE), serde_json::to_string(&rec).map_err(|e| e.to_string())?);
    b.tweaks.entry(PAGEFILE.to_string()).or_default();
    save(b)?;

    let result = io.write(&value).and_then(|_| io.read()).and_then(|now| {
        if now.as_deref() == Some(value.as_slice()) {
            Ok(())
        } else {
            Err(format!("Windows reports \"{}\" after the change", describe_paging(now.as_deref())))
        }
    });
    if let Err(e) = result {
        let rolled = match &current {
            Some(v) => io.write(v),
            None => io.delete(),
        };
        if earlier.is_none() && rolled.is_ok() {
            b.extras.remove(&extra_key(PAGEFILE));
            b.tweaks.remove(PAGEFILE);
            let _ = save(b);
        }
        return Err(match rolled {
            Ok(()) => format!("{e}. The setting was put back as it was."),
            Err(r) => format!("{e}. Putting it back also failed ({r}); Revert will try again."),
        });
    }
    Ok(Some((
        format!("Page file: {}", describe_paging(current.as_deref())),
        format!("Page file: {}", describe_paging(Some(&value))),
    )))
}

pub fn pagefile_revert(
    io: &mut impl MultiIo,
    b: &mut Backup,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    let rec = pagefile_record(b).ok_or("No Warden backup for the page file (it wasn't changed by Warden)")?;
    // Only a page file setting of the shape Windows writes is ever restored, so
    // an edited backup file can't put arbitrary text into this value (audit S1).
    if let Some(lines) = &rec.original {
        if !lines.iter().all(|l| crate::probe::pagefile::well_formed(l)) {
            return Err("The recorded page file setting doesn't look like one Windows writes, so Warden didn't \
                        restore it. The backup file may have been edited."
                .into());
        }
    }
    let current = io.read()?;
    if current.as_deref() != Some(rec.written.as_slice()) {
        // Changed after Warden's change: kept, and no longer managed (audit C2).
        b.extras.remove(&extra_key(PAGEFILE));
        b.tweaks.remove(PAGEFILE);
        save(b)?;
        return Err(format!(
            "The page file was changed to \"{}\" after Warden's change, so Warden left it as it is.",
            describe_paging(current.as_deref())
        ));
    }
    match &rec.original {
        Some(v) => io.write(v)?,
        None => io.delete()?,
    }
    let now = io.read()?;
    if now != rec.original {
        return Err(format!("Windows reports \"{}\" after restoring", describe_paging(now.as_deref())));
    }
    b.extras.remove(&extra_key(PAGEFILE));
    b.tweaks.remove(PAGEFILE);
    save(b)
}

// ---------------------------------------------------------------------------
// TCP settings (0.8, network research section 3.5)
// ---------------------------------------------------------------------------
//
// Read in-process from WMI (root\StandardCimv2 MSFT_NetTCPSetting, the
// class behind Get-NetTCPSetting; numbers mapped to its enum names, not
// localized), changed with netsh when the user clicks. Only values from fixed lists ever reach netsh, so an edited backup
// file can't pass anything else to it (audit S1). Backup:
// `Backup.extras["correction.fix_tcp_defaults"]` with each changed setting's
// original and written value, plus the usual empty marker.

/// One TCP setting template as Windows reports it (Get-NetTCPSetting names).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TcpTemplate {
    pub name: String,
    pub autotuning: String,
    pub congestion: String,
    pub ecn: String,
}

/// A setting the TCP correction changes. Auto-tuning and ECN are global
/// (netsh `set global`) and read from the Internet template; the congestion
/// provider is set per template.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TcpField {
    AutoTuning,
    Ecn,
    Congestion(String),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TcpChange {
    pub field: TcpField,
    pub original: String,
    pub written: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TcpRecord {
    pub changes: Vec<TcpChange>,
}

/// Templates Warden reads and may change.
const TCP_TEMPLATES: [&str; 2] = ["Internet", "InternetCustom"];
const AUTOTUNING_DEFAULT: &str = "Normal";
const ECN_DEFAULT: &str = "Disabled";
const CONGESTION_DEFAULT: &str = "CUBIC";

pub trait TcpIo {
    fn read(&mut self) -> Result<Vec<TcpTemplate>, String>;
    /// Set `field` to `value` (a Get-NetTCPSetting name; see [`tcp_args`]).
    fn set(&mut self, field: &TcpField, value: &str) -> Result<(), String>;
}

pub struct WinTcp;

/// WQL for the two templates Warden reads (same set as the old
/// `Get-NetTCPSetting -SettingName Internet,InternetCustom`).
const TCP_WQL: &str = "SELECT SettingName,AutoTuningLevelLocal,CongestionProvider,EcnCapability \
     FROM MSFT_NetTCPSetting WHERE SettingName='Internet' OR SettingName='InternetCustom'";

impl TcpIo for WinTcp {
    fn read(&mut self) -> Result<Vec<TcpTemplate>, String> {
        let rows = crate::wmi::query(r"root\StandardCimv2", TCP_WQL, std::time::Duration::from_secs(30))
            .map_err(|e| format!("the TCP settings can't be read ({e})"))?;
        tcp_from_rows(&rows)
    }

    fn set(&mut self, field: &TcpField, value: &str) -> Result<(), String> {
        let args = tcp_args(field, value)?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::util::run_hidden("netsh", &args).map(drop)
    }
}

// Number -> name tables for MSFT_NetTCPSetting, from the enums in Windows'
// own NetTCPIP module (MSFT_NetTCPSetting.cdxml: NetTCPSetting.AutoTuningLevelLocal,
// .CongestionProvider, .EcnCapability), which is how Get-NetTCPSetting turns
// the class's numbers into the names the rest of this code uses. The class
// MOF ValueMaps match (0-4, 0-6, 0-1).
const TCP_AUTOTUNING_NAMES: [&str; 5] = ["Disabled", "HighlyRestricted", "Restricted", "Normal", "Experimental"];
const TCP_CONGESTION_NAMES: [&str; 7] = ["Default", "NewReno", "CTCP", "DCTCP", "LEDBAT", "CUBIC", "BBR2"];
const TCP_ECN_NAMES: [&str; 2] = ["Disabled", "Enabled"];

/// Pure: MSFT_NetTCPSetting rows (as [`crate::wmi::query`] returns them) to
/// templates. A row with an empty name or a missing (null) value is skipped,
/// as the old PowerShell read skipped lines with an empty field. A number
/// outside the known tables is an error, so the status shows Unknown rather
/// than a guessed name.
pub fn tcp_from_rows(rows: &[serde_json::Map<String, serde_json::Value>]) -> Result<Vec<TcpTemplate>, String> {
    fn name(
        row: &serde_json::Map<String, serde_json::Value>,
        key: &str,
        table: &[&str],
    ) -> Result<Option<String>, String> {
        match row.get(key) {
            None | Some(serde_json::Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .and_then(|n| table.get(usize::try_from(n).ok()?))
                .map(|s| Some((*s).to_string()))
                .ok_or_else(|| format!("Windows reported a TCP {key} value Warden doesn't know ({v})")),
        }
    }
    let mut out = Vec::new();
    for row in rows {
        let Some(n) = row.get("SettingName").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) else {
            continue;
        };
        let a = name(row, "AutoTuningLevelLocal", &TCP_AUTOTUNING_NAMES)?;
        let c = name(row, "CongestionProvider", &TCP_CONGESTION_NAMES)?;
        let e = name(row, "EcnCapability", &TCP_ECN_NAMES)?;
        if let (Some(a), Some(c), Some(e)) = (a, c, e) {
            out.push(TcpTemplate { name: n.to_string(), autotuning: a, congestion: c, ecn: e });
        }
    }
    Ok(out)
}

/// Pure: the netsh keyword for a value, from a fixed list (None: not one
/// Warden can set, so not one it can restore either).
fn tcp_keyword(field: &TcpField, value: &str) -> Option<&'static str> {
    let list: &[(&str, &'static str)] = match field {
        TcpField::AutoTuning => &[
            ("Disabled", "disabled"),
            ("HighlyRestricted", "highlyrestricted"),
            ("Restricted", "restricted"),
            ("Normal", "normal"),
            ("Experimental", "experimental"),
        ],
        TcpField::Ecn => &[("Enabled", "enabled"), ("Disabled", "disabled")],
        TcpField::Congestion(_) => &[
            ("CUBIC", "cubic"),
            ("CTCP", "ctcp"),
            ("DCTCP", "dctcp"),
            ("NewReno", "newreno"),
            ("BBR2", "bbr2"),
            ("Default", "default"),
        ],
    };
    list.iter().find(|(n, _)| n.eq_ignore_ascii_case(value)).map(|(_, k)| *k)
}

/// Pure: the netsh arguments that set `field` to `value`.
pub fn tcp_args(field: &TcpField, value: &str) -> Result<Vec<String>, String> {
    let kw = tcp_keyword(field, value).ok_or_else(|| format!("Warden can't set \"{value}\" with netsh"))?;
    Ok(match field {
        TcpField::AutoTuning => {
            vec!["interface".into(), "tcp".into(), "set".into(), "global".into(), format!("autotuninglevel={kw}")]
        }
        TcpField::Ecn => {
            vec!["interface".into(), "tcp".into(), "set".into(), "global".into(), format!("ecncapability={kw}")]
        }
        TcpField::Congestion(t) => {
            let t = TCP_TEMPLATES
                .iter()
                .find(|n| n.eq_ignore_ascii_case(t))
                .ok_or_else(|| format!("\"{t}\" isn't a TCP template Warden changes"))?;
            vec![
                "interface".into(),
                "tcp".into(),
                "set".into(),
                "supplemental".into(),
                format!("template={}", t.to_ascii_lowercase()),
                format!("congestionprovider={kw}"),
            ]
        }
    })
}

fn tcp_field_label(f: &TcpField) -> String {
    match f {
        TcpField::AutoTuning => "TCP auto-tuning".into(),
        TcpField::Ecn => "ECN".into(),
        TcpField::Congestion(t) => format!("Congestion provider ({t})"),
    }
}

/// Pure: the value of `field` in what Windows reported.
fn tcp_value<'a>(t: &'a [TcpTemplate], field: &TcpField) -> Option<&'a str> {
    let find = |name: &str| t.iter().find(|x| x.name.eq_ignore_ascii_case(name));
    match field {
        TcpField::AutoTuning => find("Internet").map(|x| x.autotuning.as_str()),
        TcpField::Ecn => find("Internet").map(|x| x.ecn.as_str()),
        TcpField::Congestion(n) => find(n).map(|x| x.congestion.as_str()),
    }
}

/// Pure: the changes that bring the settings back to Windows' defaults.
/// Empty when nothing differs; an error when a value differs that Warden
/// couldn't put back on Revert (then nothing is changed).
pub fn tcp_plan(t: &[TcpTemplate]) -> Result<Vec<TcpChange>, String> {
    if !t.iter().any(|x| x.name.eq_ignore_ascii_case("Internet")) {
        return Err("Windows didn't report its Internet TCP settings".into());
    }
    let mut fields = vec![(TcpField::AutoTuning, AUTOTUNING_DEFAULT), (TcpField::Ecn, ECN_DEFAULT)];
    for n in TCP_TEMPLATES {
        fields.push((TcpField::Congestion(n.to_string()), CONGESTION_DEFAULT));
    }
    let mut out = Vec::new();
    for (field, default) in fields {
        let Some(cur) = tcp_value(t, &field) else { continue };
        let is_default = cur.eq_ignore_ascii_case(default)
            || (!matches!(field, TcpField::AutoTuning) && cur.eq_ignore_ascii_case("Default"));
        if is_default {
            continue;
        }
        if tcp_keyword(&field, cur).is_none() {
            return Err(format!(
                "{} is \"{cur}\", which Warden couldn't put back on Revert, so it changes nothing",
                tcp_field_label(&field)
            ));
        }
        out.push(TcpChange { field, original: cur.to_string(), written: default.to_string() });
    }
    Ok(out)
}

pub fn tcp_record(b: &Backup) -> Option<TcpRecord> {
    serde_json::from_str(b.extras.get(&extra_key(TCP_DEFAULTS))?).ok()
}

/// Applied when every setting is at Windows' default, NotApplied when one
/// differs, Unsupported when one differs that Warden couldn't restore,
/// Unknown when the settings can't be read.
pub fn tcp_status(io: &mut impl TcpIo) -> crate::tweaks::Status {
    use crate::tweaks::Status;
    let Ok(t) = io.read() else { return Status::Unknown };
    match tcp_plan(&t) {
        Ok(c) if c.is_empty() => Status::Applied,
        Ok(_) => Status::NotApplied,
        Err(_) if t.is_empty() => Status::Unknown,
        Err(_) => Status::Unsupported,
    }
}

fn describe_tcp(changes: &[TcpChange], pick: impl Fn(&TcpChange) -> &str) -> String {
    changes.iter().map(|c| format!("{}: {}", tcp_field_label(&c.field), pick(c))).collect::<Vec<_>>().join("; ")
}

/// Put each setting in `changes` back to `to(change)`; the errors, if any.
fn tcp_set_all(io: &mut impl TcpIo, changes: &[&TcpChange], to: impl Fn(&TcpChange) -> String) -> Vec<String> {
    changes.iter().filter_map(|c| io.set(&c.field, &to(c)).err()).collect()
}

/// Bring the TCP settings back to Windows' defaults. Returns (original, new)
/// descriptions for History, or None when nothing differs.
pub fn tcp_apply(
    io: &mut impl TcpIo,
    b: &mut Backup,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<Option<(String, String)>, String> {
    let current = io.read()?;
    let changes = tcp_plan(&current)?;
    if changes.is_empty() {
        return Ok(None);
    }
    // First write wins: an earlier record keeps its originals.
    let earlier = tcp_record(b);
    let mut rec = earlier.clone().unwrap_or_default();
    for c in &changes {
        if !rec.changes.iter().any(|e| e.field == c.field) {
            rec.changes.push(c.clone());
        }
    }
    b.extras.insert(extra_key(TCP_DEFAULTS), serde_json::to_string(&rec).map_err(|e| e.to_string())?);
    b.tweaks.entry(TCP_DEFAULTS.to_string()).or_default();
    save(b)?;

    let mut done: Vec<&TcpChange> = Vec::new();
    let mut result = Ok(());
    for c in &changes {
        if let Err(e) = io.set(&c.field, &c.written) {
            result = Err(format!("{}: {e}", tcp_field_label(&c.field)));
            break;
        }
        done.push(c);
    }
    if result.is_ok() {
        result = io.read().and_then(|now| {
            match changes
                .iter()
                .find(|c| !tcp_value(&now, &c.field).is_some_and(|v| v.eq_ignore_ascii_case(&c.written)))
            {
                None => Ok(()),
                Some(c) => Err(format!(
                    "Windows reports {} as \"{}\" after the change",
                    tcp_field_label(&c.field),
                    tcp_value(&now, &c.field).unwrap_or("nothing")
                )),
            }
        });
    }
    if let Err(e) = result {
        // Put back the values found just now, then drop a record this call made.
        let errors = tcp_set_all(io, &done, |c| c.original.clone());
        if earlier.is_none() && errors.is_empty() {
            b.extras.remove(&extra_key(TCP_DEFAULTS));
            b.tweaks.remove(TCP_DEFAULTS);
            let _ = save(b);
        }
        return Err(if errors.is_empty() {
            format!("{e}. The settings were put back as they were.")
        } else {
            format!("{e}. Putting them back also failed ({}); Revert will try again.", errors.join("; "))
        });
    }
    Ok(Some((describe_tcp(&changes, |c| &c.original), describe_tcp(&changes, |c| &c.written))))
}

/// Put back the values Warden recorded. A setting changed after Warden's
/// change is kept (audit C3); one already back at its original is skipped.
pub fn tcp_revert(
    io: &mut impl TcpIo,
    b: &mut Backup,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    let rec = tcp_record(b).ok_or("No Warden backup for the TCP settings (they weren't changed by Warden)")?;
    // Only values netsh can be given from the fixed lists are restored.
    for c in &rec.changes {
        tcp_args(&c.field, &c.original).map_err(|e| {
            format!("{e}. The backup file may have been edited, so Warden didn't restore the TCP settings.")
        })?;
    }
    let current = io.read()?;
    // Windows always has the Internet template. Without it the read came back
    // empty (the query found nothing, or its errors were silenced), not
    // proof that the settings are gone: the record is kept for a retry.
    if !current.iter().any(|x| x.name.eq_ignore_ascii_case("Internet")) {
        return Err("Windows didn't report its Internet TCP settings, so nothing was restored. Revert will try \
                    again."
            .into());
    }
    let mut kept = Vec::new();
    let mut todo = Vec::new();
    for c in &rec.changes {
        match tcp_value(&current, &c.field) {
            Some(v) if v.eq_ignore_ascii_case(&c.original) => {}
            Some(v) if v.eq_ignore_ascii_case(&c.written) => todo.push(c),
            Some(v) => kept.push(format!("{} ({v})", tcp_field_label(&c.field))),
            // The template is gone: nothing left to restore.
            None => {}
        }
    }
    let errors = tcp_set_all(io, &todo, |c| c.original.clone());
    if !errors.is_empty() {
        return Err(format!("Some TCP settings couldn't be restored ({}). Revert will try again.", errors.join("; ")));
    }
    let now = io.read()?;
    if let Some(c) =
        todo.iter().find(|c| !tcp_value(&now, &c.field).is_some_and(|v| v.eq_ignore_ascii_case(&c.original)))
    {
        return Err(format!(
            "Windows reports {} as \"{}\" after restoring",
            tcp_field_label(&c.field),
            tcp_value(&now, &c.field).unwrap_or("nothing")
        ));
    }
    b.extras.remove(&extra_key(TCP_DEFAULTS));
    b.tweaks.remove(TCP_DEFAULTS);
    save(b)?;
    if kept.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "Changed after Warden's change, so Warden left {} as {}: {}",
            if kept.len() == 1 { "it" } else { "them" },
            if kept.len() == 1 { "it is" } else { "they are" },
            kept.join("; ")
        ))
    }
}

// ---------------------------------------------------------------------------
// Network offloads (0.9.0, network plan "Restore offload defaults")
// ---------------------------------------------------------------------------
//
// Checksum and large-send offloads that a tweak pack set to "0" on the wired
// adapter carrying the internet connection, where the driver's own default
// has them on. Only the keywords in [`STATIC_OFFLOADS`], only that adapter,
// and only back to the default its driver declares (`Ndi\Params\<keyword>`
// `default`), never "on" in general. The values live in the adapter's driver
// key (Control\Class\{4d36e972-...}\NNNN); the adapter is then restarted so
// the driver reads them, which drops the connection for a few seconds, so
// nothing is changed (or undone) while Windows reports a full-screen game in
// front (the only game signal Warden reads); the user is asked to close games.
//
// Backup: `Backup.extras["correction.fix_nic_offloads"]` with the adapter and
// each keyword's exact original value and registry type, plus the usual
// empty marker. Revert only ever writes "0" to one of these keywords in a
// network adapter's driver key, so an edited backup file can't make it write
// anything else (audit S1).

/// Checksum and large-send offloads: the standard NDIS keywords Microsoft's
/// low-latency guidance says to keep on ("Enable static offloads").
pub const STATIC_OFFLOADS: [&str; 7] = [
    "*IPChecksumOffloadIPv4",
    "*TCPChecksumOffloadIPv4",
    "*TCPChecksumOffloadIPv6",
    "*UDPChecksumOffloadIPv4",
    "*UDPChecksumOffloadIPv6",
    "*LsoV2IPv4",
    "*LsoV2IPv6",
];

/// One offload to put back: its keyword and the driver's default value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OffloadFix {
    pub keyword: &'static str,
    pub default: String,
}

/// The canonical keyword for `k` (any case), if it is one Warden changes.
fn offload_keyword(k: &str) -> Option<&'static str> {
    STATIC_OFFLOADS.iter().copied().find(|s| s.eq_ignore_ascii_case(k))
}

/// The NDIS values that mean "on" for these keywords (checksum offloads: 1 Tx,
/// 2 Rx, 3 Rx and Tx; large send: 1).
fn offload_on_value(v: &str) -> bool {
    matches!(v, "1" | "2" | "3")
}

/// Pure: the offloads to put back on `nic`. A keyword from
/// [`STATIC_OFFLOADS`] counts only when it is set to "0" in the adapter's key
/// and the driver declares a default that turns it on (and, when the driver
/// lists its choices, is one of them). Anything else is left alone.
pub fn offload_plan(nic: &crate::hw::NicFacts) -> Vec<OffloadFix> {
    STATIC_OFFLOADS
        .iter()
        .filter_map(|&k| {
            let p = nic.prop(k)?;
            if p.value.as_deref().map(str::trim) != Some("0") {
                return None;
            }
            let d = p.default.as_deref()?.trim();
            if !offload_on_value(d) || (!p.options.is_empty() && !p.offers(d)) {
                return None;
            }
            Some(OffloadFix { keyword: k, default: d.to_string() })
        })
        .collect()
}

/// One offload Warden changed: the exact value before and the value written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadChange {
    pub keyword: String,
    pub original: RegValue,
    pub written: RegValue,
}

/// The offload backup: the adapter (its driver key and id) and each change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OffloadRecord {
    pub guid: String,
    pub class_path: String,
    /// The adapter's name, for messages only.
    pub adapter: String,
    pub changes: Vec<OffloadChange>,
}

/// Pure: does a registry value read as 0 (the text or the number)?
fn reads_zero(v: &RegValue) -> bool {
    match v {
        RegValue::Sz(s) => s.trim() == "0",
        RegValue::Dword(d) => *d == 0,
    }
}

/// Pure: `n` in the registry type of `like` (the type the driver key uses).
fn reg_like(like: &RegValue, n: &str) -> Result<RegValue, String> {
    Ok(match like {
        RegValue::Sz(_) => RegValue::Sz(n.to_string()),
        RegValue::Dword(_) => RegValue::Dword(n.parse().map_err(|_| format!("\"{n}\" isn't a number"))?),
    })
}

/// Pure: the changes for `plan`, from the exact values read just now (in the
/// same order). Each must still be "0"; the default is written in the same
/// registry type.
pub fn offload_changes(plan: &[OffloadFix], originals: &[Option<RegValue>]) -> Result<Vec<OffloadChange>, String> {
    if plan.len() != originals.len() {
        return Err("The adapter's settings changed while Warden read them".into());
    }
    plan.iter()
        .zip(originals)
        .map(|(f, o)| match o {
            Some(v) if reads_zero(v) => Ok(OffloadChange {
                keyword: f.keyword.to_string(),
                original: v.clone(),
                written: reg_like(v, &f.default)?,
            }),
            _ => Err(format!("{} changed while Warden read it, so nothing was changed", f.keyword)),
        })
        .collect()
}

/// Pure: a network adapter's driver key (`NET_CLASS\NNNN`).
fn adapter_key_ok(path: &str) -> bool {
    crate::tweaks::child_of(path, crate::hw::NET_CLASS)
        .is_some_and(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit()))
}

/// Pure: may this backup be restored? Only "0" (as text or a number) back to
/// one of [`STATIC_OFFLOADS`] in a network adapter's driver key, over a value
/// that turns it on in the same type. Anything else means the file was edited.
pub fn offload_record_ok(r: &OffloadRecord) -> Result<(), String> {
    if !adapter_key_ok(&r.class_path) || !crate::tweaks::is_braced_guid(&r.guid) {
        return Err("The offload backup names something other than a network adapter".into());
    }
    if r.changes.is_empty() {
        return Err("The offload backup lists no settings".into());
    }
    for c in &r.changes {
        let same_type = matches!(
            (&c.original, &c.written),
            (RegValue::Sz(_), RegValue::Sz(_)) | (RegValue::Dword(_), RegValue::Dword(_))
        );
        let written_on = match &c.written {
            RegValue::Sz(s) => offload_on_value(s.trim()),
            RegValue::Dword(d) => offload_on_value(&d.to_string()),
        };
        if offload_keyword(&c.keyword).is_none() || !reads_zero(&c.original) || !same_type || !written_on {
            return Err(format!("The offload backup lists a value Warden never writes ({})", c.keyword));
        }
    }
    Ok(())
}

pub fn offload_record(b: &Backup) -> Option<OffloadRecord> {
    serde_json::from_str(b.extras.get(&extra_key(OFFLOADS))?).ok()
}

/// The adapter, its driver keys and the PC (real in Warden, a map in tests).
pub trait OffloadIo {
    /// The wired adapter that carries the internet connection, if there is one.
    fn internet_adapter(&mut self) -> Result<Option<crate::hw::NicFacts>, String>;
    /// The adapter id (NetCfgInstanceId) in a driver key; None when the key is gone.
    fn instance_id(&mut self, class_path: &str) -> Result<Option<String>, String>;
    /// The driver key the adapter with this id has now; None when it's gone.
    fn driver_key(&mut self, guid: &str) -> Result<Option<String>, String>;
    fn read(&mut self, class_path: &str, keyword: &str) -> Result<Option<RegValue>, String>;
    /// Write into the existing driver key (never creates it).
    fn write(&mut self, class_path: &str, keyword: &str, value: &RegValue) -> Result<(), String>;
    /// Whether the adapter is turned off in Windows now (by the user, say).
    fn turned_off(&mut self, guid: &str) -> Result<bool, String>;
    /// Restart the adapter so its driver reads the values (a short disconnect).
    /// An adapter that is turned off stays off.
    fn restart(&mut self, guid: &str) -> Result<(), String>;
    /// After a restart that failed: turn the adapter on again if the restart
    /// left it off (its driver reads the values then). One that is on is
    /// restarted only when `restart` says so. Only for an adapter that was on
    /// before Warden restarted it. Ok means that it is on.
    fn bring_back(&mut self, guid: &str, restart: bool) -> Result<(), String>;
    /// A game that seems to be running now, named for the message.
    fn game_running(&mut self) -> Option<String>;
}

pub struct WinOffloads;

impl OffloadIo for WinOffloads {
    fn internet_adapter(&mut self) -> Result<Option<crate::hw::NicFacts>, String> {
        let Some(guid) = crate::probe::net::internet_wired_guid()? else { return Ok(None) };
        Ok(crate::hw::read_nics()?.into_iter().find(|n| n.guid.eq_ignore_ascii_case(&guid) && !n.wireless))
    }
    fn instance_id(&mut self, class_path: &str) -> Result<Option<String>, String> {
        Ok(match crate::backup::read_value("HKLM", class_path, "NetCfgInstanceId")? {
            Some(RegValue::Sz(s)) => Some(s),
            _ => None,
        })
    }
    fn driver_key(&mut self, guid: &str) -> Result<Option<String>, String> {
        crate::tweaks::adapter_driver_key(guid)
    }
    fn read(&mut self, class_path: &str, keyword: &str) -> Result<Option<RegValue>, String> {
        crate::backup::read_value_exact("HKLM", class_path, keyword)
    }
    fn write(&mut self, class_path: &str, keyword: &str, value: &RegValue) -> Result<(), String> {
        crate::backup::write_existing_value("HKLM", class_path, keyword, value)
    }
    fn turned_off(&mut self, guid: &str) -> Result<bool, String> {
        let out = crate::util::powershell_timeout(&turned_off_script(guid)?, std::time::Duration::from_secs(60))?;
        match out.trim() {
            "off" => Ok(true),
            "on" => Ok(false),
            _ => Err("Windows didn't say whether the network adapter is on".into()),
        }
    }
    fn restart(&mut self, guid: &str) -> Result<(), String> {
        crate::util::powershell_timeout(&restart_script(guid)?, std::time::Duration::from_secs(90)).map(drop)
    }
    fn bring_back(&mut self, guid: &str, restart: bool) -> Result<(), String> {
        let script = bring_back_script(guid, restart)?;
        crate::util::powershell_timeout(&script, std::time::Duration::from_secs(120)).map(drop)
    }
    fn game_running(&mut self) -> Option<String> {
        crate::util::game_running()
    }
}

/// Pure: the start of every adapter script. `Get-One` finds one adapter by its
/// id (checked to be a GUID, so nothing else reaches PowerShell); `Test-Off`
/// says whether it is turned off (its administrative state, a number that is
/// the same in every Windows language).
fn adapter_script(guid: &str, body: &str) -> Result<String, String> {
    if !crate::tweaks::is_braced_guid(guid) {
        return Err("Not a network adapter id".into());
    }
    Ok(format!(
        "function Get-One {{ $a = @(Get-NetAdapter -ErrorAction Stop | Where-Object {{ $_.InterfaceGuid -eq '{guid}' }}); \
         if ($a.Count -ne 1) {{ throw 'Windows did not find the adapter' }}; $a[0] }}; \
         function Test-Off($a) {{ [int]$a.InterfaceAdminStatus -eq 2 }}; {body}"
    ))
}

/// Pure: prints "off" or "on". Changes nothing.
fn turned_off_script(guid: &str) -> Result<String, String> {
    adapter_script(guid, "if (Test-Off (Get-One)) { 'off' } else { 'on' }")
}

/// Pure: the script that restarts one adapter. A disabled adapter is left
/// disabled: its driver reads the values when it's turned on. A restart that
/// leaves the adapter off is a failure, whatever Windows reported.
fn restart_script(guid: &str) -> Result<String, String> {
    adapter_script(
        guid,
        "$a = Get-One; if (-not (Test-Off $a)) { \
         Restart-NetAdapter -InputObject $a -Confirm:$false -ErrorAction Stop; \
         for ($i = 0; (Test-Off (Get-One)); $i++) { \
         if ($i -ge 5) { throw 'the adapter is still turned off' }; Start-Sleep -Seconds 1 } }",
    )
}

/// Pure: the script behind [`OffloadIo::bring_back`]. It tries a few times,
/// because Windows may still be finishing the restart that failed.
fn bring_back_script(guid: &str, restart: bool) -> Result<String, String> {
    let restart = if restart {
        "elseif (-not $read) { Restart-NetAdapter -InputObject $a -Confirm:$false -ErrorAction Stop; $read = $true }"
    } else {
        "else { $read = $true }"
    };
    adapter_script(
        guid,
        &format!(
            "$read = $false; $why = 'the adapter is still turned off'; \
             for ($i = 0; $i -lt 5; $i++) {{ try {{ $a = Get-One; \
             if (Test-Off $a) {{ Enable-NetAdapter -InputObject $a -Confirm:$false -ErrorAction Stop; $read = $true }} \
             {restart}; \
             Start-Sleep -Seconds 1; if ($read -and -not (Test-Off (Get-One))) {{ exit 0 }} }} \
             catch {{ $why = \"$_\"; Start-Sleep -Seconds 2 }} }}; throw $why"
        ),
    )
}

/// What Warden says when a game seems to be running.
pub fn game_refusal(game: &str) -> String {
    format!(
        "{game} seems to be running, so Warden changed nothing. This restarts the network adapter, which drops \
         the connection for a few seconds: close the game first."
    )
}

/// Applied when the internet adapter has no offload to put back, NotApplied
/// when it has one, Unsupported when no wired adapter carries the internet
/// connection. While the adapter can't be seen (for example during its
/// restart), a change Warden made is judged from its own driver key.
pub fn offloads_status(io: &mut impl OffloadIo, b: &Backup) -> crate::tweaks::Status {
    use crate::tweaks::Status;
    match io.internet_adapter() {
        Ok(Some(nic)) if offload_plan(&nic).is_empty() => Status::Applied,
        Ok(Some(_)) => Status::NotApplied,
        Ok(None) => record_status(io, b).unwrap_or(Status::Unsupported),
        Err(_) => record_status(io, b).unwrap_or(Status::Unknown),
    }
}

/// `r` with the driver key its adapter has now: Windows can give the key
/// another number (a new driver, another slot). None: the adapter is gone.
fn follow_adapter(io: &mut impl OffloadIo, mut r: OffloadRecord) -> Result<Option<OffloadRecord>, String> {
    if !io.instance_id(&r.class_path)?.is_some_and(|id| id.eq_ignore_ascii_case(&r.guid)) {
        match io.driver_key(&r.guid)? {
            Some(key) => r.class_path = key,
            None => return Ok(None),
        }
    }
    Ok(Some(r))
}

/// Status from the driver key Warden changed: NotApplied when a recorded
/// offload is "0" again. None without a record.
fn record_status(io: &mut impl OffloadIo, b: &Backup) -> Option<crate::tweaks::Status> {
    use crate::tweaks::Status;
    let r = offload_record(b)?;
    let r = follow_adapter(io, r.clone()).ok().flatten().unwrap_or(r);
    let mut off = false;
    for c in &r.changes {
        let Some(kw) = offload_keyword(&c.keyword) else { return Some(Status::Unknown) };
        match io.read(&r.class_path, kw) {
            Ok(v) => off |= v.is_some_and(|v| reads_zero(&v)),
            Err(_) => return Some(Status::Unknown),
        }
    }
    Some(if off { Status::NotApplied } else { Status::Applied })
}

/// Labels for History: "TCP Checksum Offload (IPv4): Disabled".
fn describe_offloads(nic: &crate::hw::NicFacts, plan: &[OffloadFix], value: impl Fn(&OffloadFix) -> String) -> String {
    let parts: Vec<String> = plan
        .iter()
        .map(|f| {
            let p = nic.prop(f.keyword);
            let label = p.and_then(|p| p.label.clone()).unwrap_or_else(|| f.keyword.trim_start_matches('*').into());
            let v = value(f);
            let shown = p.and_then(|p| p.options.iter().find(|(k, _)| *k == v)).map(|(_, l)| l.clone()).unwrap_or(v);
            format!("{label}: {shown}")
        })
        .collect();
    format!("{}: {}", nic.description, parts.join("; "))
}

/// A finished offload apply: History's descriptions. Only returned once the
/// adapter restarted with the new values (otherwise they were put back).
#[derive(Debug, PartialEq, Eq)]
pub struct OffloadApplied {
    pub original: String,
    pub new_value: String,
}

/// What to do when the adapter may still be off.
const ADAPTER_OFF_HELP: &str = "if the connection doesn't come back, turn the network adapter on in Settings > \
                                Network & internet > Advanced network settings, or restart the PC";

/// Restart the adapter, then check that its driver key still holds `expect`
/// (the driver reads its values while it starts). `recover`: the restart
/// before this one failed and may have left the adapter off, although it was
/// on before Warden's change.
fn restart_and_check(
    io: &mut impl OffloadIo,
    guid: &str,
    class_path: &str,
    expect: &[(&str, &RegValue)],
    recover: bool,
) -> Result<(), String> {
    if recover {
        io.bring_back(guid, true)?;
    } else {
        io.restart(guid)?;
    }
    for (kw, v) in expect {
        let now = io.read(class_path, kw)?;
        if now.as_ref() != Some(*v) {
            return Err(format!(
                "Windows reports {kw} as {} after the adapter restarted",
                crate::backup::describe_value(now.as_ref())
            ));
        }
    }
    Ok(())
}

/// The values couldn't be put back after a failed restart: at least the
/// adapter must not stay off (never restarted here). What to add to the
/// message when it may be.
fn stay_online(io: &mut impl OffloadIo, guid: &str) -> String {
    match io.bring_back(guid, false) {
        Ok(()) => String::new(),
        Err(e) => format!(" The adapter may be turned off ({e}); {ADAPTER_OFF_HELP}."),
    }
}

/// Write each value and read it back; the failures (none when all of them
/// read back exactly, type included).
fn write_checked(io: &mut impl OffloadIo, class_path: &str, values: &[(&str, &RegValue)]) -> Vec<String> {
    let mut errors = Vec::new();
    for (kw, v) in values {
        match io.write(class_path, kw, v).and_then(|_| io.read(class_path, kw)) {
            Ok(Some(now)) if now == **v => {}
            Ok(now) => errors.push(format!("{kw} reads {}", crate::backup::describe_value(now.as_ref()))),
            Err(e) => errors.push(format!("{kw}: {e}")),
        }
    }
    errors
}

/// Put the flagged offloads on the internet adapter back to the driver's
/// defaults, then restart the adapter. None when there's nothing to change.
pub fn offloads_apply(
    io: &mut impl OffloadIo,
    b: &mut Backup,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<Option<OffloadApplied>, String> {
    if let Some(g) = io.game_running() {
        return Err(game_refusal(&g));
    }
    let Some(nic) = io.internet_adapter()? else { return Ok(None) };
    let plan = offload_plan(&nic);
    if plan.is_empty() {
        return Ok(None);
    }
    if !adapter_key_ok(&nic.class_path) || !crate::tweaks::is_braced_guid(&nic.guid) {
        return Err("Windows reported an adapter key Warden doesn't change".into());
    }
    let mut originals = Vec::new();
    for f in &plan {
        originals.push(io.read(&nic.class_path, f.keyword)?);
    }
    let changes = offload_changes(&plan, &originals)?;

    // First write wins: an earlier record keeps its originals.
    let mut earlier = offload_record(b);
    // A stale record: its adapter is gone. Revert would only forget it, so
    // it's dropped and this starts fresh. An edited record stays.
    if let Some(r) = earlier.clone().filter(|r| offload_record_ok(r).is_ok()) {
        earlier = follow_adapter(io, r)?;
    }
    let mut rec = match &earlier {
        Some(r) if r.guid.eq_ignore_ascii_case(&nic.guid) && r.class_path.eq_ignore_ascii_case(&nic.class_path) => {
            r.clone()
        }
        Some(r) => {
            return Err(format!(
                "Warden already changed the offloads of another adapter ({}). Revert that first.",
                r.adapter
            ))
        }
        None => OffloadRecord {
            guid: nic.guid.clone(),
            class_path: nic.class_path.clone(),
            adapter: nic.description.clone(),
            changes: Vec::new(),
        },
    };
    for c in &changes {
        match rec.changes.iter_mut().find(|e| e.keyword.eq_ignore_ascii_case(&c.keyword)) {
            Some(e) => e.written = c.written.clone(),
            None => rec.changes.push(c.clone()),
        }
    }
    b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&rec).map_err(|e| e.to_string())?);
    b.tweaks.entry(OFFLOADS.to_string()).or_default();
    // The backup exists before anything is written.
    save(b)?;

    let mut done: Vec<(&OffloadFix, &OffloadChange)> = Vec::new();
    let mut result = Ok(());
    for (f, c) in plan.iter().zip(&changes) {
        if let Err(e) = io.write(&nic.class_path, f.keyword, &c.written) {
            result = Err(format!("{}: {e}", f.keyword));
            break;
        }
        done.push((f, c));
    }
    if result.is_ok() {
        for (f, c) in plan.iter().zip(&changes) {
            match io.read(&nic.class_path, f.keyword) {
                Ok(Some(v)) if v == c.written => {}
                Ok(v) => {
                    result = Err(format!(
                        "Windows reports {} as {} after the change",
                        f.keyword,
                        crate::backup::describe_value(v.as_ref())
                    ));
                    break;
                }
                Err(e) => {
                    result = Err(e);
                    break;
                }
            }
        }
    }
    if let Err(e) = result {
        // Put back the values found just now (the driver never saw the
        // others), then drop a record this call made.
        let errors: Vec<String> =
            done.iter().filter_map(|(f, c)| io.write(&nic.class_path, f.keyword, &c.original).err()).collect();
        if earlier.is_none() && errors.is_empty() {
            b.extras.remove(&extra_key(OFFLOADS));
            b.tweaks.remove(OFFLOADS);
            let _ = save(b);
        }
        return Err(if errors.is_empty() {
            format!("{e}. The settings were put back as they were.")
        } else {
            format!("{e}. Putting them back also failed ({}); Revert will try again.", errors.join("; "))
        });
    }
    // The driver reads the values when the adapter restarts. If it doesn't
    // restart (or the values don't survive it), nothing is left half done:
    // the values found just now are written back and the adapter restarted
    // again; if they can't be written back, the record stays for Revert.
    let written: Vec<(&str, &RegValue)> = plan.iter().zip(&changes).map(|(f, c)| (f.keyword, &c.written)).collect();
    // The adapter carries the internet connection, so it is on.
    if let Err(e) = restart_and_check(io, &nic.guid, &nic.class_path, &written, false) {
        let originals: Vec<(&str, &RegValue)> =
            plan.iter().zip(&changes).map(|(f, c)| (f.keyword, &c.original)).collect();
        let errors = write_checked(io, &nic.class_path, &originals);
        if !errors.is_empty() {
            // The record (saved before the first write) stays: Revert retries.
            return Err(format!(
                "The adapter didn't restart properly ({e}), and putting the previous values back also failed \
                 ({}). Warden kept its backup, so Revert can try again.{}",
                errors.join("; "),
                stay_online(io, &nic.guid)
            ));
        }
        // Back as they were: the record goes back to what it was before this call.
        match &earlier {
            None => {
                b.extras.remove(&extra_key(OFFLOADS));
                b.tweaks.remove(OFFLOADS);
            }
            Some(r) => {
                if let Ok(s) = serde_json::to_string(r) {
                    b.extras.insert(extra_key(OFFLOADS), s);
                }
            }
        }
        let _ = save(b);
        return Err(match restart_and_check(io, &nic.guid, &nic.class_path, &originals, true) {
            Ok(()) => format!(
                "The adapter didn't restart properly ({e}), so Warden put the previous values back. Nothing was \
                 changed."
            ),
            Err(e2) => format!(
                "The adapter didn't restart properly ({e}), so Warden put the previous values back. Restarting \
                 the adapter again also failed ({e2}); {ADAPTER_OFF_HELP}."
            ),
        });
    }
    Ok(Some(OffloadApplied {
        original: describe_offloads(&nic, &plan, |_| "0".into()),
        new_value: describe_offloads(&nic, &plan, |f| f.default.clone()),
    }))
}

/// Put back the exact values Warden recorded, then restart the adapter (if it
/// doesn't, Warden's values go back and the record stays, so nothing is left
/// half done). A value changed after Warden's change is kept (audit C3); an
/// adapter whose driver key got another number is followed; one that is gone
/// has nothing left to restore.
pub fn offloads_revert(
    io: &mut impl OffloadIo,
    b: &mut Backup,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    let mut rec =
        offload_record(b).ok_or("No Warden backup for the network offloads (they weren't changed by Warden)")?;
    offload_record_ok(&rec)
        .map_err(|e| format!("{e}. The backup file may have been edited, so Warden didn't restore the offloads."))?;
    if let Some(g) = io.game_running() {
        return Err(game_refusal(&g));
    }
    let forget = |b: &mut Backup| {
        b.extras.remove(&extra_key(OFFLOADS));
        b.tweaks.remove(OFFLOADS);
    };
    rec = match follow_adapter(io, rec)? {
        Some(rec) => rec,
        None => {
            // The adapter was removed: its settings went with it.
            forget(b);
            save(b)?;
            return Err(
                "The network adapter this was changed on is no longer on this PC, so there was nothing to put \
                        back."
                    .into(),
            );
        }
    };
    let mut todo = Vec::new();
    let mut kept = Vec::new();
    for c in &rec.changes {
        let kw = offload_keyword(&c.keyword).ok_or("The offload backup lists an unknown setting")?;
        match io.read(&rec.class_path, kw)? {
            Some(v) if v == c.original => {}
            Some(v) if v == c.written => todo.push((kw, c)),
            v => kept.push(format!("{kw} ({})", crate::backup::describe_value(v.as_ref()))),
        }
    }
    // Read before anything is written: an adapter the user turned off stays
    // off, one that was on must be on again whatever happens below.
    let was_off = if todo.is_empty() {
        false
    } else {
        io.turned_off(&rec.guid)
            .map_err(|e| format!("Warden couldn't check the network adapter ({e}), so nothing was changed"))?
    };
    let errors: Vec<String> = todo
        .iter()
        .filter_map(|(kw, c)| io.write(&rec.class_path, kw, &c.original).err().map(|e| format!("{kw}: {e}")))
        .collect();
    if !errors.is_empty() {
        return Err(format!("Some offloads couldn't be restored ({}). Revert will try again.", errors.join("; ")));
    }
    for (kw, c) in &todo {
        let now = io.read(&rec.class_path, kw)?;
        if now.as_ref() != Some(&c.original) {
            return Err(format!(
                "Windows reports {kw} as {} after restoring",
                crate::backup::describe_value(now.as_ref())
            ));
        }
    }
    // The record goes only once the adapter restarted with the restored
    // values. If it doesn't, Warden's values are written back (so the record
    // still describes the PC) and the adapter restarted again: Revert retries.
    if !todo.is_empty() {
        let originals: Vec<(&str, &RegValue)> = todo.iter().map(|(kw, c)| (*kw, &c.original)).collect();
        if let Err(e) = restart_and_check(io, &rec.guid, &rec.class_path, &originals, false) {
            let ours: Vec<(&str, &RegValue)> = todo.iter().map(|(kw, c)| (*kw, &c.written)).collect();
            let errors = write_checked(io, &rec.class_path, &ours);
            if !errors.is_empty() {
                return Err(format!(
                    "The adapter didn't restart properly ({e}), and putting Warden's values back also failed ({}), \
                     so some offloads may be restored and others not. Warden kept its backup, so Revert can try \
                     again.{}",
                    errors.join("; "),
                    if was_off { String::new() } else { stay_online(io, &rec.guid) }
                ));
            }
            return Err(match restart_and_check(io, &rec.guid, &rec.class_path, &ours, !was_off) {
                Ok(()) => format!(
                    "The adapter didn't restart properly ({e}), so Warden put its values back and kept its backup. \
                     Nothing was changed; Revert can try again."
                ),
                Err(e2) => format!(
                    "The adapter didn't restart properly ({e}), so Warden put its values back and kept its backup. \
                     Restarting the adapter again also failed ({e2}); {ADAPTER_OFF_HELP}. Revert can try again."
                ),
            });
        }
    }
    forget(b);
    save(b)?;
    let mut notes = Vec::new();
    if !kept.is_empty() {
        notes.push(format!("Changed after Warden's change, so Warden left them as they are: {}", kept.join("; ")));
    }
    if notes.is_empty() {
        Ok(())
    } else {
        Err(notes.join(". "))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A PC whose active plan is number `n`, with processor boost turned off.
    pub(crate) fn active_plan(n: u32) -> impl PowerIo {
        Mock::plan(guid(n, 0, 0, [0; 8]), 0, 100, 33)
    }

    /// A power store in memory, with failure switches.
    #[derive(Default)]
    struct Mock {
        active: Option<GUID>,
        values: HashMap<(String, u32), u32>,
        defaults: HashMap<u32, u32>,
        fail_write_of: Option<u32>,
        fail_activate: bool,
        ignore_writes: bool,
        writes: usize,
        activations: usize,
        /// A read fails although the plan is still there (access denied).
        read_fails: bool,
        /// Windows can't list the plans either.
        list_fails: bool,
    }

    impl Mock {
        fn plan(scheme: GUID, boost: u32, max: u32, epp: u32) -> Mock {
            let s = guid_to_string(&scheme);
            let mut m = Mock { active: Some(scheme), ..Default::default() };
            m.values.insert((s.clone(), BOOST_GUID.data1), boost);
            m.values.insert((s.clone(), MAX_STATE_GUID.data1), max);
            m.values.insert((s, EPP_GUID.data1), epp);
            m.defaults.insert(BOOST_GUID.data1, 2);
            m.defaults.insert(MAX_STATE_GUID.data1, 100);
            m.defaults.insert(EPP_GUID.data1, 33);
            m
        }
        fn get(&self, scheme: &GUID, setting: &GUID) -> Option<u32> {
            self.values.get(&(guid_to_string(scheme), setting.data1)).copied()
        }
    }

    impl PowerIo for Mock {
        fn plan_exists(&mut self, scheme: &GUID) -> Result<bool, String> {
            if self.list_fails {
                return Err("busy".into());
            }
            let s = guid_to_string(scheme);
            Ok(self.values.keys().any(|(k, _)| *k == s))
        }
        fn active(&mut self) -> Result<GUID, String> {
            self.active.ok_or_else(|| "no plan".into())
        }
        fn read(&mut self, scheme: &GUID, _: &GUID, setting: &GUID) -> Result<u32, String> {
            if self.read_fails {
                return Err("access denied".into());
            }
            self.get(scheme, setting).ok_or_else(|| "missing".into())
        }
        fn default_value(&mut self, _: &GUID, _: &GUID, setting: &GUID) -> Result<u32, String> {
            self.defaults.get(&setting.data1).copied().ok_or_else(|| "no default".into())
        }
        fn write(&mut self, scheme: &GUID, _: &GUID, setting: &GUID, value: u32) -> Result<(), String> {
            if self.fail_write_of == Some(value) {
                return Err("access denied".into());
            }
            self.writes += 1;
            if !self.ignore_writes {
                self.values.insert((guid_to_string(scheme), setting.data1), value);
            }
            Ok(())
        }
        fn activate(&mut self, _: &GUID) -> Result<(), String> {
            self.activations += 1;
            if self.fail_activate {
                Err("busy".into())
            } else {
                Ok(())
            }
        }
    }

    const CUSTOM: GUID = guid(0x11111111, 0x2222, 0x3333, [0x44, 0x44, 0x55, 0x55, 0x55, 0x55, 0x55, 0x55]);

    fn no_save(_: &Backup) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn guids_round_trip() {
        let s = guid_to_string(&BALANCED);
        assert_eq!(s, "381b4222-f694-41f0-9685-ff5bb260df2e");
        assert!(same(&guid_from_str(&s).unwrap(), &BALANCED));
        assert!(same(&guid_from_str("{8C5E7FDA-E8BF-4A96-9A85-A6E23A8C635C}").unwrap(), &HIGH_PERF));
        assert!(guid_from_str("not-a-guid").is_none());
        assert!(same(&personality(&CUSTOM), &BALANCED));
        assert!(same(&personality(&HIGH_PERF), &HIGH_PERF));
    }

    #[test]
    fn targets_only_fix_what_is_wrong() {
        assert_eq!(target(MAX_STATE, 99, None), Ok(Some(100)));
        assert_eq!(target(MAX_STATE, 100, None), Ok(None));
        assert_eq!(target(BOOST, 0, Some(2)), Ok(Some(2)));
        assert_eq!(target(BOOST, 1, Some(2)), Ok(None));
        assert!(target(BOOST, 0, Some(0)).is_err(), "no default to restore");
        assert!(target(BOOST, 0, None).is_err());
        assert_eq!(target(EPP, 100, Some(33)), Ok(Some(33)));
        assert_eq!(target(EPP, 50, Some(33)), Ok(None));
        assert!(target(EPP, 100, Some(90)).is_err());
    }

    #[test]
    fn status_follows_the_problem() {
        use crate::tweaks::Status;
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        assert_eq!(status(&mut m, BOOST), Status::NotApplied);
        assert_eq!(status(&mut m, MAX_STATE), Status::Applied);
        assert_eq!(status(&mut m, EPP), Status::Applied);
        m.defaults.insert(BOOST_GUID.data1, 0);
        assert_eq!(status(&mut m, BOOST), Status::Unsupported);
        m.active = None;
        assert_eq!(status(&mut m, BOOST), Status::Unknown);
    }

    #[test]
    fn apply_read_back_and_revert() {
        let mut m = Mock::plan(CUSTOM, 0, 80, 100);
        let mut b = Backup::default();
        let mut saves = 0;
        let (orig, new) = apply(&mut m, &mut b, BOOST, |_| {
            saves += 1;
            Ok(())
        })
        .unwrap()
        .unwrap();
        assert_eq!(orig, "Processor performance boost mode: Disabled");
        assert_eq!(new, "Processor performance boost mode: Aggressive");
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(2));
        assert_eq!(m.activations, 1, "the plan is re-applied so the change takes effect");
        assert!(saves >= 1);
        assert_eq!(
            record_of(&b, BOOST).unwrap(),
            PowerRecord { scheme: guid_to_string(&CUSTOM), original: 0, written: 2 }
        );
        assert!(b.has(BOOST));

        apply(&mut m, &mut b, MAX_STATE, no_save).unwrap();
        assert_eq!(m.get(&CUSTOM, &MAX_STATE_GUID), Some(100));
        apply(&mut m, &mut b, EPP, no_save).unwrap();
        assert_eq!(m.get(&CUSTOM, &EPP_GUID), Some(33));

        // Nothing to do a second time: no change, no new record.
        let writes = m.writes;
        assert_eq!(apply(&mut m, &mut b, BOOST, no_save), Ok(None));
        assert_eq!(m.writes, writes);

        for id in [BOOST, MAX_STATE, EPP] {
            revert(&mut m, &mut b, id, no_save).unwrap();
            assert!(!b.has(id) && !has_record(&b, id));
        }
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(0));
        assert_eq!(m.get(&CUSTOM, &MAX_STATE_GUID), Some(80));
        assert_eq!(m.get(&CUSTOM, &EPP_GUID), Some(100));
        assert!(revert(&mut m, &mut b, BOOST, no_save).is_err(), "no backup, nothing to undo");
    }

    #[test]
    fn failed_write_changes_nothing_and_leaves_no_record() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        m.fail_write_of = Some(2);
        let mut b = Backup::default();
        let e = apply(&mut m, &mut b, BOOST, no_save).unwrap_err();
        assert!(e.contains("access denied") && e.contains("put back"), "{e}");
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(0));
        assert!(!b.has(BOOST) && !has_record(&b, BOOST));
    }

    #[test]
    fn failed_activation_rolls_back() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        m.fail_activate = true;
        let mut b = Backup::default();
        let e = apply(&mut m, &mut b, BOOST, no_save).unwrap_err();
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(0), "written value rolled back");
        // Rolling back also needs the activation, which fails: the record stays for Revert.
        assert!(e.contains("Revert will try again"), "{e}");
        assert!(has_record(&b, BOOST));
    }

    #[test]
    fn read_back_mismatch_is_a_failure() {
        // Writes silently ignored (e.g. a policy overrides the plan).
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        m.ignore_writes = true;
        let mut b = Backup::default();
        let e = apply(&mut m, &mut b, BOOST, no_save).unwrap_err();
        assert!(e.contains("Windows reports Disabled"), "{e}");
        assert!(!has_record(&b, BOOST));
    }

    #[test]
    fn backup_is_saved_before_the_write() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        // A save that fails: nothing may be written.
        let e = apply(&mut m, &mut b, BOOST, |_| Err("disk full".into())).unwrap_err();
        assert_eq!(e, "disk full");
        assert_eq!(m.writes, 0);
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(0));
    }

    #[test]
    fn ownership_first_original_kept_and_plan_bound() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        // Changed back outside Warden to Disabled, then corrected again:
        // the original stays the first one Warden saw.
        m.values.insert((guid_to_string(&CUSTOM), BOOST_GUID.data1), 0);
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        assert_eq!(record_of(&b, BOOST).unwrap().original, 0);
        // Another plan active now: refused until the first change is reverted.
        let other = Mock::plan(HIGH_PERF, 0, 100, 33);
        let mut m2 = Mock { values: m.values.clone(), ..other };
        m2.values.extend(Mock::plan(HIGH_PERF, 0, 100, 33).values);
        assert!(apply(&mut m2, &mut b, BOOST, no_save).unwrap_err().contains("another power plan"));
        // Revert goes to the plan it was changed in, even when another is active.
        revert(&mut m2, &mut b, BOOST, no_save).unwrap();
        assert_eq!(m2.get(&CUSTOM, &BOOST_GUID), Some(0));
        assert_eq!(m2.activations, 0, "an inactive plan isn't activated");
    }

    /// A correction made in one plan is judged there while another plan with
    /// the same problem is active: it wasn't undone.
    #[test]
    fn a_correction_is_judged_in_the_plan_it_was_made_in() {
        use crate::tweaks::{Elsewhere, Status};
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        assert_eq!(recorded_status(&mut m, &b, BOOST), None, "nothing corrected");
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        assert_eq!(recorded_status(&mut m, &b, BOOST), None, "the same plan is active");

        m.values.extend(Mock::plan(HIGH_PERF, 0, 100, 33).values);
        m.active = Some(HIGH_PERF);
        assert_eq!(status(&mut m, BOOST), Status::NotApplied, "the active plan has its own value");
        assert_eq!(recorded_status(&mut m, &b, BOOST), Some((Status::Applied, Some(Elsewhere::OtherPlan))));
        // Really put back in the plan Warden corrected.
        m.values.insert((guid_to_string(&CUSTOM), BOOST_GUID.data1), 0);
        assert_eq!(recorded_status(&mut m, &b, BOOST), Some((Status::NotApplied, None)));
        // That plan was deleted.
        m.values.remove(&(guid_to_string(&CUSTOM), BOOST_GUID.data1));
        m.values.retain(|(s, _), _| *s != guid_to_string(&CUSTOM));
        assert_eq!(recorded_status(&mut m, &b, BOOST), Some((Status::Unsupported, Some(Elsewhere::PlanGone))));
    }

    #[test]
    fn deleted_plan_has_nothing_left_to_restore() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        m.values.clear();
        revert(&mut m, &mut b, BOOST, no_save).unwrap();
        assert!(!has_record(&b, BOOST));
    }

    #[test]
    fn a_failed_read_of_a_plan_that_still_exists_keeps_the_original() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        m.read_fails = true;
        let e = revert(&mut m, &mut b, BOOST, no_save).unwrap_err();
        assert!(e.contains("nothing was restored"), "{e}");
        assert!(has_record(&b, BOOST), "the original must survive a passing error");
        // Nor when Windows can't list the plans: only a plan known to be gone is forgotten.
        m.list_fails = true;
        assert!(revert(&mut m, &mut b, BOOST, no_save).is_err());
        assert!(has_record(&b, BOOST));
        // Once the read works again, Revert restores the original.
        m.read_fails = false;
        m.list_fails = false;
        revert(&mut m, &mut b, BOOST, no_save).unwrap();
        assert!(!has_record(&b, BOOST));
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(0));
    }

    #[derive(Default)]
    struct Cell {
        v: Option<Vec<String>>,
        fail_write: bool,
        ignore: bool,
    }
    impl MultiIo for Cell {
        fn read(&mut self) -> Result<Option<Vec<String>>, String> {
            Ok(self.v.clone())
        }
        fn write(&mut self, v: &[String]) -> Result<(), String> {
            if self.fail_write && v == [PAGEFILE_DEFAULT.to_string()] {
                return Err("access denied".into());
            }
            if !self.ignore {
                self.v = Some(v.to_vec());
            }
            Ok(())
        }
        fn delete(&mut self) -> Result<(), String> {
            self.v = None;
            Ok(())
        }
    }

    #[test]
    fn pagefile_rule() {
        use crate::probe::pagefile::{parse, Pagefile};
        let gb = 1u64 << 30;
        let pf = |raw: &[&str], peak: u64| Pagefile {
            entries: parse(&raw.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
            commit_limit: 32 * gb,
            commit_peak: peak * gb,
            commit_now: 0,
        };
        assert!(pagefile_needs_fix(&pf(&[], 5)), "no page file at all");
        assert!(!pagefile_needs_fix(&pf(&[r"?:\pagefile.sys"], 31)), "Windows manages it");
        assert!(!pagefile_needs_fix(&pf(&[r"C:\pagefile.sys 0 0"], 31)));
        assert!(!pagefile_needs_fix(&pf(&[r"C:\pagefile.sys 4096 4096"], 20)), "fixed but far from the limit");
        assert!(pagefile_needs_fix(&pf(&[r"C:\pagefile.sys 4096 4096"], 28)), "fixed and near the limit");
    }

    #[test]
    fn pagefile_apply_revert_and_rollback() {
        let custom = vec![r"C:\pagefile.sys 1024 1024".to_string()];
        let mut c = Cell { v: Some(custom.clone()), ..Default::default() };
        let mut b = Backup::default();
        assert_eq!(pagefile_apply(&mut c, &mut b, false, no_save), Ok(None), "finding not active: nothing");
        let (o, n) = pagefile_apply(&mut c, &mut b, true, no_save).unwrap().unwrap();
        assert_eq!(o, "Page file: C: 1024-1024 MB");
        assert_eq!(n, "Page file: Automatic (Windows' default)");
        assert_eq!(c.v, Some(vec![PAGEFILE_DEFAULT.to_string()]));
        assert_eq!(pagefile_record(&b).unwrap().original, Some(custom.clone()));
        pagefile_revert(&mut c, &mut b, no_save).unwrap();
        assert_eq!(c.v, Some(custom.clone()));
        assert!(!b.has(PAGEFILE));

        // No value at all before: revert deletes it again.
        let mut c = Cell::default();
        pagefile_apply(&mut c, &mut b, true, no_save).unwrap();
        pagefile_revert(&mut c, &mut b, no_save).unwrap();
        assert_eq!(c.v, None);

        // Failed write: nothing changed, no record.
        let mut c = Cell { v: Some(vec![]), fail_write: true, ..Default::default() };
        let e = pagefile_apply(&mut c, &mut b, true, no_save).unwrap_err();
        assert!(e.contains("put back"), "{e}");
        assert_eq!(c.v, Some(vec![]));
        assert!(pagefile_record(&b).is_none());

        // Ignored write: read-back catches it.
        let mut c = Cell { v: Some(vec![]), ignore: true, ..Default::default() };
        assert!(pagefile_apply(&mut c, &mut b, true, no_save).unwrap_err().contains("No page file"));

        // Backup saved before the write.
        let mut c = Cell { v: Some(custom.clone()), ..Default::default() };
        assert!(pagefile_apply(&mut c, &mut b, true, |_| Err("disk full".into())).is_err());
        assert_eq!(c.v, Some(custom));
    }

    #[test]
    fn reads_this_pcs_defaults() {
        // Read-only: the active plan's values and Windows' defaults.
        let mut io = WinPower;
        let scheme = io.active().unwrap();
        for id in [BOOST, MAX_STATE, EPP] {
            let (sub, setting) = setting_of(id).unwrap();
            println!(
                "{id}: plan {:?}, default {:?}, status {:?}",
                io.read(&scheme, &sub, &setting),
                io.default_value(&personality(&scheme), &sub, &setting),
                status(&mut WinPower, id)
            );
        }
    }

    #[test]
    fn revert_keeps_a_value_changed_after_warden() {
        // Warden turned boost back on (0 -> 2); the user then picked 1 in
        // another tool. Revert must not put the problem value 0 back.
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        m.values.insert((guid_to_string(&CUSTOM), BOOST_GUID.data1), 1);
        let writes = m.writes;
        let e = revert(&mut m, &mut b, BOOST, no_save).unwrap_err();
        assert!(e.contains("after Warden's change"), "{e}");
        assert_eq!(m.get(&CUSTOM, &BOOST_GUID), Some(1), "the user's value is kept");
        assert_eq!(m.writes, writes, "nothing written");
        assert!(!has_record(&b, BOOST), "Warden no longer manages it");
    }

    #[test]
    fn pagefile_revert_keeps_a_later_change() {
        let custom = vec![r"C:\pagefile.sys 1024 1024".to_string()];
        let mut c = Cell { v: Some(custom), ..Default::default() };
        let mut b = Backup::default();
        pagefile_apply(&mut c, &mut b, true, no_save).unwrap();
        let later = vec![r"D:\pagefile.sys 0 0".to_string()];
        c.v = Some(later.clone());
        let e = pagefile_revert(&mut c, &mut b, no_save).unwrap_err();
        assert!(e.contains("after Warden's change"), "{e}");
        assert_eq!(c.v, Some(later));
        assert!(pagefile_record(&b).is_none());
    }

    /// 0.8: Wi-Fi power saving, plugged-in value only, exact restore.
    #[test]
    fn wifi_power_apply_and_exact_revert() {
        let mut m = Mock::plan(CUSTOM, 2, 100, 33);
        m.values.insert((guid_to_string(&CUSTOM), WIFI_PSM_GUID.data1), 2);
        let mut b = Backup::default();
        assert_eq!(status(&mut m, WIFI_POWER), crate::tweaks::Status::NotApplied);
        let (o, n) = apply(&mut m, &mut b, WIFI_POWER, no_save).unwrap().unwrap();
        assert_eq!(o, "Wi-Fi power saving mode (plugged in): Medium Power Saving");
        assert_eq!(n, "Wi-Fi power saving mode (plugged in): Maximum Performance");
        assert_eq!(m.get(&CUSTOM, &WIFI_PSM_GUID), Some(0));
        assert_eq!(status(&mut m, WIFI_POWER), crate::tweaks::Status::Applied);
        revert(&mut m, &mut b, WIFI_POWER, no_save).unwrap();
        assert_eq!(m.get(&CUSTOM, &WIFI_PSM_GUID), Some(2), "the earlier level exactly");
        assert!(record_of(&b, WIFI_POWER).is_none());
        // Already Maximum Performance: nothing to do.
        m.values.insert((guid_to_string(&CUSTOM), WIFI_PSM_GUID.data1), 0);
        assert_eq!(apply(&mut m, &mut b, WIFI_POWER, no_save).unwrap(), None);
    }

    #[test]
    fn tampered_pagefile_record_is_never_written() {
        let mut c = Cell { v: Some(vec![PAGEFILE_DEFAULT.to_string()]), ..Default::default() };
        let mut b = Backup::default();
        for bad in [r"C:\Windows\System32\evil.dll", r"C:\pagefile.sys 1 2 3", r"C:\..\x\pagefile.sys", "anything"] {
            let rec = PagefileRecord { original: Some(vec![bad.to_string()]), written: vec![PAGEFILE_DEFAULT.into()] };
            b.extras.insert(extra_key(PAGEFILE), serde_json::to_string(&rec).unwrap());
            b.tweaks.entry(PAGEFILE.to_string()).or_default();
            let e = pagefile_revert(&mut c, &mut b, no_save).unwrap_err();
            assert!(e.contains("may have been edited"), "{bad}: {e}");
            assert_eq!(c.v, Some(vec![PAGEFILE_DEFAULT.to_string()]), "{bad}: nothing written");
        }
    }
}

#[cfg(test)]
mod network_tests {
    use super::*;
    use crate::tweaks::Status;

    fn no_save(_: &Backup) -> Result<(), String> {
        Ok(())
    }

    fn tpl(name: &str, a: &str, c: &str, e: &str) -> TcpTemplate {
        TcpTemplate { name: name.into(), autotuning: a.into(), congestion: c.into(), ecn: e.into() }
    }

    fn defaults() -> Vec<TcpTemplate> {
        vec![tpl("Internet", "Normal", "CUBIC", "Disabled"), tpl("InternetCustom", "Normal", "CUBIC", "Disabled")]
    }

    /// netsh in memory: global settings apply to every template, like Windows.
    #[derive(Default)]
    struct FakeTcp {
        t: Vec<TcpTemplate>,
        fail_set: Option<String>,
        ignore: bool,
        log: Vec<Vec<String>>,
    }

    impl TcpIo for FakeTcp {
        fn read(&mut self) -> Result<Vec<TcpTemplate>, String> {
            if self.t.is_empty() {
                return Err("unreadable".into());
            }
            Ok(self.t.clone())
        }
        fn set(&mut self, field: &TcpField, value: &str) -> Result<(), String> {
            let args = tcp_args(field, value)?;
            if self.fail_set.as_deref() == Some(value) {
                return Err("netsh failed".into());
            }
            self.log.push(args);
            if self.ignore {
                return Ok(());
            }
            for x in &mut self.t {
                match field {
                    TcpField::AutoTuning => x.autotuning = value.into(),
                    TcpField::Ecn => x.ecn = value.into(),
                    TcpField::Congestion(n) if x.name.eq_ignore_ascii_case(n) => x.congestion = value.into(),
                    TcpField::Congestion(_) => {}
                }
            }
            Ok(())
        }
    }

    fn tcp_row(n: &str, a: serde_json::Value, c: serde_json::Value, e: serde_json::Value) -> crate::wmi::Row {
        let mut r = crate::wmi::Row::new();
        r.insert("SettingName".into(), n.into());
        r.insert("AutoTuningLevelLocal".into(), a);
        r.insert("CongestionProvider".into(), c);
        r.insert("EcnCapability".into(), e);
        r
    }

    #[test]
    fn maps_wmi_numbers_to_get_nettcpsetting_names() {
        use serde_json::json;
        let rows = vec![
            tcp_row("InternetCustom", json!(3), json!(5), json!(0)),
            tcp_row("Internet", json!(2), json!(6), json!(1)),
            // skipped like an empty field in the old read: no name, a null value
            tcp_row("", json!(3), json!(5), json!(0)),
            tcp_row("Datacenter", json!(null), json!(5), json!(0)),
        ];
        assert_eq!(
            tcp_from_rows(&rows).unwrap(),
            vec![
                tpl("InternetCustom", "Normal", "CUBIC", "Disabled"),
                tpl("Internet", "Restricted", "BBR2", "Enabled")
            ]
        );
        let all: Vec<_> = (0..5).map(|n| tcp_from_rows(&[tcp_row("I", json!(n), json!(n), json!(n % 2))])).collect();
        let names: Vec<_> = all.iter().map(|t| t.as_ref().unwrap()[0].autotuning.clone()).collect();
        assert_eq!(names, ["Disabled", "HighlyRestricted", "Restricted", "Normal", "Experimental"]);
        let c: Vec<_> = (0..7)
            .map(|n| tcp_from_rows(&[tcp_row("I", json!(3), json!(n), json!(0))]).unwrap()[0].congestion.clone())
            .collect();
        assert_eq!(c, ["Default", "NewReno", "CTCP", "DCTCP", "LEDBAT", "CUBIC", "BBR2"]);
    }

    #[test]
    fn unknown_wmi_numbers_are_an_error_not_a_guess() {
        use serde_json::json;
        assert!(tcp_from_rows(&[tcp_row("Internet", json!(5), json!(5), json!(0))]).is_err());
        assert!(tcp_from_rows(&[tcp_row("Internet", json!(3), json!(7), json!(0))]).is_err());
        assert!(tcp_from_rows(&[tcp_row("Internet", json!(3), json!(5), json!(2))]).is_err());
        assert!(tcp_from_rows(&[tcp_row("Internet", json!(-1), json!(5), json!(0))]).is_err());
        assert!(tcp_from_rows(&[tcp_row("Internet", json!("Normal"), json!(5), json!(0))]).is_err());
        assert!(tcp_from_rows(&[]).unwrap().is_empty());
    }

    #[test]
    fn detects_only_non_default_values() {
        assert_eq!(tcp_plan(&defaults()), Ok(vec![]));
        let mut d = defaults();
        d[1].congestion = "Default".into();
        assert_eq!(tcp_plan(&d), Ok(vec![]), "\"Default\" is the default");
        d[0].ecn = "Default".into();
        assert_eq!(tcp_plan(&d), Ok(vec![]), "an ECN \"Default\" is never flagged");
        let t =
            vec![tpl("Internet", "Disabled", "BBR2", "Enabled"), tpl("InternetCustom", "Disabled", "CTCP", "Enabled")];
        let p = tcp_plan(&t).unwrap();
        let fields: Vec<&TcpField> = p.iter().map(|c| &c.field).collect();
        assert_eq!(
            fields,
            [
                &TcpField::AutoTuning,
                &TcpField::Ecn,
                &TcpField::Congestion("Internet".into()),
                &TcpField::Congestion("InternetCustom".into())
            ]
        );
        assert_eq!((p[0].original.as_str(), p[0].written.as_str()), ("Disabled", "Normal"));
        assert_eq!((p[2].original.as_str(), p[2].written.as_str()), ("BBR2", "CUBIC"));
        // A value Warden couldn't put back: nothing is changed.
        let t = vec![tpl("Internet", "Normal", "LEDBAT", "Disabled")];
        assert!(tcp_plan(&t).unwrap_err().contains("LEDBAT"));
        assert!(tcp_plan(&[]).is_err());
    }

    #[test]
    fn status_follows_the_values() {
        let mut io = FakeTcp { t: defaults(), ..Default::default() };
        assert_eq!(tcp_status(&mut io), Status::Applied);
        io.t[0].congestion = "BBR2".into();
        assert_eq!(tcp_status(&mut io), Status::NotApplied);
        io.t[0].congestion = "LEDBAT".into();
        assert_eq!(tcp_status(&mut io), Status::Unsupported);
        io.t.clear();
        assert_eq!(tcp_status(&mut io), Status::Unknown);
    }

    #[test]
    fn only_fixed_values_reach_netsh() {
        assert_eq!(
            tcp_args(&TcpField::Congestion("internet".into()), "BBR2").unwrap(),
            ["interface", "tcp", "set", "supplemental", "template=internet", "congestionprovider=bbr2"]
        );
        assert_eq!(
            tcp_args(&TcpField::AutoTuning, "HighlyRestricted").unwrap(),
            ["interface", "tcp", "set", "global", "autotuninglevel=highlyrestricted"]
        );
        assert!(tcp_args(&TcpField::Ecn, "enabled & calc").is_err());
        assert!(tcp_args(&TcpField::Congestion("Datacenter".into()), "CUBIC").is_err());
        assert!(tcp_args(&TcpField::AutoTuning, "normal\" x").is_err());
    }

    #[test]
    fn apply_and_revert_restore_exactly() {
        let start = vec![
            tpl("Internet", "Restricted", "BBR2", "Enabled"),
            tpl("InternetCustom", "Restricted", "CUBIC", "Enabled"),
        ];
        let mut io = FakeTcp { t: start.clone(), ..Default::default() };
        let mut b = Backup::default();
        let (o, n) = tcp_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        assert!(o.contains("TCP auto-tuning: Restricted") && o.contains("Congestion provider (Internet): BBR2"), "{o}");
        assert!(n.contains("ECN: Disabled"), "{n}");
        assert_eq!(tcp_status(&mut io), Status::Applied);
        assert!(b.has(TCP_DEFAULTS) && tcp_record(&b).unwrap().changes.len() == 3);
        // Nothing left to change: a second apply does nothing.
        assert_eq!(tcp_apply(&mut io, &mut b, no_save).unwrap(), None);
        tcp_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.t, start, "every value exactly as before");
        assert!(tcp_record(&b).is_none() && !b.has(TCP_DEFAULTS));
        assert!(tcp_revert(&mut io, &mut b, no_save).is_err(), "nothing left to restore");
    }

    #[test]
    fn revert_keeps_a_later_change() {
        let mut io = FakeTcp { t: vec![tpl("Internet", "Disabled", "BBR2", "Disabled")], ..Default::default() };
        let mut b = Backup::default();
        tcp_apply(&mut io, &mut b, no_save).unwrap();
        io.t[0].congestion = "CTCP".into(); // changed again by another tool
        let e = tcp_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("Congestion provider (Internet) (CTCP)"), "{e}");
        assert_eq!(io.t[0].autotuning, "Disabled", "the rest is restored");
        assert_eq!(io.t[0].congestion, "CTCP", "the later choice is kept");
        assert!(tcp_record(&b).is_none());
    }

    #[test]
    fn failed_or_unverified_apply_puts_everything_back() {
        let start = vec![tpl("Internet", "Disabled", "BBR2", "Disabled")];
        let mut io = FakeTcp { t: start.clone(), fail_set: Some("CUBIC".into()), ..Default::default() };
        let mut b = Backup::default();
        let e = tcp_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("put back"), "{e}");
        assert_eq!(io.t, start);
        assert!(tcp_record(&b).is_none(), "a no-op apply leaves no backup");
        // netsh "succeeds" but Windows doesn't change: not reported as done.
        let mut io = FakeTcp { t: start.clone(), ignore: true, ..Default::default() };
        let e = tcp_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("after the change"), "{e}");
        assert!(tcp_record(&b).is_none());
    }

    #[test]
    fn tampered_tcp_record_is_never_passed_to_netsh() {
        let mut io = FakeTcp { t: defaults(), ..Default::default() };
        let mut b = Backup::default();
        let rec = TcpRecord {
            changes: vec![TcpChange {
                field: TcpField::AutoTuning,
                original: "normal & del".into(),
                written: "Normal".into(),
            }],
        };
        b.extras.insert(extra_key(TCP_DEFAULTS), serde_json::to_string(&rec).unwrap());
        let e = tcp_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("may have been edited"), "{e}");
        assert!(io.log.is_empty());
    }

    #[test]
    fn wifi_power_saving_targets_maximum_performance_on_ac() {
        assert_eq!(target(WIFI_POWER, 0, None), Ok(None));
        for level in 1..=3 {
            assert_eq!(target(WIFI_POWER, level, None), Ok(Some(0)));
        }
        assert_eq!(value_label(WIFI_POWER, 0), "Maximum Performance");
        assert_eq!(value_label(WIFI_POWER, 2), "Medium Power Saving");
        assert!(is_power_value(WIFI_POWER) && !is_processor_value(WIFI_POWER) && is_correction(WIFI_POWER));
        assert!(is_correction(TCP_DEFAULTS) && !is_power_value(TCP_DEFAULTS));
        assert_eq!(
            setting_of(WIFI_POWER).map(|(s, _)| guid_to_string(&s)).as_deref(),
            Some("19cbb8fa-5279-450e-9fac-8a3d5fedd0c1")
        );
        assert_eq!(
            setting_of(WIFI_POWER).map(|(_, g)| guid_to_string(&g)).as_deref(),
            Some("12bbebe6-58d6-4636-95bb-3217ef867c1a")
        );
    }
}

#[cfg(test)]
mod offload_tests {
    use super::*;
    use crate::hw::{NicFacts, NicProp};
    use crate::tweaks::Status;
    use std::collections::HashMap;

    const GUID: &str = "{0A1B2C3D-0000-4000-8000-00000000ABCD}";
    const TCP4: &str = "*TCPChecksumOffloadIPv4";
    const UDP4: &str = "*UDPChecksumOffloadIPv4";
    const LSO4: &str = "*LsoV2IPv4";

    fn key() -> String {
        format!(r"{}\0007", crate::hw::NET_CLASS)
    }

    fn no_save(_: &Backup) -> Result<(), String> {
        Ok(())
    }

    /// A driver's declaration of a keyword (Ndi\Params): default and choices.
    fn param(k: &str, default: Option<&str>, options: &[&str]) -> NicProp {
        let label = |v: &str| match v {
            "0" => "Disabled",
            "1" => "Tx Enabled",
            "2" => "Rx Enabled",
            _ => "Rx & Tx Enabled",
        };
        NicProp {
            keyword: k.into(),
            label: Some(format!("{} label", k.trim_start_matches('*'))),
            value: None,
            default: default.map(Into::into),
            options: options.iter().map(|o| (o.to_string(), label(o).to_string())).collect(),
        }
    }

    fn nic(props: Vec<NicProp>) -> NicFacts {
        NicFacts {
            guid: GUID.into(),
            description: "Realtek PCIe GbE Family Controller".into(),
            class_path: key(),
            props,
            ..Default::default()
        }
    }

    /// One adapter in memory: the driver's declarations and its driver key,
    /// read back the way Windows does (the key's values over the defaults).
    struct FakeNic {
        params: Vec<NicProp>,
        values: HashMap<String, RegValue>,
        present: bool,
        instance: Option<String>,
        /// Adapter ids in other driver keys (absent: the key is gone).
        other_keys: HashMap<String, String>,
        game: Option<String>,
        fail_write_of: Option<&'static str>,
        ignore_writes: bool,
        /// The next this many restarts fail.
        fail_restarts: usize,
        /// Writes of "0" to this keyword fail (putting a tweak pack's value back).
        fail_zero_write_of: Option<&'static str>,
        /// Values the driver rewrites when it next restarts.
        restart_sets: Vec<(&'static str, RegValue)>,
        restarts: usize,
        writes: usize,
        /// The adapter is turned off in Windows.
        off: bool,
        /// A failed restart leaves the adapter off.
        failure_leaves_off: bool,
    }

    impl FakeNic {
        /// TCP checksum (IPv4) off as text, large send (IPv4) off as a number,
        /// UDP checksum (IPv4) on: a typical tweak-pack leftover.
        fn typical() -> FakeNic {
            let all = ["0", "1", "2", "3"];
            let mut values = HashMap::new();
            values.insert(TCP4.to_string(), RegValue::Sz("0".into()));
            values.insert(LSO4.to_string(), RegValue::Dword(0));
            values.insert(UDP4.to_string(), RegValue::Sz("3".into()));
            FakeNic {
                params: vec![
                    param(TCP4, Some("3"), &all),
                    param(UDP4, Some("3"), &all),
                    param(LSO4, Some("1"), &["0", "1"]),
                ],
                values,
                present: true,
                instance: Some(GUID.into()),
                other_keys: HashMap::new(),
                game: None,
                fail_write_of: None,
                ignore_writes: false,
                fail_restarts: 0,
                fail_zero_write_of: None,
                restart_sets: Vec::new(),
                restarts: 0,
                writes: 0,
                off: false,
                failure_leaves_off: false,
            }
        }
        fn get(&self, k: &str) -> Option<RegValue> {
            self.values.get(k).cloned()
        }
    }

    impl OffloadIo for FakeNic {
        fn internet_adapter(&mut self) -> Result<Option<NicFacts>, String> {
            if !self.present {
                return Ok(None);
            }
            let props = self
                .params
                .iter()
                .map(|p| {
                    let mut p = p.clone();
                    p.value = self.values.get(&p.keyword).map(|v| match v {
                        RegValue::Sz(s) => s.clone(),
                        RegValue::Dword(d) => d.to_string(),
                    });
                    p
                })
                .collect();
            Ok(Some(nic(props)))
        }
        fn instance_id(&mut self, path: &str) -> Result<Option<String>, String> {
            if path == key() {
                return Ok(self.instance.clone());
            }
            Ok(self.other_keys.get(path).cloned())
        }
        fn driver_key(&mut self, guid: &str) -> Result<Option<String>, String> {
            if self.instance.as_deref() == Some(guid) {
                return Ok(Some(key()));
            }
            Ok(self.other_keys.iter().find(|(_, id)| *id == guid).map(|(k, _)| k.clone()))
        }
        fn read(&mut self, path: &str, k: &str) -> Result<Option<RegValue>, String> {
            assert_eq!(path, key(), "only the adapter's own driver key");
            Ok(self.get(k))
        }
        fn write(&mut self, path: &str, k: &str, v: &RegValue) -> Result<(), String> {
            assert_eq!(path, key(), "only the adapter's own driver key");
            assert!(STATIC_OFFLOADS.contains(&k), "only offload keywords: {k}");
            if (self.fail_write_of == Some(k) && !reads_zero(v))
                || (self.fail_zero_write_of == Some(k) && reads_zero(v))
            {
                return Err("access denied".into());
            }
            self.writes += 1;
            if !self.ignore_writes {
                self.values.insert(k.to_string(), v.clone());
            }
            Ok(())
        }
        fn turned_off(&mut self, guid: &str) -> Result<bool, String> {
            assert_eq!(guid, GUID);
            Ok(self.off)
        }
        fn bring_back(&mut self, guid: &str, restart: bool) -> Result<(), String> {
            assert_eq!(guid, GUID);
            if restart {
                self.restarts += 1;
                if self.fail_restarts > 0 {
                    self.fail_restarts -= 1;
                    return Err("the adapter didn't respond".into());
                }
            }
            self.off = false;
            Ok(())
        }
        fn restart(&mut self, guid: &str) -> Result<(), String> {
            assert_eq!(guid, GUID);
            self.restarts += 1;
            if self.off {
                return Ok(()); // like the real one: it stays off
            }
            if self.fail_restarts > 0 {
                self.fail_restarts -= 1;
                self.off = self.failure_leaves_off;
                return Err("the adapter didn't respond".into());
            }
            for (k, v) in std::mem::take(&mut self.restart_sets) {
                self.values.insert(k.to_string(), v);
            }
            Ok(())
        }
        fn game_running(&mut self) -> Option<String> {
            self.game.clone()
        }
    }

    #[test]
    fn plan_takes_only_offloads_turned_off_against_an_on_default() {
        let all = ["0", "1", "2", "3"];
        let set = |mut p: NicProp, v: &str| {
            p.value = Some(v.into());
            p
        };
        let n = nic(vec![
            set(param(TCP4, Some("3"), &all), "0"),
            set(param(LSO4, Some("1"), &["0", "1"]), " 0 "),
            // On already, or never set (the driver default applies): left alone.
            set(param(UDP4, Some("3"), &all), "3"),
            param("*IPChecksumOffloadIPv4", Some("3"), &all),
            // The driver's own default is off: nothing to put back.
            set(param("*TCPChecksumOffloadIPv6", Some("0"), &all), "0"),
            // A default the driver doesn't offer, or no default: not touched.
            set(param("*UDPChecksumOffloadIPv6", Some("3"), &["0", "1", "2"]), "0"),
            set(param("*LsoV2IPv6", None, &["0", "1"]), "0"),
            // Not an offload Warden changes.
            set(param("*RSS", Some("1"), &["0", "1"]), "0"),
        ]);
        assert_eq!(
            offload_plan(&n),
            vec![OffloadFix { keyword: TCP4, default: "3".into() }, OffloadFix { keyword: LSO4, default: "1".into() }]
        );
        // A driver that lists no choices: a default that turns it on still counts,
        // anything else doesn't.
        let n = nic(vec![set(param(TCP4, Some("3"), &[]), "0"), set(param(LSO4, Some("9"), &[]), "0")]);
        assert_eq!(offload_plan(&n), vec![OffloadFix { keyword: TCP4, default: "3".into() }]);
    }

    #[test]
    fn changes_keep_each_value_and_its_registry_type() {
        let plan =
            vec![OffloadFix { keyword: TCP4, default: "3".into() }, OffloadFix { keyword: LSO4, default: "1".into() }];
        let c = offload_changes(&plan, &[Some(RegValue::Sz("0".into())), Some(RegValue::Dword(0))]).unwrap();
        assert_eq!(
            c,
            vec![
                OffloadChange {
                    keyword: TCP4.into(),
                    original: RegValue::Sz("0".into()),
                    written: RegValue::Sz("3".into())
                },
                OffloadChange { keyword: LSO4.into(), original: RegValue::Dword(0), written: RegValue::Dword(1) },
            ]
        );
        // Changed between the two reads, or gone: nothing.
        assert!(offload_changes(&plan, &[Some(RegValue::Sz("3".into())), Some(RegValue::Dword(0))]).is_err());
        assert!(offload_changes(&plan, &[None, Some(RegValue::Dword(0))]).is_err());
        assert!(offload_changes(&plan, &[Some(RegValue::Dword(0))]).is_err());
    }

    fn good_record() -> OffloadRecord {
        OffloadRecord {
            guid: GUID.into(),
            class_path: key(),
            adapter: "x".into(),
            changes: vec![
                OffloadChange {
                    keyword: TCP4.into(),
                    original: RegValue::Sz("0".into()),
                    written: RegValue::Sz("3".into()),
                },
                OffloadChange { keyword: LSO4.into(), original: RegValue::Dword(0), written: RegValue::Dword(1) },
            ],
        }
    }

    #[test]
    fn only_records_warden_could_have_made_are_restored() {
        assert_eq!(offload_record_ok(&good_record()), Ok(()));
        let bad: &[fn(&mut OffloadRecord)] = &[
            |r| r.class_path = format!(r"{}\0007\Ndi", crate::hw::NET_CLASS),
            |r| r.class_path = r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters".into(),
            |r| r.class_path = format!(r"{}\00x7", crate::hw::NET_CLASS),
            |r| r.guid = "{x'; calc; '}".into(),
            |r| r.changes.clear(),
            |r| r.changes[0].keyword = "*RSS".into(),
            |r| r.changes[0].original = RegValue::Sz("1".into()),
            |r| r.changes[0].original = RegValue::Sz("0 & del".into()),
            |r| r.changes[0].written = RegValue::Sz("0".into()),
            |r| r.changes[0].written = RegValue::Sz("9".into()),
            |r| r.changes[1].written = RegValue::Sz("1".into()),
        ];
        for (i, edit) in bad.iter().enumerate() {
            let mut r = good_record();
            edit(&mut r);
            assert!(offload_record_ok(&r).is_err(), "edit {i} accepted: {r:?}");
        }
    }

    #[test]
    fn apply_sets_the_driver_defaults_and_revert_restores_exactly() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        let mut b = Backup::default();
        assert_eq!(offloads_status(&mut io, &b), Status::NotApplied);
        let done = offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        assert_eq!(
            done.original,
            "Realtek PCIe GbE Family Controller: TCPChecksumOffloadIPv4 label: Disabled; LsoV2IPv4 label: Disabled"
        );
        assert_eq!(
            done.new_value,
            "Realtek PCIe GbE Family Controller: TCPChecksumOffloadIPv4 label: Rx & Tx Enabled; LsoV2IPv4 label: Tx \
             Enabled"
        );
        // The driver's own defaults, in the type each value had; nothing else touched.
        assert_eq!(io.get(TCP4), Some(RegValue::Sz("3".into())));
        assert_eq!(io.get(LSO4), Some(RegValue::Dword(1)));
        assert_eq!(io.get(UDP4), Some(RegValue::Sz("3".into())));
        assert_eq!(io.restarts, 1, "the adapter restarts so the driver reads them");
        assert!(b.has(OFFLOADS));
        let rec = offload_record(&b).unwrap();
        assert_eq!((rec.guid.as_str(), rec.class_path.as_str()), (GUID, key().as_str()));
        assert_eq!(rec.changes, good_record().changes, "exact originals and the values written");
        assert_eq!(offloads_status(&mut io, &b), Status::Applied);

        // Nothing left to change: no write, no restart.
        assert_eq!(offloads_apply(&mut io, &mut b, no_save).unwrap(), None);
        assert_eq!((io.writes, io.restarts), (2, 1));

        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start, "every value exactly as before, types included");
        assert_eq!(io.restarts, 2);
        assert!(offload_record(&b).is_none() && !b.has(OFFLOADS));
        assert_eq!(offloads_status(&mut io, &b), Status::NotApplied);
        assert!(offloads_revert(&mut io, &mut b, no_save).is_err(), "nothing left to restore");
    }

    #[test]
    fn nothing_changes_while_a_game_runs() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        io.game = Some("game.exe".into());
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("game.exe") && e.contains("close the game first") && e.contains("few seconds"), "{e}");
        assert_eq!((io.writes, io.restarts), (0, 0));
        assert!(offload_record(&b).is_none());
        // Undo waits too: the values and the backup stay.
        io.game = None;
        offloads_apply(&mut io, &mut b, no_save).unwrap();
        io.game = Some("A full-screen game or program".into());
        let applied = io.values.clone();
        assert!(offloads_revert(&mut io, &mut b, no_save).unwrap_err().contains("A full-screen game or program"));
        assert_eq!(io.values, applied);
        assert!(offload_record(&b).is_some());
        io.game = None;
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start);
    }

    #[test]
    fn failed_or_unverified_writes_put_everything_back() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        io.fail_write_of = Some(LSO4);
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("access denied") && e.contains("put back"), "{e}");
        assert_eq!(io.values, start, "the first value written is put back");
        assert_eq!(io.restarts, 0, "nothing for the driver to read");
        assert!(offload_record(&b).is_none() && !b.has(OFFLOADS));
        // Writes that report success but change nothing: not reported as done.
        let mut io = FakeNic::typical();
        io.ignore_writes = true;
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("after the change"), "{e}");
        assert!(offload_record(&b).is_none() && io.restarts == 0);
    }

    #[test]
    fn the_backup_is_saved_before_any_write() {
        let mut io = FakeNic::typical();
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, |_| Err("disk full".into())).unwrap_err();
        assert_eq!(e, "disk full");
        assert_eq!((io.writes, io.restarts), (0, 0));
    }

    #[test]
    fn revert_keeps_a_value_changed_after_warden() {
        let mut io = FakeNic::typical();
        let mut b = Backup::default();
        offloads_apply(&mut io, &mut b, no_save).unwrap();
        io.values.insert(TCP4.into(), RegValue::Sz("1".into())); // the user picked Tx only
        let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("left them as they are") && e.contains(TCP4), "{e}");
        assert_eq!(io.get(TCP4), Some(RegValue::Sz("1".into())), "the later choice is kept");
        assert_eq!(io.get(LSO4), Some(RegValue::Dword(0)), "the rest is restored");
        assert!(offload_record(&b).is_none());
    }

    #[test]
    fn a_removed_or_replaced_adapter_has_nothing_to_restore() {
        for instance in [None, Some("{0A1B2C3D-0000-4000-8000-000000000001}".to_string())] {
            let mut io = FakeNic::typical();
            let mut b = Backup::default();
            offloads_apply(&mut io, &mut b, no_save).unwrap();
            io.instance = instance.clone();
            let writes = io.writes;
            let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
            assert!(e.contains("no longer on this PC"), "{e}");
            assert_eq!(io.writes, writes, "{instance:?}: another adapter's key is never written");
            assert!(offload_record(&b).is_none());
        }
    }

    /// Windows gave the adapter's driver key another number since: the undo
    /// follows the adapter, also when another one has the old number now.
    #[test]
    fn an_offload_undo_follows_its_adapter_to_another_number() {
        for old_key_owner in [None, Some("{0A1B2C3D-0000-4000-8000-000000000002}".to_string())] {
            let mut io = FakeNic::typical();
            let mut b = Backup::default();
            offloads_apply(&mut io, &mut b, no_save).unwrap();
            let mut rec = offload_record(&b).unwrap();
            rec.class_path = format!(r"{}\0003", crate::hw::NET_CLASS);
            if let Some(id) = old_key_owner {
                io.other_keys.insert(rec.class_path.clone(), id);
            }
            b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&rec).unwrap());
            offloads_revert(&mut io, &mut b, no_save).unwrap();
            assert_eq!((io.get(TCP4), io.get(LSO4)), (Some(RegValue::Sz("0".into())), Some(RegValue::Dword(0))));
            assert!(offload_record(&b).is_none());
        }
    }

    #[test]
    fn an_edited_backup_is_never_written() {
        let mut io = FakeNic::typical();
        let mut b = Backup::default();
        let mut rec = good_record();
        rec.changes[0].original = RegValue::Sz("2".into());
        b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&rec).unwrap());
        b.tweaks.entry(OFFLOADS.to_string()).or_default();
        let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("may have been edited"), "{e}");
        assert_eq!((io.writes, io.restarts), (0, 0));
    }

    #[test]
    fn a_failed_adapter_restart_puts_the_previous_values_back() {
        // Fails once (the second restart, with the old values, works) or twice.
        for failures in [1, 2] {
            let mut io = FakeNic::typical();
            let start = io.values.clone();
            io.fail_restarts = failures;
            let mut b = Backup::default();
            let mut saved = Vec::new();
            let e = offloads_apply(&mut io, &mut b, |b| {
                saved.push(offload_record(b));
                Ok(())
            })
            .unwrap_err();
            assert!(e.contains("didn't restart") && e.contains("put the previous values back"), "{e}");
            assert!(e.contains("the adapter didn't respond"), "the reason is shown: {e}");
            if failures == 1 {
                assert!(e.contains("Nothing was changed"), "{e}");
            } else {
                assert!(e.contains("also failed") && e.contains("restart the PC"), "{e}");
            }
            assert_eq!(io.values, start, "every value back exactly, types included");
            assert_eq!(io.restarts, 2, "restarted again with the previous values");
            assert!(offload_record(&b).is_none() && !b.has(OFFLOADS), "nothing changed, nothing to revert");
            assert_eq!(saved.len(), 2, "saved before the first write, then without the record");
            assert!(saved[0].is_some() && saved[1].is_none());
            // Once the adapter restarts, the correction works.
            offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
            assert!(offload_record(&b).is_some());
        }
    }

    /// The restart turned the adapter off and never turned it on again: it's
    /// on again before Warden says that nothing was changed.
    #[test]
    fn an_adapter_a_failed_restart_left_off_is_turned_on_again() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        (io.fail_restarts, io.failure_leaves_off) = (1, true);
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(!io.off, "the PC is online again");
        assert_eq!(io.values, start);
        // It can't be turned on: the message says so and never "nothing changed".
        (io.fail_restarts, io.failure_leaves_off) = (2, true);
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(io.off && !e.contains("Nothing was changed") && e.contains("turn the network adapter on"), "{e}");
        // Even when the values can't be put back.
        io.off = false;
        (io.fail_restarts, io.fail_zero_write_of) = (1, Some(LSO4));
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(!io.off && e.contains("kept its backup") && !e.contains("turned off"), "{e}");
        // The same for Revert.
        io.fail_zero_write_of = None;
        io.fail_restarts = 1;
        let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(!io.off && e.contains("Nothing was changed"), "{e}");
        (io.fail_restarts, io.fail_write_of) = (1, Some(LSO4));
        offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(!io.off);
    }

    #[test]
    fn an_adapter_the_user_turned_off_stays_off() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        let mut b = Backup::default();
        offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        io.off = true;
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert!(io.off, "Revert restores the values, never the adapter's state");
        assert_eq!(io.values, start);
    }

    #[test]
    fn values_the_restart_doesnt_keep_are_put_back() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        io.restart_sets = vec![(TCP4, RegValue::Sz("0".into()))];
        let mut b = Backup::default();
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("after the adapter restarted") && e.contains("put the previous values back"), "{e}");
        assert_eq!(io.values, start);
        assert_eq!(io.restarts, 2);
        assert!(offload_record(&b).is_none());
    }

    #[test]
    fn a_failed_put_back_after_a_failed_restart_keeps_the_record() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        io.fail_restarts = 1;
        io.fail_zero_write_of = Some(LSO4);
        let mut b = Backup::default();
        let mut saved = Vec::new();
        let e = offloads_apply(&mut io, &mut b, |b| {
            saved.push(offload_record(b));
            Ok(())
        })
        .unwrap_err();
        assert!(e.contains("also failed") && e.contains("kept its backup") && e.contains("Revert"), "{e}");
        assert_eq!(io.get(TCP4), Some(RegValue::Sz("0".into())), "what could be put back was");
        assert_eq!(io.get(LSO4), Some(RegValue::Dword(1)));
        assert_eq!(io.restarts, 1, "no restart into a half-restored state");
        assert_eq!(offload_record(&b).unwrap().changes, good_record().changes, "the record stays");
        assert!(b.has(OFFLOADS));
        assert_eq!(saved.len(), 1, "the record saved before the first write is never dropped");
        assert_eq!(saved[0].as_ref().unwrap().changes, good_record().changes);
        // Revert finishes the job.
        io.fail_zero_write_of = None;
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start);
        assert!(offload_record(&b).is_none());
    }

    #[test]
    fn a_rolled_back_reapply_keeps_the_earlier_record() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        let mut b = Backup::default();
        offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        let first = offload_record(&b).unwrap();
        io.values.insert(LSO4.into(), RegValue::Dword(0)); // a tweak pack ran again
        io.fail_restarts = 1;
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("put the previous values back"), "{e}");
        assert_eq!(io.get(LSO4), Some(RegValue::Dword(0)));
        assert_eq!(io.get(TCP4), Some(RegValue::Sz("3".into())), "the earlier change is untouched");
        assert_eq!(offload_record(&b).unwrap(), first, "the earlier record, as it was");
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start);
    }

    #[test]
    fn a_failed_restart_during_revert_keeps_warden_values_and_the_record() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        let mut b = Backup::default();
        offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        let applied = io.values.clone();
        let rec = offload_record(&b).unwrap();
        for failures in [1, 2] {
            io.fail_restarts = failures;
            let restarts = io.restarts;
            let mut saved = 0;
            let e = offloads_revert(&mut io, &mut b, |_| {
                saved += 1;
                Ok(())
            })
            .unwrap_err();
            assert!(e.contains("didn't restart") && e.contains("kept its backup") && e.contains("Revert can"), "{e}");
            if failures == 2 {
                assert!(e.contains("restart the PC"), "{e}");
            }
            assert_eq!(io.values, applied, "Warden's values, exactly as the record says");
            assert_eq!(io.restarts, restarts + 2);
            assert_eq!(offload_record(&b).unwrap(), rec, "the record stays");
            assert_eq!(saved, 0, "the backup file still has it");
        }
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start);
        assert!(offload_record(&b).is_none());
    }

    #[test]
    fn a_failed_put_back_during_revert_keeps_the_record_and_revert_retries() {
        let mut io = FakeNic::typical();
        let start = io.values.clone();
        let mut b = Backup::default();
        offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
        io.fail_restarts = 1;
        io.fail_write_of = Some(LSO4); // Warden's value can't go back
        let restarts = io.restarts;
        let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("also failed") && e.contains("kept its backup"), "{e}");
        assert_eq!(io.restarts, restarts + 1, "no restart into a half-restored state");
        assert_eq!(io.get(TCP4), Some(RegValue::Sz("3".into())));
        assert_eq!(io.get(LSO4), Some(RegValue::Dword(0)));
        assert!(offload_record(&b).is_some());
        io.fail_write_of = None;
        offloads_revert(&mut io, &mut b, no_save).unwrap();
        assert_eq!(io.values, start);
        assert!(offload_record(&b).is_none());
    }

    #[test]
    fn status_and_ownership_follow_the_adapter() {
        let mut io = FakeNic::typical();
        let mut b = Backup::default();
        io.present = false;
        assert_eq!(offloads_status(&mut io, &b), Status::Unsupported, "no wired internet adapter");
        assert_eq!(offloads_apply(&mut io, &mut b, no_save).unwrap(), None);
        io.present = true;
        offloads_apply(&mut io, &mut b, no_save).unwrap();
        // While the adapter restarts it can't be seen: judged from its driver key.
        io.present = false;
        assert_eq!(offloads_status(&mut io, &b), Status::Applied);
        io.values.insert(LSO4.into(), RegValue::Dword(0));
        assert_eq!(offloads_status(&mut io, &b), Status::NotApplied);
        // Turned off again and applied again: the first originals are kept.
        io.present = true;
        offloads_apply(&mut io, &mut b, no_save).unwrap();
        assert_eq!(offload_record(&b).unwrap().changes, good_record().changes);
        // A record for another adapter whose key is still its own: refused
        // until it's reverted, and that key is never touched.
        let mut other = good_record();
        other.guid = "{0A1B2C3D-0000-4000-8000-000000000002}".into();
        other.class_path = format!(r"{}\0003", crate::hw::NET_CLASS);
        other.adapter = "Intel(R) Ethernet Controller I226-V".into();
        io.other_keys.insert(other.class_path.clone(), other.guid.clone());
        b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&other).unwrap());
        io.values.insert(TCP4.into(), RegValue::Sz("0".into()));
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        assert!(e.contains("another adapter") && e.contains("I226-V"), "{e}");
        assert_eq!(offload_record(&b).unwrap(), other, "kept");
    }

    #[test]
    fn applying_again_after_a_driver_reinstall_uses_the_new_key() {
        // Same adapter id, but Warden's record names its old driver key.
        let mut old = good_record();
        old.class_path = format!(r"{}\0003", crate::hw::NET_CLASS);
        old.adapter = "Realtek PCIe GbE Family Controller".into();
        let another = "{0A1B2C3D-0000-4000-8000-000000000002}".to_string();
        // The old key is gone, or now belongs to another adapter: the record
        // goes along to the new key.
        for old_key_owner in [None, Some(another.clone())] {
            let mut io = FakeNic::typical();
            if let Some(id) = &old_key_owner {
                io.other_keys.insert(old.class_path.clone(), id.clone());
            }
            let mut b = Backup::default();
            b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&old).unwrap());
            b.tweaks.entry(OFFLOADS.to_string()).or_default();
            offloads_apply(&mut io, &mut b, no_save).unwrap().unwrap();
            let rec = offload_record(&b).unwrap();
            assert_eq!((rec.guid.as_str(), rec.class_path.clone()), (GUID, key()), "{old_key_owner:?}");
            assert_eq!(rec.changes, good_record().changes, "this key's own originals");
            assert_eq!(io.restarts, 1);
        }
        // The old key still belongs to this adapter: not stale, refused.
        let mut io = FakeNic::typical();
        io.other_keys.insert(old.class_path.clone(), GUID.into());
        let mut b = Backup::default();
        b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&old).unwrap());
        assert!(offloads_apply(&mut io, &mut b, no_save).unwrap_err().contains("Revert that first"));
        assert_eq!((io.writes, io.restarts), (0, 0));
        // An edited record is never dropped.
        let mut edited = old.clone();
        edited.changes[0].original = RegValue::Sz("2".into());
        let mut io = FakeNic::typical();
        let mut b = Backup::default();
        b.extras.insert(extra_key(OFFLOADS), serde_json::to_string(&edited).unwrap());
        assert!(offloads_apply(&mut io, &mut b, no_save).unwrap_err().contains("Revert that first"));
        assert_eq!(offload_record(&b).unwrap(), edited);
        assert_eq!((io.writes, io.restarts), (0, 0));
    }

    #[test]
    fn only_an_adapter_id_reaches_powershell() {
        let s = restart_script(GUID).unwrap();
        assert!(s.contains(&format!("'{GUID}'")) && s.contains("Restart-NetAdapter"), "{s}");
        assert!(s.contains("if (-not (Test-Off $a))"), "a disabled adapter is left alone");
        assert!(!s.contains("Enable-NetAdapter"), "a disabled adapter is never turned on");
        let check = turned_off_script(GUID).unwrap();
        assert!(!check.contains("Restart-") && !check.contains("Enable-"), "only reads: {check}");
        assert!(bring_back_script(GUID, true).unwrap().contains("Restart-NetAdapter"));
        let on = bring_back_script(GUID, false).unwrap();
        assert!(on.contains("Enable-NetAdapter") && !on.contains("Restart-NetAdapter"), "{on}");
        for bad in ["{x'; Restart-Computer; '}", "Ethernet", "", "0A1B2C3D-0000-4000-8000-00000000ABCD"] {
            assert!(restart_script(bad).is_err() && turned_off_script(bad).is_err(), "{bad}");
            assert!(bring_back_script(bad, true).is_err() && bring_back_script(bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn game_detection_rules() {
        use crate::util::game_from;
        assert_eq!(game_from(true), Some("A full-screen game or program".into()));
        assert_eq!(game_from(false), None, "nothing but the full-screen state is read");
    }

    #[test]
    fn catalogue_entry() {
        assert!(is_correction(OFFLOADS) && !is_power_value(OFFLOADS));
        let t = crate::tweaks::all().into_iter().find(|t| t.id == OFFLOADS).unwrap();
        assert!(t.needs_admin && !t.needs_reboot && t.category == crate::tweaks::Category::Network);
        assert!(t.description.contains("few seconds") && t.description.contains("close any game first"));
        assert!(crate::tweaks::drops_connection(OFFLOADS) && !crate::tweaks::drops_connection(TCP_DEFAULTS));
        assert!(crate::tweaks::LINK_DROP_NOTE.contains("Close any game first"));
        assert!(!crate::tweaks::per_user(OFFLOADS) && !crate::tweaks::touches_user_hive(OFFLOADS));
    }

    /// Windows Sandbox only (tests/sandbox/offloads.ps1): the real apply and
    /// revert, through `tweaks::apply` and `tweaks::revert` as the window and
    /// the administrator helper run them, on the Sandbox's own network adapter,
    /// after the script turned some offloads off. Never on a real PC: it
    /// changes and restarts a network adapter.
    #[test]
    #[ignore = "changes and restarts a network adapter; run in Windows Sandbox (tests/sandbox/offloads.ps1)"]
    fn e2e_offloads_in_sandbox() {
        let sandbox = std::env::var("USERNAME").is_ok_and(|u| u == "WDAGUtilityAccount")
            && std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir()
            && std::env::var("WARDEN_SBX_OFFLOADS").is_ok_and(|v| v == "1");
        assert!(sandbox, "refused: this is not the Windows Sandbox offloads run, nothing was changed");
        let _d = crate::util::scratch_data_dir("offloads-e2e");
        let mut io = WinOffloads;
        let nic = io.internet_adapter().unwrap().expect("a wired adapter carries the internet connection");
        println!("ADAPTER {} {} {}", nic.description, nic.guid, nic.class_path);
        let read_all = |io: &mut WinOffloads| -> Vec<Option<RegValue>> {
            STATIC_OFFLOADS.iter().map(|k| io.read(&nic.class_path, k).unwrap()).collect()
        };
        let before = read_all(&mut io);
        let plan = offload_plan(&nic);
        for (k, v) in STATIC_OFFLOADS.iter().zip(&before) {
            let p = nic.prop(k);
            println!(
                "BEFORE {k} = {} (driver default {:?}){}",
                crate::backup::describe_value(v.as_ref()),
                p.and_then(|p| p.default.clone()),
                if plan.iter().any(|f| f.keyword == *k) { " [in plan]" } else { "" }
            );
        }
        assert!(!plan.is_empty(), "the script turned some offloads off first");
        assert_eq!(crate::tweaks::status(OFFLOADS), Status::NotApplied);

        let r = crate::tweaks::apply(OFFLOADS);
        println!("APPLY {r:?}");
        assert!(r.is_ok(), "{r:?}");
        let after = read_all(&mut io);
        for ((k, b), a) in STATIC_OFFLOADS.iter().zip(&before).zip(&after) {
            println!("APPLIED {k} = {}", crate::backup::describe_value(a.as_ref()));
            match plan.iter().find(|f| f.keyword == *k) {
                Some(f) => assert_eq!(a.clone(), Some(reg_like(b.as_ref().unwrap(), &f.default).unwrap()), "{k}"),
                None => assert_eq!(a, b, "{k} untouched"),
            }
        }
        assert_eq!(crate::tweaks::status(OFFLOADS), Status::Applied);
        assert!(crate::tweaks::has_backup(OFFLOADS));
        // Let the script check the adapter on its own before the revert.
        if let Ok(dir) = std::env::var("WARDEN_SBX_SYNC") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::write(dir.join("applied.txt"), "applied").unwrap();
            let go = dir.join("continue.txt");
            let start = std::time::Instant::now();
            while !go.exists() {
                assert!(start.elapsed().as_secs() < 300, "the script never said to continue");
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
        }

        let r = crate::tweaks::revert(OFFLOADS);
        println!("REVERT {r:?}");
        assert!(r.is_ok(), "{r:?}");
        let end = read_all(&mut io);
        for (k, e) in STATIC_OFFLOADS.iter().zip(&end) {
            println!("REVERTED {k} = {}", crate::backup::describe_value(e.as_ref()));
        }
        assert_eq!(end, before, "every value and its registry type exactly as before");
        assert!(!crate::tweaks::has_backup(OFFLOADS));
        println!("E2E OFFLOADS PASS");
    }

    /// The real adapter and driver key, but the next `fail` restarts report
    /// an error without restarting (a test-only stand-in for a driver that
    /// doesn't come back).
    struct FailingRestart {
        fail: usize,
        /// The failed restart really turns the adapter off first.
        leave_off: bool,
    }

    impl OffloadIo for FailingRestart {
        fn internet_adapter(&mut self) -> Result<Option<NicFacts>, String> {
            WinOffloads.internet_adapter()
        }
        fn instance_id(&mut self, class_path: &str) -> Result<Option<String>, String> {
            WinOffloads.instance_id(class_path)
        }
        fn driver_key(&mut self, guid: &str) -> Result<Option<String>, String> {
            WinOffloads.driver_key(guid)
        }
        fn read(&mut self, class_path: &str, keyword: &str) -> Result<Option<RegValue>, String> {
            WinOffloads.read(class_path, keyword)
        }
        fn write(&mut self, class_path: &str, keyword: &str, value: &RegValue) -> Result<(), String> {
            WinOffloads.write(class_path, keyword, value)
        }
        fn turned_off(&mut self, guid: &str) -> Result<bool, String> {
            WinOffloads.turned_off(guid)
        }
        fn restart(&mut self, guid: &str) -> Result<(), String> {
            if self.fail > 0 {
                self.fail -= 1;
                if self.leave_off {
                    let off = adapter_script(
                        guid,
                        "Disable-NetAdapter -InputObject (Get-One) -Confirm:$false -ErrorAction Stop",
                    )?;
                    crate::util::powershell_timeout(&off, std::time::Duration::from_secs(90))?;
                    assert!(WinOffloads.turned_off(guid)?, "the adapter is really off now");
                    println!("ADAPTER LEFT OFF");
                }
                return Err("forced test failure".into());
            }
            WinOffloads.restart(guid)
        }
        fn bring_back(&mut self, guid: &str, restart: bool) -> Result<(), String> {
            WinOffloads.bring_back(guid, restart)
        }
        fn game_running(&mut self) -> Option<String> {
            None
        }
    }

    /// Windows Sandbox only (tests/sandbox/offloads.ps1, after the round
    /// trip): the adapter restart fails once during apply, then once during
    /// revert. Each time the real driver key must end exactly as it was before
    /// that step, with the record dropped (apply) or kept (revert).
    #[test]
    #[ignore = "changes and restarts a network adapter; run in Windows Sandbox (tests/sandbox/offloads.ps1)"]
    fn e2e_offloads_restart_failure_in_sandbox() {
        let sandbox = std::env::var("USERNAME").is_ok_and(|u| u == "WDAGUtilityAccount")
            && std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir()
            && std::env::var("WARDEN_SBX_OFFLOADS").is_ok_and(|v| v == "1");
        assert!(sandbox, "refused: this is not the Windows Sandbox offloads run, nothing was changed");
        let nic = WinOffloads.internet_adapter().unwrap().expect("a wired adapter carries the internet connection");
        let read_all = || -> Vec<Option<RegValue>> {
            STATIC_OFFLOADS.iter().map(|k| WinOffloads.read(&nic.class_path, k).unwrap()).collect()
        };
        let before = read_all();
        assert!(!offload_plan(&nic).is_empty(), "the script turned some offloads off first");
        // A backup in memory only: nothing reaches a backup file.
        let mut b = Backup::default();

        let e = offloads_apply(&mut FailingRestart { fail: 1, leave_off: false }, &mut b, no_save).unwrap_err();
        println!("RBAPPLY {e}");
        assert!(e.contains("forced test failure") && e.contains("put the previous values back"), "{e}");
        assert!(e.contains("Nothing was changed"), "the second, real restart worked: {e}");
        assert_eq!(read_all(), before, "apply rolled back: every value and type as before");
        assert!(offload_record(&b).is_none(), "no record left");

        offloads_apply(&mut WinOffloads, &mut b, no_save).unwrap().unwrap();
        let applied = read_all();
        assert_ne!(applied, before);
        let e = offloads_revert(&mut FailingRestart { fail: 1, leave_off: false }, &mut b, no_save).unwrap_err();
        println!("RBREVERT {e}");
        assert!(e.contains("forced test failure") && e.contains("kept its backup"), "{e}");
        assert_eq!(read_all(), applied, "revert rolled back to Warden's values");
        assert!(offload_record(&b).is_some(), "the record stays for Revert");
        offloads_revert(&mut WinOffloads, &mut b, no_save).unwrap();
        assert_eq!(read_all(), before, "the retried revert restores everything");
        assert!(offload_record(&b).is_none());

        // The restart turns the adapter off and fails: Warden turns it on
        // again, and the link is as fast as before.
        let speed = || crate::probe::net::wired_link_speed(&nic.guid).unwrap();
        let wait_link = || {
            let start = std::time::Instant::now();
            while speed().is_none() && start.elapsed().as_secs() < 60 {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            speed()
        };
        let link = wait_link();
        println!("RBLINK before {link:?}");
        assert!(link.is_some(), "the link speed can be read");
        let mut io = FailingRestart { fail: 1, leave_off: true };
        let e = offloads_apply(&mut io, &mut b, no_save).unwrap_err();
        println!("RBOFFAPPLY {e}");
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(!WinOffloads.turned_off(&nic.guid).unwrap(), "the adapter is on again");
        assert_eq!(read_all(), before);
        assert_eq!(wait_link(), link);
        // Revert the same way.
        let mut found = None;
        for _ in 0..60 {
            found = WinOffloads.internet_adapter().unwrap();
            if found.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        assert!(found.is_some(), "online again after the recovery");
        offloads_apply(&mut WinOffloads, &mut b, no_save).unwrap().unwrap();
        let mut io = FailingRestart { fail: 1, leave_off: true };
        let e = offloads_revert(&mut io, &mut b, no_save).unwrap_err();
        println!("RBOFFREVERT {e}");
        assert!(e.contains("Nothing was changed"), "{e}");
        assert!(!WinOffloads.turned_off(&nic.guid).unwrap(), "the adapter is on again");
        offloads_revert(&mut WinOffloads, &mut b, no_save).unwrap();
        assert_eq!(read_all(), before);
        assert_eq!(wait_link(), link);
        println!("E2E OFFLOADS ROLLBACK PASS");
    }
}

#[cfg(test)]
mod adversarial_tests;
