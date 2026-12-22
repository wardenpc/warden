//! Gaming setup readings (0.8 diagnostics): what the gaming findings in
//! `findings::gaming` judge. Read-only, user mode, no administrator rights
//! needed for anything but the memory compression state (without them it is
//! reported as not read).
//!
//! Sources:
//! - Registry (per-user Game Mode, Game Bar capture, background recording;
//!   the indexer back-off policy).
//! - The documented power API (active plan, core parking minimum, the
//!   effective power mode through `PowerRegisterForEffectivePowerModeNotifications`).
//! - The service manager (by service name): AMD's V-Cache driver service
//!   state and the start type of Gaming Services' two services.
//! - The app package list for the account Warden runs as
//!   (`GetPackagesByPackageFamily`): the Xbox Game Bar version and whether
//!   the Microsoft Store and Gaming Services packages are installed.
//! - WMI, in process (`crate::wmi`): Defender's status and scan preferences,
//!   other antivirus products from Windows Security Center, Memory Integrity
//!   (Win32_DeviceGuard) and, only when Warden runs as administrator, the
//!   memory compression state (PS_MMAgent.Get, what Get-MMAgent asks).
//! - Folder sizes of the graphics shader caches (sizes only; no file is opened).
//!
//! No PowerShell is started. Nothing here looks at a game or any other
//! program's process.

use serde_json::Value;
use std::time::Duration;

use crate::wmi;

use crate::audit::{reg_dword, GameDvrValues, GameModeValues};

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

/// The service, package and WMI part of the read, each item on its own.
#[derive(Clone, Debug, PartialEq)]
pub struct PsReadings {
    pub vcache_service: Result<ServiceState, String>,
    /// Installed version, None when the package isn't installed for this user.
    pub game_bar: Result<Option<String>, String>,
    pub defender: Result<DefenderPrefs, String>,
    /// The memory manager's answer (PS_MMAgent.Get, what Get-MMAgent asks;
    /// needs administrator rights).
    pub mem_compression: Result<bool, String>,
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

/// Read everything (well under a second: a few WMI queries and a folder walk).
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

/// A power plan's name as Windows shows it. None: no such plan, or no name.
pub fn plan_name(scheme: &GUID) -> Option<String> {
    use windows_sys::Win32::System::Power::PowerReadFriendlyName;
    let read = |buf: *mut u8, size: &mut u32| {
        // SAFETY: `scheme` is valid for the call; `buf` is null (asks for the
        // size) or has `size` bytes.
        unsafe { PowerReadFriendlyName(std::ptr::null_mut(), scheme, std::ptr::null(), std::ptr::null(), buf, size) }
    };
    let mut size = 0u32;
    if read(std::ptr::null_mut(), &mut size) != 0 || size < 2 {
        return None;
    }
    let mut buf = vec![0u8; size as usize];
    if read(buf.as_mut_ptr(), &mut size) != 0 {
        return None;
    }
    let wide: Vec<u16> = buf.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
    let name = String::from_utf16_lossy(&wide).trim_end_matches('\0').trim().to_string();
    (!name.is_empty()).then_some(name)
}

pub fn read_plan() -> Result<PlanReading, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex};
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
    // SAFETY: valid pointer from Windows.
    let g = unsafe { *scheme };
    // SAFETY: allocated by PowerGetActiveScheme.
    unsafe { LocalFree(scheme as _) };
    Ok(PlanReading { guid: crate::corrections::guid_to_string(&g), name: plan_name(&g), min_cores_ac })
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
// Service manager, app packages and WMI (no PowerShell)
// ---------------------------------------------------------------------------

/// Longest the whole read may take; past it every item is "not read".
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// Each WMI query or call on its own.
const WMI_TIMEOUT: Duration = Duration::from_secs(5); // five reads in a row must fit in READ_TIMEOUT

const DEFENDER_NS: &str = r"root\Microsoft\Windows\Defender";
const SECURITY_CENTER_NS: &str = r"root\SecurityCenter2";
const DEVICE_GUARD_NS: &str = r"root\Microsoft\Windows\DeviceGuard";
const MM_AGENT_NS: &str = r"root\Microsoft\Windows\PS_MMAgent";

/// Package family names (name + Microsoft's publisher id).
const GAME_BAR_FAMILY: &str = "Microsoft.XboxGamingOverlay_8wekyb3d8bbwe";
const STORE_FAMILY: &str = "Microsoft.WindowsStore_8wekyb3d8bbwe";
const GAMING_SERVICES_FAMILY: &str = "Microsoft.GamingServices_8wekyb3d8bbwe";

