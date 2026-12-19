//! Gaming setup readings (0.8 diagnostics): what the gaming findings in
//! `findings::gaming` judge. Read-only, user mode, no administrator rights
//! needed for anything but the memory compression state (without them a
//! fallback is used and labelled as such).
//!
//! Sources:
//! - Registry (per-user Game Mode, Game Bar capture, background recording;
//!   the indexer back-off policy).
//! - The documented power API (active plan, core parking minimum, the
//!   effective power mode through `PowerRegisterForEffectivePowerModeNotifications`).
//! - One constant PowerShell script: AMD's V-Cache driver service state, the
//!   Xbox Game Bar package, Defender's scan preferences and the memory
//!   compression state; 0.9.0 adds whether the Microsoft Store and Gaming
//!   Services packages are installed for this user and the start type of
//!   Gaming Services' two services (by name, from the service manager).
//! - Folder sizes of the graphics shader caches (sizes only; no file is opened).
//!
//! Nothing here looks at a game or any other program's process: the only
//! process looked up is Windows' own "Memory Compression" (by name, when the
//! memory manager can't be asked directly).

use serde_json::Value;

use crate::audit::{GameDvrValues, GameModeValues};

#[derive(Clone, Debug, PartialEq)]
pub enum ServiceState {
    NotInstalled,
    Running,
    /// Installed, any state but running ("Stopped", "StartPending", ...).
    NotRunning(String),
}

/// Defender's scheduled-scan preferences (Get-MpPreference) and whether
/// Defender is the active antivirus (Get-MpComputerStatus).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DefenderPrefs {
    /// AMRunningMode ("Normal", "Passive Mode", ...). Empty on Windows versions without it.
    pub running_mode: String,
    pub antivirus_enabled: Option<bool>,
    pub scan_only_if_idle: Option<bool>,
    pub scan_avg_cpu_load: Option<u32>,
    /// RealTimeProtectionEnabled (0.9.0).
    pub real_time: Option<bool>,
    /// Other antivirus products Windows Security Center lists (names, Defender
    /// excluded; 0.9.0). None when it couldn't be read.
    pub other_antivirus: Option<Vec<String>>,
}

