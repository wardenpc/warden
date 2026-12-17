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

use crate::backup::Backup;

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

/// Every correction id, in catalogue order.
pub const ALL: [&str; 9] =
    [BOOST, MAX_STATE, EPP, TRIM, PAGEFILE, TCP_DEFAULTS, WIFI_POWER, PRIORITY_DEFAULT, DATAGRAM_DEFAULT];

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

/// Status of a processor correction: Applied when the setting isn't wrong,
/// NotApplied when it is and a default exists, Unsupported when it's wrong
/// but there's no safe value, Unknown when it can't be read.
pub fn status(io: &mut impl PowerIo, id: &str) -> crate::tweaks::Status {
    use crate::tweaks::Status;
    let Some((sub, setting)) = setting_of(id) else { return Status::Unknown };
    let Ok(scheme) = io.active() else { return Status::Unknown };
    let Ok(current) = io.read(&scheme, &sub, &setting) else { return Status::Unknown };
    let default = io.default_value(&personality(&scheme), &sub, &setting).ok();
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
        Some(_) => return Err("Warden changed this setting in another power plan. Revert that first.".into()),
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
        Err(_) => {
            // The plan was deleted: its value went with it.
            done(b);
            return save(b);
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
// Read with Get-NetTCPSetting (enum names, not localized), changed with
// netsh. Only values from fixed lists ever reach netsh, so an edited backup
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

impl TcpIo for WinTcp {
    fn read(&mut self) -> Result<Vec<TcpTemplate>, String> {
        let out = crate::util::powershell_timeout(
            "Get-NetTCPSetting -SettingName Internet,InternetCustom -ErrorAction SilentlyContinue | ForEach-Object { \
             '{0}|{1}|{2}|{3}' -f $_.SettingName, $_.AutoTuningLevelLocal, $_.CongestionProvider, $_.EcnCapability }",
            std::time::Duration::from_secs(30),
        )?;
        Ok(parse_tcp(&out))
    }

    fn set(&mut self, field: &TcpField, value: &str) -> Result<(), String> {
        let args = tcp_args(field, value)?;
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        crate::util::run_hidden("netsh", &args).map(drop)
    }
}

/// Pure: "Name|AutoTuning|Congestion|Ecn" lines from the read script.
pub fn parse_tcp(out: &str) -> Vec<TcpTemplate> {
    out.lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.trim().split('|').map(str::trim).collect();
            match p.as_slice() {
                [n, a, c, e] if p.iter().all(|s| !s.is_empty()) => Some(TcpTemplate {
                    name: n.to_string(),
                    autotuning: a.to_string(),
                    congestion: c.to_string(),
                    ecn: e.to_string(),
                }),
                _ => None,
            }
        })
        .collect()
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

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
        fn active(&mut self) -> Result<GUID, String> {
            self.active.ok_or_else(|| "no plan".into())
        }
        fn read(&mut self, scheme: &GUID, _: &GUID, setting: &GUID) -> Result<u32, String> {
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

    #[test]
    fn deleted_plan_has_nothing_left_to_restore() {
        let mut m = Mock::plan(CUSTOM, 0, 100, 33);
        let mut b = Backup::default();
        apply(&mut m, &mut b, BOOST, no_save).unwrap();
        m.values.clear();
        revert(&mut m, &mut b, BOOST, no_save).unwrap();
        assert!(!has_record(&b, BOOST));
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

    #[test]
    fn parses_the_read_script_output() {
        let out = "InternetCustom|Normal|CUBIC|Disabled\r\nInternet|Restricted|BBR2|Enabled\r\n\r\nnoise\n|a|b|c\n";
        let t = parse_tcp(out);
        assert_eq!(
            t,
            vec![
                tpl("InternetCustom", "Normal", "CUBIC", "Disabled"),
                tpl("Internet", "Restricted", "BBR2", "Enabled")
            ]
        );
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