/// Unelevated, the memory manager refuses to report memory compression.
pub const MC_NEEDS_ADMIN: &str = "Windows only reports this to a program running as administrator.";

fn read_ps() -> PsReadings {
    // Each read below has its own timeout where Windows offers one; the
    // thread bounds the rest (service manager, package list) as a whole.
    let (tx, rx) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new().name("gaming-read".into()).spawn(move || {
        let _ = tx.send(read_native());
    });
    let v = match started {
        Ok(_) => rx.recv_timeout(READ_TIMEOUT).map_err(|_| "Windows didn't answer in time.".to_string()),
        Err(e) => Err(format!("Couldn't start the read ({e})")),
    };
    let mut r = v.unwrap_or_else(|e| all_ps_failed(&e));
    if crate::util::runs_as_other_account() {
        // The package list is per account: it would list the
        // administrator's apps, not the signed-in user's.
        let e = "Warden runs as another account than the one signed in.".to_string();
        r.store_package = Err(e.clone());
        r.gaming_services_package = Err(e);
    }
    r
}

fn all_ps_failed(e: &str) -> PsReadings {
    PsReadings {
        vcache_service: Err(e.into()),
        game_bar: Err(e.into()),
        defender: Err(e.into()),
        mem_compression: Err(e.into()),
        memory_integrity: Err(e.into()),
        store_package: Err(e.into()),
        gaming_services_package: Err(e.into()),
        gaming_services: Err(e.into()),
    }
}

/// Every reading, each on its own: one that fails doesn't stop the others.
fn read_native() -> PsReadings {
    PsReadings {
        vcache_service: service_status("amd3dvcache").map(service_state),
        game_bar: package_full_names(GAME_BAR_FAMILY).map(|names| package_version(&names)),
        defender: read_defender(),
        mem_compression: read_mem_compression(),
        memory_integrity: memory_integrity_running(),
        store_package: package_full_names(STORE_FAMILY).map(|names| !names.is_empty()),
        gaming_services_package: package_full_names(GAMING_SERVICES_FAMILY).map(|names| !names.is_empty()),
        gaming_services: GAMING_SERVICES.into_iter().map(|n| Ok((n, service_start_type(n)?))).collect(),
    }
}

/// Closes a service manager or service handle.
struct ScHandle(windows_sys::Win32::System::Services::SC_HANDLE);

impl Drop for ScHandle {
    fn drop(&mut self) {
        // SAFETY: a handle opened by OpenSCManagerW/OpenServiceW, closed once.
        unsafe { windows_sys::Win32::System::Services::CloseServiceHandle(self.0) };
    }
}

/// Open `name` with `access`. Ok(None): the service isn't installed.
fn open_service(name: &str, access: u32) -> Result<Option<ScHandle>, String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_SERVICE_DOES_NOT_EXIST};
    use windows_sys::Win32::System::Services::{OpenSCManagerW, OpenServiceW, SC_MANAGER_CONNECT};
    // SAFETY: null machine and database name = this PC's active database.
    let scm = unsafe { OpenSCManagerW(std::ptr::null(), std::ptr::null(), SC_MANAGER_CONNECT) };
    if scm.is_null() {
        // SAFETY: no preconditions.
        return Err(format!("Couldn't open the service manager (error {})", unsafe { GetLastError() }));
    }
    let scm = ScHandle(scm);
    let wide = crate::util::wide(name);
    // SAFETY: a live manager handle and a NUL-terminated name.
    let svc = unsafe { OpenServiceW(scm.0, wide.as_ptr(), access) };
    if svc.is_null() {
        // SAFETY: no preconditions.
        return match unsafe { GetLastError() } {
            ERROR_SERVICE_DOES_NOT_EXIST => Ok(None),
            e => Err(format!("Couldn't open the {name} service (error {e})")),
        };
    }
    Ok(Some(ScHandle(svc)))
}

/// The service's state in Get-Service's words ("Running", "Stopped", ...).
/// Ok(None): not installed.
fn service_status(name: &str) -> Result<Option<String>, String> {
    use windows_sys::Win32::Foundation::GetLastError;
    use windows_sys::Win32::System::Services::{QueryServiceStatus, SERVICE_QUERY_STATUS, SERVICE_STATUS};
    let Some(svc) = open_service(name, SERVICE_QUERY_STATUS)? else { return Ok(None) };
    // SAFETY: SERVICE_STATUS is plain data; zero is a valid value.
    let mut st: SERVICE_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: a live handle with SERVICE_QUERY_STATUS and a writable struct.
    if unsafe { QueryServiceStatus(svc.0, &mut st) } == 0 {
        // SAFETY: no preconditions.
        return Err(format!("Couldn't read the {name} service state (error {})", unsafe { GetLastError() }));
    }
    Ok(Some(state_name(st.dwCurrentState)))
}