impl DefenderPrefs {
    /// Defender is the antivirus scanning this PC (not passive beside another product).
    pub fn active(&self) -> Option<bool> {
        match self.running_mode.trim() {
            "" => self.antivirus_enabled,
            m => Some(m.eq_ignore_ascii_case("Normal")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum MemCompression {
    /// Get-MMAgent answered (needs administrator rights).
    Reported(bool),
    /// Get-MMAgent was refused; Windows' "Memory Compression" process is
    /// present (true) or not. Indirect: the process stays until a restart.
    ProcessPresent(bool),
}

/// The PowerShell part of the read, each item on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct PsReadings {
    pub vcache_service: Result<ServiceState, String>,
    /// Installed version, None when the package isn't installed for this user.
    pub game_bar: Result<Option<String>, String>,
    pub defender: Result<DefenderPrefs, String>,
    pub mem_compression: Result<MemCompression, String>,
    /// 0.8.4: Memory Integrity (HVCI) is running now, from Win32_DeviceGuard
    /// `SecurityServicesRunning` (2 = HVCI). Readable without admin.
    pub memory_integrity: Result<bool, String>,
    /// 0.9.0: the Microsoft Store package (Microsoft.WindowsStore) is
    /// installed for the account Warden runs as. Err when Warden runs as
    /// another account than the one signed in (it would describe that account).
    pub store_package: Result<bool, String>,
    /// 0.9.0: the Gaming Services package (Microsoft.GamingServices) is
    /// installed for this account. Err as for `store_package`.
    pub gaming_services_package: Result<bool, String>,
    /// 0.9.0: start type of each of `GAMING_SERVICES` ("Automatic",
    /// "Manual", "Disabled", ...), None when the service isn't installed.
    pub gaming_services: Result<Vec<(&'static str, Option<String>)>, String>,
}

/// Gaming Services' two Windows services (machine-wide, installed with the
/// Microsoft.GamingServices package; both Automatic on a working PC).
pub const GAMING_SERVICES: [&str; 2] = ["GamingServices", "GamingServicesNet"];

/// The active power plan and its processor parking minimum (plugged in).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlanReading {
    pub guid: String,
    pub name: Option<String>,
    /// CPMINCORES, percent of cores kept unparked. None: not reported.
    pub min_cores_ac: Option<u32>,
}

impl PlanReading {
    /// Windows' Balanced plan (AMD's recommended plan for dual-CCD X3D). One
    /// rule for Overview and the Diagnostics V-Cache audit.
    pub fn is_balanced(&self) -> bool {
        self.guid.eq_ignore_ascii_case(BALANCED_PLAN)
    }

    /// Core parking allowed in the active plan? A minimum of 100% unparked
    /// cores turns it off. None: the plan didn't report the setting.
    pub fn core_parking_allowed(&self) -> Option<bool> {
        self.min_cores_ac.map(|v| v < 100)
    }
}

/// Windows' effective power mode (the documented EFFECTIVE_POWER_MODE values).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerMode {
    BatterySaver,
    BetterBattery,
    Balanced,
    HighPerformance,
    MaxPerformance,
    Other(i32),
}

impl PowerMode {
    pub fn from_raw(v: i32) -> PowerMode {
        match v {
            0 => PowerMode::BatterySaver,
            1 => PowerMode::BetterBattery,
            2 => PowerMode::Balanced,
            3 => PowerMode::HighPerformance,
            4 => PowerMode::MaxPerformance,
            o => PowerMode::Other(o),
        }
    }

    /// Windows' own name for the effective mode (EFFECTIVE_POWER_MODE).
    pub fn label(self) -> String {
        match self {
            PowerMode::BatterySaver => "battery saver".into(),
            PowerMode::BetterBattery => "better battery".into(),
            PowerMode::Balanced => "balanced".into(),
            PowerMode::HighPerformance => "high performance".into(),
            PowerMode::MaxPerformance => "maximum performance".into(),
            PowerMode::Other(v) => format!("an unlisted mode ({v})"),
        }
    }
}

/// One shader cache folder and its total size.
#[derive(Clone, Debug, PartialEq)]
pub struct CacheDir {
    /// "DirectX (Windows)", "NVIDIA DirectX", ...
    pub label: &'static str,
    /// Relative to %LOCALAPPDATA%.
    pub rel: &'static str,
    /// Err: the folder exists but couldn't be listed.
    pub bytes: Result<u64, String>,
    /// `bytes` is a lower bound: the walk stopped at its file limit, or a
    /// subfolder or file couldn't be read.
    pub partial: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GamingReadings {
    pub game_mode: Result<GameModeValues, String>,
    pub game_dvr: Result<GameDvrValues, String>,
    /// HKCU\...\GameDVR\HistoricalCaptureEnabled ("Record what happened").
    pub historical_capture: Result<Option<u32>, String>,
    pub plan: Result<PlanReading, String>,
    pub power_mode: Result<PowerMode, String>,
    /// HKLM\SOFTWARE\Policies\Microsoft\Windows\Windows Search\DisableBackoff.
    pub indexer_backoff_policy: Result<Option<u32>, String>,
    pub ps: PsReadings,
    /// Cache folders that exist.
    pub shader_caches: Result<Vec<CacheDir>, String>,
}

const GAME_BAR_KEY: &str = r"Software\Microsoft\GameBar";
const GAME_DVR_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\GameDVR";
const GAME_CONFIG_STORE: &str = r"System\GameConfigStore";
const SEARCH_POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows\Windows Search";

fn reg_dword(root: &str, path: &str, name: &str) -> Result<Option<u32>, String> {
    match crate::backup::read_value(root, path, name)? {
        None => Ok(None),
        Some(crate::backup::RegValue::Dword(v)) => Ok(Some(v)),
        Some(crate::backup::RegValue::Sz(_)) => Err(format!("{name}: unexpected text value")),
    }
}

/// Read everything (about a second: one PowerShell start and a folder walk).
pub fn read() -> GamingReadings {
    GamingReadings {
        game_mode: (|| {
            Ok(GameModeValues {
                auto_game_mode: reg_dword("HKCU", GAME_BAR_KEY, "AutoGameModeEnabled")?,
                allow_auto_game_mode: reg_dword("HKCU", GAME_BAR_KEY, "AllowAutoGameMode")?,
            })
        })(),
        game_dvr: (|| {
            Ok(GameDvrValues {
                gamedvr_enabled: reg_dword("HKCU", GAME_CONFIG_STORE, "GameDVR_Enabled")?,
                app_capture: reg_dword("HKCU", GAME_DVR_KEY, "AppCaptureEnabled")?,
            })
        })(),
        historical_capture: crate::audit::read_background_recording(),
        plan: read_plan(),
        power_mode: read_power_mode(),
        indexer_backoff_policy: reg_dword("HKLM", SEARCH_POLICY, "DisableBackoff"),
        ps: read_ps(),
        shader_caches: read_shader_caches(),
    }
}

// ---------------------------------------------------------------------------
// Power plan and power mode
// ---------------------------------------------------------------------------

use windows_sys::core::GUID;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID { data1: d1, data2: d2, data3: d3, data4: d4 }
}

/// SUB_PROCESSOR.
const SUB_PROCESSOR: GUID = guid(0x54533251, 0x82be, 0x4824, [0x96, 0xc1, 0x47, 0xb6, 0x0b, 0x74, 0x0d, 0x00]);
/// CPMINCORES: processor performance core parking min cores.
const CPMINCORES: GUID = guid(0x0cc5b647, 0xc1df, 0x4637, [0x89, 0x1a, 0xde, 0xc3, 0x5c, 0x31, 0x85, 0x83]);
/// Windows' Balanced plan.
pub const BALANCED_PLAN: &str = "381b4222-f694-41f0-9685-ff5bb260df2e";

pub fn read_plan() -> Result<PlanReading, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex, PowerReadFriendlyName};
    let mut scheme: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows allocates the GUID; it's freed with LocalFree below.
    let r = unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) };
    if r != 0 || scheme.is_null() {
        return Err(format!("Couldn't read the active power plan (error {r})"));
    }
    let mut v = 0u32;
    // SAFETY: all pointers are valid for the call.
    let r = unsafe { PowerReadACValueIndex(std::ptr::null_mut(), scheme, &SUB_PROCESSOR, &CPMINCORES, &mut v) };
    let min_cores_ac = (r == 0).then_some(v);
    let name = {
        let mut size = 0u32;
        // SAFETY: a null buffer asks for the size.
        let r = unsafe {
            PowerReadFriendlyName(
                std::ptr::null_mut(),
                scheme,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut size,
            )
        };
        if r == 0 && size >= 2 {
            let mut buf = vec![0u8; size as usize];
            // SAFETY: buf has `size` bytes.
            let r = unsafe {
                PowerReadFriendlyName(
                    std::ptr::null_mut(),
                    scheme,
                    std::ptr::null(),
                    std::ptr::null(),
                    buf.as_mut_ptr(),
                    &mut size,
                )
            };
            (r == 0).then(|| {
                let wide: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
                String::from_utf16_lossy(&wide).trim_end_matches('\0').trim().to_string()
            })
        } else {
            None
        }
    };
    // SAFETY: valid pointer from Windows.
    let g = unsafe { *scheme };
    // SAFETY: allocated by PowerGetActiveScheme.
    unsafe { LocalFree(scheme as _) };
    Ok(PlanReading { guid: crate::corrections::guid_to_string(&g), name: name.filter(|n| !n.is_empty()), min_cores_ac })
}

