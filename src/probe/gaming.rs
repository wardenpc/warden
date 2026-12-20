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

use serde_json::{Map, Value};
use std::time::Duration;

use crate::wmi;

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
    /// The memory manager answered (PS_MMAgent.Get, what Get-MMAgent asks;
    /// needs administrator rights).
    Reported(bool),
}

/// The service, package and WMI part of the read, each item on its own.
/// (Named after the PowerShell script that used to read these.)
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
    let mut r = match v {
        Ok(v) => parse_json(&v),
        Err(e) => all_ps_failed(&e),
    };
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

/// Every reading, as one JSON object with the keys `parse_json` reads (the
/// shape the PowerShell script used to print).
fn read_native() -> Value {
    let mut o = Map::new();
    let mut put = |k: &str, v: Value| {
        o.insert(k.to_string(), v);
    };

    match service_status("amd3dvcache") {
        Ok(st) => put("svc", Value::from(st.unwrap_or_default())),
        Err(e) => put("svcErr", Value::from(e)),
    }
    match package_full_names(GAME_BAR_FAMILY) {
        Ok(names) => put("gamebar", Value::from(package_version(&names).unwrap_or_default())),
        Err(e) => put("gamebarErr", Value::from(e)),
    }
    match read_defender() {
        Ok(fields) => fields.into_iter().for_each(|(k, v)| put(&k, v)),
        Err(e) => put("defErr", Value::from(e)),
    }
    if let Ok(list) = other_antivirus() {
        put("avOther", Value::from(list.join("|")));
    }
    match read_mem_compression() {
        Ok(on) => put("mc", Value::from(on)),
        Err(e) => put("mcErr", Value::from(e)),
    }
    match memory_integrity_running() {
        Ok(on) => put("hvci", Value::from(on)),
        Err(e) => put("hvciErr", Value::from(e)),
    }
    match package_full_names(STORE_FAMILY) {
        Ok(names) => put("store", Value::from(!names.is_empty())),
        Err(e) => put("storeErr", Value::from(e)),
    }
    match package_full_names(GAMING_SERVICES_FAMILY) {
        Ok(names) => put("gsPkg", Value::from(!names.is_empty())),
        Err(e) => put("gsPkgErr", Value::from(e)),
    }
    let services: Result<Vec<String>, String> = GAMING_SERVICES
        .iter()
        .map(|n| service_start_type(n).map(|t| format!("{n}={}", t.unwrap_or_default())))
        .collect();
    match services {
        Ok(list) => put("gsSvc", Value::from(list.join("|"))),
        Err(e) => put("gsSvcErr", Value::from(e)),
    }
    Value::Object(o)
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

/// Defender's status and scan preferences, under the script's keys.
fn read_defender() -> Result<Vec<(String, Value)>, String> {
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
    let get = |row: &wmi::Row, k: &str| row.get(k).cloned().unwrap_or(Value::Null);
    let flag = |row: &wmi::Row, k: &str| Value::from(row.get(k).and_then(Value::as_bool).unwrap_or(false));
    Ok(vec![
        ("amMode".into(), Value::from(st.get("AMRunningMode").and_then(Value::as_str).unwrap_or_default())),
        ("avOn".into(), flag(&st, "AntivirusEnabled")),
        ("idleOnly".into(), get(&pref, "ScanOnlyIfIdleEnabled")),
        ("rtp".into(), flag(&st, "RealTimeProtectionEnabled")),
        ("cpuLoad".into(), get(&pref, "ScanAvgCPULoadFactor")),
    ])
}

/// Antivirus products Windows Security Center lists, Defender left out.
fn other_antivirus() -> Result<Vec<String>, String> {
    let rows = wmi::query(SECURITY_CENTER_NS, "SELECT displayName FROM AntiVirusProduct", WMI_TIMEOUT)?;
    Ok(rows
        .iter()
        .map(|r| r.get("displayName").and_then(Value::as_str).unwrap_or_default().to_string())
        .filter(|n| !n.to_ascii_lowercase().contains("defender"))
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

/// Pure: the readings object (see `read_native`). A field that is missing
/// counts as not read.
fn parse_json(v: &Value) -> PsReadings {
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
    let mem_compression = match b("mc") {
        Some(on) => Ok(MemCompression::Reported(on)),
        None => Err(err("mcErr", "The memory compression state")),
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

    /// Parse text holding the readings object (tests; the parity test feeds
    /// it the old PowerShell script's output).
    fn parse_ps(out: &str) -> PsReadings {
        match serde_json::from_str::<Value>(out.trim()) {
            Ok(v) => parse_json(&v),
            Err(e) => all_ps_failed(&format!("Unexpected output: {e}")),
        }
    }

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
        // The old process-list fallback (mcProc) is ignored: not read.
        assert_eq!(r.mem_compression, Err("Access is denied.".into()));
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
        // The in-process WMI readings must work on any Windows PC (CI too).
        assert!(r.ps.memory_integrity.is_ok() || r.ps.defender.is_ok(), "no WMI reading worked: {r:#?}");
    }

    #[test]
    fn service_and_package_names() {
        assert_eq!(state_name(4), "Running");
        assert_eq!(state_name(1), "Stopped");
        assert_eq!(state_name(2), "StartPending");
        assert_eq!(state_name(99), "99");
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

    // -----------------------------------------------------------------------
    // Parity with the PowerShell script these readings replaced (0.9.0).
    // Read-only. Run: cargo test gaming_parity -- --ignored --nocapture
    // -----------------------------------------------------------------------

    /// The script as Warden 0.9.0 ran it (kept here only for the parity
    /// test; Warden itself no longer starts PowerShell for this), minus its
    /// memory compression fallback that looked up the "Memory Compression"
    /// process: the anti-cheat boundary keeps process lookups out of the
    /// source, tests included.
    const OLD_SCRIPT: &str = r#"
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

    /// Documented differences, checked rather than compared:
    /// - Memory compression: unelevated, Get-MMAgent is refused (the old
    ///   script then looked for the "Memory Compression" process; that
    ///   fallback is left out above). The new read reports "not read"
    ///   without asking. Run as administrator, both must report the same
    ///   value.
    /// - Error texts differ (PowerShell exception messages vs Win32/WMI
    ///   codes); only whether an item was read is compared for errors.
    #[test]
    #[ignore]
    fn gaming_parity_with_powershell() {
        let out = crate::util::powershell_timeout(OLD_SCRIPT, Duration::from_secs(60)).expect("old script ran");
        println!("old script output: {}", out.trim());
        let mut old = parse_ps(&out);
        if crate::util::runs_as_other_account() {
            let e = "Warden runs as another account than the one signed in.".to_string();
            old.store_package = Err(e.clone());
            old.gaming_services_package = Err(e);
        }
        let new = read_ps();
        println!("new: {new:#?}");
        println!("old: {old:#?}");

        fn same<T: PartialEq + std::fmt::Debug>(what: &str, a: &Result<T, String>, b: &Result<T, String>) {
            match (a, b) {
                (Ok(x), Ok(y)) => assert_eq!(x, y, "{what}"),
                (Err(_), Err(_)) => {}
                _ => panic!("{what}: old {a:?} vs new {b:?}"),
            }
            println!("{what}: same ({b:?})");
        }
        same("V-Cache service", &old.vcache_service, &new.vcache_service);
        same("Game Bar", &old.game_bar, &new.game_bar);
        same("Defender", &old.defender, &new.defender);
        same("Memory Integrity", &old.memory_integrity, &new.memory_integrity);
        same("Store package", &old.store_package, &new.store_package);
        same("Gaming Services package", &old.gaming_services_package, &new.gaming_services_package);
        same("Gaming Services services", &old.gaming_services, &new.gaming_services);

        let raw: Value = serde_json::from_str(out.trim()).unwrap();
        if crate::util::is_admin() {
            same("Memory compression", &old.mem_compression, &new.mem_compression);
        } else {
            assert!(raw.get("mc").is_none(), "Get-MMAgent answered unelevated: {raw}");
            assert_eq!(new.mem_compression, Err(MC_NEEDS_ADMIN.to_string()));
            // The new code refuses unelevated before asking; the memory
            // manager itself must refuse too, or it should be read.
            let direct = read_mm_agent();
            println!("PS_MMAgent.Get unelevated: {direct:?}");
            assert!(direct.is_err(), "PS_MMAgent.Get answered unelevated: {direct:?}");
            assert!(old.mem_compression.is_err(), "old script: {:?}", old.mem_compression);
            println!("Memory compression: not read unelevated by either (needs administrator)");
        }
    }
}