/// Pure: a service state name (None: not installed) as the findings read it.
fn service_state(name: Option<String>) -> ServiceState {
    match name {
        None => ServiceState::NotInstalled,
        Some(st) if st == "Running" => ServiceState::Running,
        Some(st) => ServiceState::NotRunning(st),
    }
}

/// SERVICE_STATUS_CURRENT_STATE as Get-Service names it.
fn state_name(state: u32) -> String {
    match state {
        1 => "Stopped".into(),
        2 => "StartPending".into(),
        3 => "StopPending".into(),
        4 => "Running".into(),
        5 => "ContinuePending".into(),
        6 => "PausePending".into(),
        7 => "Paused".into(),
        o => o.to_string(),
    }
}

/// The service's start type in Get-Service's words ("Automatic", "Manual",
/// "Disabled", ...). Like Windows PowerShell's Get-Service, a delayed start
/// counts as "Automatic". Ok(None): not installed.
fn service_start_type(name: &str) -> Result<Option<String>, String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};
    use windows_sys::Win32::System::Services::{QueryServiceConfigW, QUERY_SERVICE_CONFIGW, SERVICE_QUERY_CONFIG};
    let Some(svc) = open_service(name, SERVICE_QUERY_CONFIG)? else { return Ok(None) };
    let mut needed = 0u32;
    // SAFETY: a null buffer of size 0 asks for the size.
    let ok = unsafe { QueryServiceConfigW(svc.0, std::ptr::null_mut(), 0, &mut needed) };
    // SAFETY: no preconditions.
    let err = unsafe { GetLastError() };
    if ok != 0 || err != ERROR_INSUFFICIENT_BUFFER || needed == 0 {
        return Err(format!("Couldn't read the {name} service settings (error {err})"));
    }
    // u64 elements keep the buffer aligned for the struct and its pointers.
    let mut buf = vec![0u64; (needed as usize).div_ceil(8)];
    let cfg = buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW;
    // SAFETY: `buf` holds at least `needed` bytes, suitably aligned.
    if unsafe { QueryServiceConfigW(svc.0, cfg, needed, &mut needed) } == 0 {
        // SAFETY: no preconditions.
        return Err(format!("Couldn't read the {name} service settings (error {})", unsafe { GetLastError() }));
    }
    // SAFETY: filled in by the successful call above.
    let start = unsafe { (*cfg).dwStartType };
    Ok(Some(start_type_name(start)))
}

/// SERVICE_START_TYPE as Get-Service names it.
fn start_type_name(start: u32) -> String {
    match start {
        0 => "Boot".into(),
        1 => "System".into(),
        2 => "Automatic".into(),
        3 => "Manual".into(),
        4 => "Disabled".into(),
        o => o.to_string(),
    }
}

/// Full names of the packages of `family` installed for the account Warden
/// runs as (empty: none).
fn package_full_names(family: &str) -> Result<Vec<String>, String> {
    use windows_sys::Win32::Foundation::{ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS};
    use windows_sys::Win32::Storage::Packaging::Appx::GetPackagesByPackageFamily;
    let fam = crate::util::wide(family);
    let name = family.split('_').next().unwrap_or(family);
    // The list can grow between the two calls (an app update): retry a few times.
    for _ in 0..3 {
        let (mut count, mut len) = (0u32, 0u32);
        // SAFETY: null buffers with zero sizes ask for the sizes.
        let r = unsafe {
            GetPackagesByPackageFamily(fam.as_ptr(), &mut count, std::ptr::null_mut(), &mut len, std::ptr::null_mut())
        };
        if r == ERROR_SUCCESS || count == 0 {
            return if r == ERROR_SUCCESS || r == ERROR_INSUFFICIENT_BUFFER {
                Ok(Vec::new())
            } else {
                Err(format!("Couldn't list the {name} package (error {r})"))
            };
        }
        if r != ERROR_INSUFFICIENT_BUFFER {
            return Err(format!("Couldn't list the {name} package (error {r})"));
        }
        let mut ptrs: Vec<*mut u16> = vec![std::ptr::null_mut(); count as usize];
        let mut chars = vec![0u16; len as usize];
        // SAFETY: `ptrs` has room for `count` pointers and `chars` for `len`
        // characters; Windows points each entry into `chars`.
        let r = unsafe {
            GetPackagesByPackageFamily(fam.as_ptr(), &mut count, ptrs.as_mut_ptr(), &mut len, chars.as_mut_ptr())
        };
        if r == ERROR_INSUFFICIENT_BUFFER {
            continue;
        }
        if r != ERROR_SUCCESS {
            return Err(format!("Couldn't list the {name} package (error {r})"));
        }
        let base = chars.as_ptr() as usize;
        let end = base + chars.len() * 2;
        let mut out = Vec::new();
        for p in ptrs.iter().take(count as usize) {
            let at = *p as usize;
            if at < base || at >= end {
                continue;
            }
            let start = (at - base) / 2;
            let rest = &chars[start..];
            let n = rest.iter().position(|&c| c == 0).unwrap_or(rest.len());
            out.push(String::from_utf16_lossy(&rest[..n]));
        }
        return Ok(out);
    }
    Err(format!("Couldn't list the {name} package (the list kept changing)"))
}