/// The effective power mode, from the documented notification API: Windows
/// calls back once with the current value right after registration.
fn read_power_mode() -> Result<PowerMode, String> {
    use std::sync::{Arc, Condvar, Mutex};
    use windows_sys::Win32::System::Power::{
        PowerRegisterForEffectivePowerModeNotifications, PowerUnregisterFromEffectivePowerModeNotifications,
        EFFECTIVE_POWER_MODE, EFFECTIVE_POWER_MODE_V1,
    };
    type Slot = (Mutex<Option<i32>>, Condvar);

    unsafe extern "system" fn callback(mode: EFFECTIVE_POWER_MODE, context: *const core::ffi::c_void) {
        // SAFETY: context is the Arc<Slot> pointer registered below; it stays
        // alive until after unregistering.
        let slot = unsafe { &*(context as *const Slot) };
        let mut v = slot.0.lock().unwrap_or_else(|p| p.into_inner());
        if v.is_none() {
            *v = Some(mode);
        }
        slot.1.notify_all();
    }

    let slot: Arc<Slot> = Arc::new((Mutex::new(None), Condvar::new()));
    let ctx = Arc::as_ptr(&slot) as *const core::ffi::c_void;
    let mut handle: *mut core::ffi::c_void = std::ptr::null_mut();
    // V1: only the five slider-related modes (V2 adds Game Mode, which would
    // hide the slider position while a game runs).
    // SAFETY: callback and context are valid until unregistering.
    let hr = unsafe {
        PowerRegisterForEffectivePowerModeNotifications(EFFECTIVE_POWER_MODE_V1, Some(callback), ctx, &mut handle)
    };
    if hr < 0 || handle.is_null() {
        return Err(format!("Windows didn't report the power mode (0x{hr:08X})"));
    }
    let got = {
        let guard = slot.0.lock().unwrap_or_else(|p| p.into_inner());
        let (guard, _) = slot
            .1
            .wait_timeout_while(guard, std::time::Duration::from_millis(1500), |v| v.is_none())
            .unwrap_or_else(|p| p.into_inner());
        *guard
    };
    // SAFETY: handle from the registration above. After this returns no
    // callback runs, so `slot` may be dropped.
    unsafe { PowerUnregisterFromEffectivePowerModeNotifications(handle) };
    drop(slot);
    got.map(PowerMode::from_raw).ok_or_else(|| "Windows didn't report the power mode in time".into())
}

// ---------------------------------------------------------------------------
// PowerShell part
// ---------------------------------------------------------------------------

/// Constant and read-only: no value from outside is put into it.
const SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$o = [ordered]@{}
try {
  $s = Get-Service -Name 'amd3dvcache' -ErrorAction Stop
  $o.svc = [string]$s.Status
} catch {
  if ($_.FullyQualifiedErrorId -like 'NoServiceFoundForGivenName*') { $o.svc = '' } else { $o.svcErr = $_.Exception.Message }
}
try {
  $p = @(Get-AppxPackage -Name 'Microsoft.XboxGamingOverlay')
  if ($p.Count -gt 0) { $o.gamebar = [string]$p[0].Version } else { $o.gamebar = '' }
} catch { $o.gamebarErr = $_.Exception.Message }
try {
  $m = Get-MpComputerStatus
  $o.amMode = [string]$m.AMRunningMode
  $o.avOn = [bool]$m.AntivirusEnabled
  $q = Get-MpPreference
  $o.idleOnly = $q.ScanOnlyIfIdleEnabled
  $o.rtp = [bool]$m.RealTimeProtectionEnabled
  $o.cpuLoad = $q.ScanAvgCPULoadFactor
} catch { $o.defErr = $_.Exception.Message }
try {
  $o.avOther = ((@(Get-CimInstance -Namespace 'root/SecurityCenter2' -ClassName AntiVirusProduct -ErrorAction Stop) | Where-Object { [string]$_.displayName -notmatch 'Defender' } | ForEach-Object { [string]$_.displayName }) -join '|')
} catch {}
try {
  $o.mc = [bool](Get-MMAgent).MemoryCompression
} catch {
  $o.mcErr = $_.Exception.Message
  $o.mcProc = [bool](Get-Process -Name 'Memory Compression' -ErrorAction SilentlyContinue)
}
try {
  $dg = Get-CimInstance -Namespace 'root\Microsoft\Windows\DeviceGuard' -ClassName 'Win32_DeviceGuard'
  $o.hvci = [bool](@($dg.SecurityServicesRunning) -contains 2)
} catch { $o.hvciErr = $_.Exception.Message }
try {
  $o.store = [bool](@(Get-AppxPackage -Name 'Microsoft.WindowsStore').Count -gt 0)
} catch { $o.storeErr = $_.Exception.Message }
try {
  $o.gsPkg = [bool](@(Get-AppxPackage -Name 'Microsoft.GamingServices').Count -gt 0)
} catch { $o.gsPkgErr = $_.Exception.Message }
try {
  $g = @()
  foreach ($n in @('GamingServices', 'GamingServicesNet')) {
    try {
      $x = Get-Service -Name $n -ErrorAction Stop
      $g += ($n + '=' + [string]$x.StartType)
    } catch {
      if ($_.FullyQualifiedErrorId -like 'NoServiceFoundForGivenName*') { $g += ($n + '=') } else { throw }
    }
  }
  $o.gsSvc = ($g -join '|')
} catch { $o.gsSvcErr = $_.Exception.Message }
[pscustomobject]$o | ConvertTo-Json -Compress
"#;