/// The version of the main package among `full_names`
/// (`Name_Version_Architecture_ResourceId_PublisherId`; resource packages,
/// which Get-AppxPackage doesn't list, have a resource id).
fn package_version(full_names: &[String]) -> Option<String> {
    let parts = |n: &String| n.split('_').map(str::to_string).collect::<Vec<_>>();
    let all: Vec<Vec<String>> = full_names.iter().map(parts).filter(|p| p.len() >= 2).collect();
    let main = all.iter().find(|p| p.get(3).is_none_or(|r| r.is_empty())).or_else(|| all.first())?;
    Some(main[1].clone())
}

/// Defender's status and scan preferences.
fn read_defender() -> Result<DefenderPrefs, String> {
    let first = |rows: Vec<wmi::Row>, what: &str| {
        rows.into_iter().next().ok_or_else(|| format!("Defender's {what} wasn't reported"))
    };
    let st = wmi::query(
        DEFENDER_NS,
        "SELECT AMRunningMode, AntivirusEnabled, RealTimeProtectionEnabled FROM MSFT_MpComputerStatus",
        WMI_TIMEOUT,
    )
    .map_err(|e| format!("Couldn't read Defender's status: {e}"))
    .and_then(|r| first(r, "status"))?;
    let pref = wmi::query(
        DEFENDER_NS,
        "SELECT ScanOnlyIfIdleEnabled, ScanAvgCPULoadFactor FROM MSFT_MpPreference",
        WMI_TIMEOUT,
    )
    .map_err(|e| format!("Couldn't read Defender's settings: {e}"))
    .and_then(|r| first(r, "settings"))?;
    Ok(defender_prefs(&st, &pref, other_antivirus().ok()))
}

/// Pure: Defender's status and preference rows. An on/off state missing from
/// the status counts as off; a missing preference stays unknown.
fn defender_prefs(st: &wmi::Row, pref: &wmi::Row, other_antivirus: Option<Vec<String>>) -> DefenderPrefs {
    let on = |k: &str| Some(st.get(k).and_then(Value::as_bool).unwrap_or(false));
    DefenderPrefs {
        running_mode: st.get("AMRunningMode").and_then(Value::as_str).unwrap_or_default().to_string(),
        antivirus_enabled: on("AntivirusEnabled"),
        scan_only_if_idle: pref.get("ScanOnlyIfIdleEnabled").and_then(Value::as_bool),
        scan_avg_cpu_load: pref.get("ScanAvgCPULoadFactor").and_then(Value::as_u64).map(|x| x as u32),
        real_time: on("RealTimeProtectionEnabled"),
        other_antivirus,
    }
}

/// Antivirus products Windows Security Center lists, Defender left out.
fn other_antivirus() -> Result<Vec<String>, String> {
    let rows = wmi::query(SECURITY_CENTER_NS, "SELECT displayName FROM AntiVirusProduct", WMI_TIMEOUT)?;
    Ok(rows
        .iter()
        .map(|r| r.get("displayName").and_then(Value::as_str).unwrap_or_default().trim().to_string())
        .filter(|n| !n.is_empty() && !n.to_ascii_lowercase().contains("defender"))
        .collect())
}

/// Memory Integrity (HVCI) is running: Win32_DeviceGuard's
/// SecurityServicesRunning contains 2.
fn memory_integrity_running() -> Result<bool, String> {
    let rows = wmi::query(DEVICE_GUARD_NS, "SELECT SecurityServicesRunning FROM Win32_DeviceGuard", WMI_TIMEOUT)
        .map_err(|e| format!("Couldn't read the Memory Integrity state: {e}"))?;
    Ok(rows.iter().any(|r| {
        r.get("SecurityServicesRunning")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_u64() == Some(2)))
    }))
}