fn read_ps() -> PsReadings {
    match crate::util::powershell_timeout(SCRIPT, std::time::Duration::from_secs(30)) {
        Ok(out) => {
            let mut r = parse_ps(&out);
            if crate::util::runs_as_other_account() {
                // Get-AppxPackage would list the administrator's apps, not
                // the signed-in user's: not a reading of this user.
                let e = "Warden runs as another account than the one signed in.".to_string();
                r.store_package = Err(e.clone());
                r.gaming_services_package = Err(e);
            }
            r
        }
        Err(e) => PsReadings {
            vcache_service: Err(e.clone()),
            game_bar: Err(e.clone()),
            defender: Err(e.clone()),
            mem_compression: Err(e.clone()),
            memory_integrity: Err(e.clone()),
            store_package: Err(e.clone()),
            gaming_services_package: Err(e.clone()),
            gaming_services: Err(e),
        },
    }
}

/// Pure: the script's JSON. A field that is missing counts as not read.
pub fn parse_ps(out: &str) -> PsReadings {
    let v: Value = match serde_json::from_str(out.trim()) {
        Ok(v) => v,
        Err(e) => {
            let e = format!("Unexpected output from PowerShell: {e}");
            return PsReadings {
                vcache_service: Err(e.clone()),
                game_bar: Err(e.clone()),
                defender: Err(e.clone()),
                mem_compression: Err(e.clone()),
                memory_integrity: Err(e.clone()),
                store_package: Err(e.clone()),
                gaming_services_package: Err(e.clone()),
                gaming_services: Err(e),
            };
        }
    };
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(str::to_string);
    let b = |k: &str| v.get(k).and_then(Value::as_bool);
    let err = |k: &str, what: &str| s(k).unwrap_or_else(|| format!("{what} wasn't reported"));

    let vcache_service = match s("svc") {
        Some(st) if st.is_empty() => Ok(ServiceState::NotInstalled),
        Some(st) if st.eq_ignore_ascii_case("Running") => Ok(ServiceState::Running),
        Some(st) => Ok(ServiceState::NotRunning(st)),
        None => Err(err("svcErr", "The driver service state")),
    };
    let game_bar = match s("gamebar") {
        Some(ver) if ver.is_empty() => Ok(None),
        Some(ver) => Ok(Some(ver)),
        None => Err(err("gamebarErr", "The Game Bar package")),
    };
    let defender = if v.get("defErr").is_some() || v.get("amMode").is_none() {
        Err(err("defErr", "Defender's settings"))
    } else {
        Ok(DefenderPrefs {
            running_mode: s("amMode").unwrap_or_default(),
            antivirus_enabled: b("avOn"),
            scan_only_if_idle: b("idleOnly"),
            scan_avg_cpu_load: v.get("cpuLoad").and_then(Value::as_u64).map(|x| x as u32),
            real_time: b("rtp"),
            other_antivirus: s("avOther")
                .map(|x| x.split('|').map(str::trim).filter(|n| !n.is_empty()).map(String::from).collect()),
        })
    };
    let mem_compression = match (b("mc"), b("mcProc")) {
        (Some(on), _) => Ok(MemCompression::Reported(on)),
        (None, Some(p)) => Ok(MemCompression::ProcessPresent(p)),
        (None, None) => Err(err("mcErr", "The memory compression state")),
    };
    let memory_integrity = match b("hvci") {
        Some(on) => Ok(on),
        None => Err(err("hvciErr", "The Memory Integrity state")),
    };
    let store_package = b("store").ok_or_else(|| err("storeErr", "The Microsoft Store package"));
    let gaming_services_package = b("gsPkg").ok_or_else(|| err("gsPkgErr", "The Gaming Services package"));
    let gaming_services = match s("gsSvc") {
        Some(list) => parse_gaming_services(&list),
        None => Err(err("gsSvcErr", "The Gaming Services services")),
    };
    PsReadings {
        vcache_service,
        game_bar,
        defender,
        mem_compression,
        memory_integrity,
        store_package,
        gaming_services_package,
        gaming_services,
    }
}

/// "GamingServices=Automatic|GamingServicesNet=": one entry per name in
/// `GAMING_SERVICES`, an empty start type meaning not installed. A name
/// missing from the list is an error, never "not installed".
fn parse_gaming_services(list: &str) -> Result<Vec<(&'static str, Option<String>)>, String> {
    let mut out = Vec::new();
    for name in GAMING_SERVICES {
        let start = list
            .split('|')
            .filter_map(|e| e.split_once('='))
            .find(|(n, _)| n.trim().eq_ignore_ascii_case(name))
            .map(|(_, t)| t.trim())
            .ok_or_else(|| format!("The {name} service wasn't reported"))?;
        out.push((name, (!start.is_empty()).then(|| start.to_string())));
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Shader caches
// ---------------------------------------------------------------------------

/// The cache folders the research names (relative to %LOCALAPPDATA%).
pub const SHADER_CACHES: [(&str, &str); 4] = [
    ("DirectX (Windows)", "D3DSCache"),
    ("NVIDIA DirectX", r"NVIDIA\DXCache"),
    ("AMD DirectX", r"AMD\DxCache"),
    ("AMD DirectX 12", r"AMD\DxcCache"),
];

/// Most files counted per folder before the size is reported as "at least".
const MAX_FILES: usize = 200_000;

fn read_shader_caches() -> Result<Vec<CacheDir>, String> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA isn't set")?;
    let base = std::path::PathBuf::from(base);
    let mut out = Vec::new();
    for (label, rel) in SHADER_CACHES {
        let dir = base.join(rel);
        if !dir.is_dir() {
            continue;
        }
        let (bytes, partial) = match folder_size(&dir) {
            Ok((b, p)) => (Ok(b), p),
            Err(e) => (Err(e), false),
        };
        out.push(CacheDir { label, rel, bytes, partial });
    }
    Ok(out)
}

/// Total size of the files under `dir` (metadata only; links aren't followed).
/// Err when `dir` itself can't be listed; `true` when the total is a lower
/// bound (file limit reached, or something below couldn't be read).
fn folder_size(dir: &std::path::Path) -> Result<(u64, bool), String> {
    let mut total = 0u64;
    let mut files = 0usize;
    let mut partial = false;
    std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else {
            partial = true;
            continue;
        };
        for e in rd {
            let Ok(e) = e else {
                partial = true;
                continue;
            };
            let Ok(ft) = e.file_type() else {
                partial = true;
                continue;
            };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() {
                files += 1;
                if files > MAX_FILES {
                    return Ok((total, true));
                }
                match e.metadata() {
                    Ok(m) => total += m.len(),
                    Err(_) => partial = true,
                }
            }
        }
    }
    Ok((total, partial))
}