/// Memory compression, from the memory manager (what Get-MMAgent asks:
/// PS_MMAgent.Get). Windows only answers an administrator, so unelevated
/// this is not read; nothing else (such as a process list) stands in for it.
fn read_mem_compression() -> Result<bool, String> {
    if !crate::util::is_admin() {
        return Err(MC_NEEDS_ADMIN.into());
    }
    read_mm_agent()
}

fn read_mm_agent() -> Result<bool, String> {
    let out = wmi::call_static_method(MM_AGENT_NS, "PS_MMAgent", "Get", WMI_TIMEOUT)
        .map_err(|e| format!("Couldn't read the memory compression state: {e}"))?;
    out.get("CmdletOutput")
        .and_then(|o| o.get("MemoryCompression"))
        .and_then(Value::as_bool)
        .ok_or_else(|| "The memory compression state wasn't reported".into())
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
        ps: all_ps_failed(why),
        shader_caches: Err(e()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defender_rows_are_read() {
        let row = |t: &str| serde_json::from_str::<wmi::Row>(t).unwrap();
        let st = row(r#"{"AMRunningMode":"Normal","AntivirusEnabled":true,"RealTimeProtectionEnabled":false}"#);
        let pref = row(r#"{"ScanOnlyIfIdleEnabled":true,"ScanAvgCPULoadFactor":50}"#);
        let d = defender_prefs(&st, &pref, Some(vec!["Norton 360".into()]));
        assert_eq!((d.active(), d.scan_only_if_idle, d.scan_avg_cpu_load), (Some(true), Some(true), Some(50)));
        assert_eq!((d.antivirus_enabled, d.real_time), (Some(true), Some(false)));
        assert_eq!(d.other_antivirus, Some(vec!["Norton 360".to_string()]));
        // Missing or null values: off for the status, unknown for the rest.
        let d = defender_prefs(&row("{}"), &row(r#"{"ScanOnlyIfIdleEnabled":null}"#), None);
        assert_eq!((d.running_mode.as_str(), d.antivirus_enabled, d.real_time), ("", Some(false), Some(false)));
        assert_eq!((d.scan_only_if_idle, d.scan_avg_cpu_load, d.other_antivirus), (None, None, None));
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
        // The in-process WMI readings must work on any Windows PC (CI too).
        assert!(r.ps.memory_integrity.is_ok() || r.ps.defender.is_ok(), "no WMI reading worked: {r:#?}");
    }

    #[test]
    fn service_and_package_names() {
        assert_eq!(state_name(4), "Running");
        assert_eq!(state_name(1), "Stopped");
        assert_eq!(state_name(2), "StartPending");
        assert_eq!(state_name(99), "99");
        assert_eq!(service_state(None), ServiceState::NotInstalled);
        assert_eq!(service_state(Some(state_name(4))), ServiceState::Running);
        assert_eq!(service_state(Some(state_name(1))), ServiceState::NotRunning("Stopped".into()));
        assert_eq!(start_type_name(2), "Automatic");
        assert_eq!(start_type_name(3), "Manual");
        assert_eq!(start_type_name(4), "Disabled");
        let v = |names: &[&str]| package_version(&names.iter().map(|n| n.to_string()).collect::<Vec<_>>());
        assert_eq!(v(&[]), None);
        assert_eq!(
            v(&["Microsoft.XboxGamingOverlay_7.326.11042.0_x64__8wekyb3d8bbwe"]).as_deref(),
            Some("7.326.11042.0")
        );
        // A resource package is skipped in favour of the main package.
        assert_eq!(
            v(&[
                "Microsoft.XboxGamingOverlay_7.1.0.0_neutral_split.scale-100_8wekyb3d8bbwe",
                "Microsoft.XboxGamingOverlay_7.2.0.0_x64__8wekyb3d8bbwe",
            ])
            .as_deref(),
            Some("7.2.0.0")
        );
        assert_eq!(v(&["garbage"]), None);
    }

    #[test]
    fn missing_services_and_packages_read_as_absent() {
        assert_eq!(service_status("WardenNoSuchService_1f3a"), Ok(None));
        assert_eq!(service_start_type("WardenNoSuchService_1f3a"), Ok(None));
        assert_eq!(package_full_names("Warden.NoSuchPackage_8wekyb3d8bbwe"), Ok(vec![]));
    }
}