/// Every reading failed with `why` (tests of the evidence rules).
#[cfg(test)]
pub fn all_failed(why: &str) -> GamingReadings {
    let e = || why.to_string();
    GamingReadings {
        game_mode: Err(e()),
        game_dvr: Err(e()),
        historical_capture: Err(e()),
        plan: Err(e()),
        power_mode: Err(e()),
        indexer_backoff_policy: Err(e()),
        ps: PsReadings {
            vcache_service: Err(e()),
            game_bar: Err(e()),
            defender: Err(e()),
            mem_compression: Err(e()),
            memory_integrity: Err(e()),
            store_package: Err(e()),
            gaming_services_package: Err(e()),
            gaming_services: Err(e()),
        },
        shader_caches: Err(e()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_full_answer() {
        let r = parse_ps(
            r#"{"svc":"Running","gamebar":"7.326.11042.0","amMode":"Normal","avOn":true,"idleOnly":true,"cpuLoad":50,"rtp":false,"avOther":"Norton 360| |Avast","mcErr":"Access is denied.","mcProc":true,"hvci":true}"#,
        );
        let d0 = r.defender.clone().unwrap();
        assert_eq!(d0.real_time, Some(false));
        assert_eq!(d0.other_antivirus, Some(vec!["Norton 360".to_string(), "Avast".to_string()]));
        assert_eq!(parse_ps(r#"{"amMode":"Normal","avOther":""}"#).defender.unwrap().other_antivirus, Some(vec![]));
        assert_eq!(parse_ps(r#"{"amMode":"Normal"}"#).defender.unwrap().other_antivirus, None);
        assert_eq!(r.memory_integrity, Ok(true));
        assert_eq!(r.vcache_service, Ok(ServiceState::Running));
        assert_eq!(r.game_bar, Ok(Some("7.326.11042.0".into())));
        let d = r.defender.unwrap();
        assert_eq!((d.active(), d.scan_only_if_idle, d.scan_avg_cpu_load), (Some(true), Some(true), Some(50)));
        assert_eq!(r.mem_compression, Ok(MemCompression::ProcessPresent(true)));
    }

    #[test]
    fn missing_items_and_errors_are_not_read() {
        let r = parse_ps(r#"{"svc":"","gamebar":"","defErr":"Invalid class","mc":false}"#);
        assert_eq!(r.vcache_service, Ok(ServiceState::NotInstalled));
        assert_eq!(r.game_bar, Ok(None));
        assert_eq!(r.defender, Err("Invalid class".into()));
        assert_eq!(r.mem_compression, Ok(MemCompression::Reported(false)));
        let r = parse_ps(r#"{"svc":"Stopped","svcErr":"x"}"#);
        assert_eq!(r.vcache_service, Ok(ServiceState::NotRunning("Stopped".into())));
        assert!(r.game_bar.is_err() && r.defender.is_err() && r.mem_compression.is_err());
        assert_eq!(r.memory_integrity, Err("The Memory Integrity state wasn't reported".into()));
        let r = parse_ps(r#"{"hvciErr":"Invalid namespace"}"#);
        assert_eq!(r.memory_integrity, Err("Invalid namespace".into()));
        assert_eq!(parse_ps(r#"{"hvci":false}"#).memory_integrity, Ok(false));
        let r = parse_ps("not json");
        assert!(r.vcache_service.is_err() && r.game_bar.is_err());
    }

    #[test]
    fn store_and_gaming_services_readings() {
        let r = parse_ps(r#"{"store":true,"gsPkg":false,"gsSvc":"GamingServices=Automatic|GamingServicesNet="}"#);
        assert_eq!(r.store_package, Ok(true));
        assert_eq!(r.gaming_services_package, Ok(false));
        assert_eq!(
            r.gaming_services,
            Ok(vec![("GamingServices", Some("Automatic".into())), ("GamingServicesNet", None)])
        );
        let r = parse_ps(r#"{"storeErr":"Access denied","gsPkgErr":"x","gsSvcErr":"RPC unavailable"}"#);
        assert_eq!(r.store_package, Err("Access denied".into()));
        assert!(r.gaming_services_package.is_err());
        assert_eq!(r.gaming_services, Err("RPC unavailable".into()));
        let r = parse_ps("{}");
        assert!(r.store_package.is_err() && r.gaming_services_package.is_err() && r.gaming_services.is_err());
        // A service missing from the list is unknown, not "not installed".
        assert!(parse_ps(r#"{"gsSvc":"GamingServices=Automatic"}"#).gaming_services.is_err());
        assert!(parse_ps(r#"{"gsSvc":""}"#).gaming_services.is_err());
        assert!(parse_ps("not json").store_package.is_err());
    }

    #[test]
    fn defender_activity() {
        let d = |mode: &str, on: Option<bool>| DefenderPrefs {
            running_mode: mode.into(),
            antivirus_enabled: on,
            ..Default::default()
        };
        assert_eq!(d("Normal", Some(false)).active(), Some(true), "the running mode decides when present");
        assert_eq!(d("Passive Mode", Some(true)).active(), Some(false));
        assert_eq!(d("", Some(true)).active(), Some(true));
        assert_eq!(d("", None).active(), None);
    }

    #[test]
    fn power_modes_map_to_the_documented_values() {
        assert_eq!(PowerMode::from_raw(4), PowerMode::MaxPerformance);
        assert_eq!(PowerMode::from_raw(2), PowerMode::Balanced);
        assert_eq!(PowerMode::from_raw(9), PowerMode::Other(9));
        assert!(PowerMode::Other(9).label().contains('9'));
    }

    #[test]
    fn folder_sizes_add_up() {
        let d = crate::util::scratch_data_dir("gaming-probe");
        let root = d.0.join("cache");
        std::fs::create_dir_all(root.join("a/b")).unwrap();
        std::fs::write(root.join("x.bin"), [0u8; 100]).unwrap();
        std::fs::write(root.join("a/b/y.bin"), [0u8; 50]).unwrap();
        assert_eq!(folder_size(&root), Ok((150, false)));
        assert!(folder_size(&root.join("missing")).is_err(), "an unlistable folder is an error, not 0 bytes");
    }

    #[test]
    fn reads_this_pc() {
        let r = read();
        println!("{r:#?}");
    }
}
