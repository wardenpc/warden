//! Windows health readings (v0.6, phase 5). Read-only, no admin needed.
//!
//! - Pending restart: the Component Based Servicing `RebootPending` key, the
//!   Windows Update `RebootRequired` key and `PendingFileRenameOperations`.
//! - Service failures: System log, Service Control Manager 7000, 7001, 7031,
//!   7034, last 30 days.
//! - Windows Update results: System log, WindowsUpdateClient 19 (installed)
//!   and 20 (installation failure), last 30 days.
//! - System Protection: the `SystemRestore` registry values. The list of
//!   existing restore points (WMI `root\default` `SystemRestore`, read in
//!   process) needs admin, so it is only read when Warden runs elevated.
//! - Values other optimizers commonly change: `Win32PrioritySeparation`,
//!   `SystemResponsiveness`, `GlobalTimerResolutionRequests`. Boot options
//!   (`useplatformclock`, `disabledynamictick`) need `bcdedit` as admin, so
//!   they are recorded as unavailable and never read.
//!
//! Nothing is written. Every reading is a `Result`: a failed read is shown
//! as "Unable to verify", never as healthy.

// Integrated into the findings separately; until then only the tests use it.

use super::events::{parse, Event, DAYS};
use winreg::enums::{HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

const CBS_REBOOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending";
const WU_REBOOT: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired";
const SESSION_MANAGER: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager";
const SYSTEM_RESTORE: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\SystemRestore";
const SYSTEM_RESTORE_POLICY: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\SystemRestore";
const PRIORITY_CONTROL: &str = r"SYSTEM\CurrentControlSet\Control\PriorityControl";
const SYSTEM_PROFILE: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Multimedia\SystemProfile";
const KERNEL: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\kernel";
const AFD_PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\AFD\Parameters";
const TCPIP6_PARAMETERS: &str = r"SYSTEM\CurrentControlSet\Services\Tcpip6\Parameters";
const WU_UX_SETTINGS: &str = r"SOFTWARE\Microsoft\WindowsUpdate\UX\Settings";
const WU_POLICY_AU: &str = r"SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU";
const UAC_POLICY: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System";

/// Windows Update held back: a pause (Settings writes these dates) or the
/// "no automatic updates" policy. Read only; Warden never writes these.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct UpdateHold {
    /// The latest pause end date ("YYYY-MM-DD..."), if any pause is recorded.
    pub pause_until: Option<String>,
    /// Policy `NoAutoUpdate` (1 = automatic updates off).
    pub no_auto_update: Option<u32>,
}

/// Entries in the hosts file that send a name nowhere (0.0.0.0, 127.0.0.1,
/// ::1), and those among them for Microsoft's update, Store, activation,
/// sign-in or Xbox services. Read only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HostsBlocks {
    pub total: usize,
    pub microsoft: Vec<String>,
}

/// Microsoft service domains Windows Update, the Store, activation, sign-in
/// and Xbox need. A name matches the domain or any subdomain of it.
pub const MICROSOFT_SERVICE_DOMAINS: &[&str] = &[
    "windowsupdate.com",
    "update.microsoft.com",
    "windowsupdate.microsoft.com",
    "delivery.mp.microsoft.com",
    "displaycatalog.mp.microsoft.com",
    "storeedgefd.dsx.mp.microsoft.com",
    "licensing.mp.microsoft.com",
    "sls.microsoft.com",
    "login.live.com",
    "login.microsoftonline.com",
    "xboxlive.com",
];

/// Windows' own entries at the start of a fresh install's system PATH.
#[cfg(any(test, feature = "test-instance"))]
pub const DEFAULT_SYSTEM_PATH: &str = r"%SystemRoot%\system32;%SystemRoot%;%SystemRoot%\System32\Wbem;%SYSTEMROOT%\System32\WindowsPowerShell\v1.0\;%SYSTEMROOT%\System32\OpenSSH\";

/// Largest hosts file Warden reads (ad-blocking lists can be a few MB).
const HOSTS_MAX_BYTES: u64 = 16 * 1024 * 1024;

/// Parses hosts file text. Names after a blocking address count; comments,
/// localhost names and real redirects (any other address) don't.
pub fn parse_hosts(text: &str) -> HostsBlocks {
    let mut out = HostsBlocks::default();
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut parts = line.split_whitespace();
        let Some(addr) = parts.next() else { continue };
        if !matches!(addr, "0.0.0.0" | "127.0.0.1" | "::1" | "::" | "0:0:0:0:0:0:0:0" | "0:0:0:0:0:0:0:1") {
            continue;
        }
        for name in parts {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if matches!(name.as_str(), "localhost" | "localhost.localdomain" | "local" | "broadcasthost" | "0.0.0.0") {
                continue;
            }
            out.total += 1;
            let ms = MICROSOFT_SERVICE_DOMAINS.iter().any(|d| name == *d || name.ends_with(&format!(".{d}")));
            if ms && !out.microsoft.contains(&name) {
                out.microsoft.push(name);
            }
        }
    }
    out
}

fn read_hosts() -> Result<HostsBlocks, String> {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let path = std::path::Path::new(&root).join(r"System32\drivers\etc\hosts");
    let f = match std::fs::File::open(&path) {
        Ok(f) => f,
        // No hosts file is fine: nothing is blocked.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HostsBlocks::default()),
        Err(e) => return Err(format!("couldn't read the hosts file: {e}")),
    };
    let mut bytes = Vec::new();
    use std::io::Read;
    f.take(HOSTS_MAX_BYTES).read_to_end(&mut bytes).map_err(|e| format!("couldn't read the hosts file: {e}"))?;
    Ok(parse_hosts(&String::from_utf8_lossy(&bytes)))
}

/// User Account Control settings (Windows' defaults: EnableLUA 1,
/// ConsentPromptBehaviorAdmin 5, PromptOnSecureDesktop 1). Read only.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Uac {
    pub enable_lua: Option<u32>,
    pub consent_admin: Option<u32>,
    pub secure_desktop: Option<u32>,
}

/// Most events kept per query.
pub const EVENT_CAP: usize = 500;

/// Why the boot options aren't read.
pub const BOOT_OPTIONS_NEED_ADMIN: &str =
    "Boot options can only be read with bcdedit as administrator, which Warden doesn't run for this check.";

#[derive(Clone, Debug, PartialEq, Default)]
pub struct PendingRestart {
    /// Component Based Servicing (Windows components, cumulative updates).
    pub component_servicing: bool,
    /// Windows Update says a restart is required.
    pub windows_update: bool,
    /// Files are queued to be replaced at the next restart.
    pub file_renames: bool,
}

impl PendingRestart {
    pub fn any(&self) -> bool {
        self.component_servicing || self.windows_update || self.file_renames
    }
}

/// A Service Control Manager failure event.
#[derive(Clone, Debug, PartialEq)]
pub struct ServiceFailure {
    /// The service's name as logged (param1; usually its display name).
    pub service: String,
    /// 7000, 7001, 7031 or 7034.
    pub id: u32,
    /// ISO 8601, UTC.
    pub time: String,
}

impl ServiceFailure {
    pub fn date(&self) -> String {
        local_date(&self.time)
    }

    /// True for "didn't start" (7000, 7001); false for "stopped unexpectedly" (7031, 7034).
    pub fn start_failure(&self) -> bool {
        matches!(self.id, 7000 | 7001)
    }
}

/// A Windows Update installation result.
#[derive(Clone, Debug, PartialEq)]
pub struct UpdateResult {
    /// The update's title (updateTitle).
    pub title: String,
    /// True for an installation (19), false for a failure (20).
    pub installed: bool,
    /// Error code of a failure (errorCode, e.g. "0x80070643").
    pub error: Option<String>,
    /// ISO 8601, UTC.
    pub time: String,
}

impl UpdateResult {
    pub fn date(&self) -> String {
        local_date(&self.time)
    }
}

/// System Protection (System Restore) registry values. None = value absent.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SystemProtection {
    /// `SystemRestore\RPSessionInterval`: 0 when protection is off on every drive.
    pub rp_session_interval: Option<u32>,
    /// `SystemRestore\DisableSR`.
    pub disable_sr: Option<u32>,
    /// Group Policy `DisableSR` (Policies\Microsoft\Windows NT\SystemRestore).
    pub policy_disable_sr: Option<u32>,
}

impl SystemProtection {
    /// Some(true) = on, Some(false) = off, None = the values don't say.
    pub fn enabled(&self) -> Option<bool> {
        if self.policy_disable_sr == Some(1) || self.disable_sr == Some(1) {
            return Some(false);
        }
        self.rp_session_interval.map(|v| v != 0)
    }

    /// Turned off by Group Policy.
    pub fn by_policy(&self) -> bool {
        self.policy_disable_sr == Some(1)
    }
}

/// Boot configuration values (bcdedit). Never read without admin.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct BootOptions {
    pub use_platform_clock: Option<bool>,
    /// `useplatformtick`: Microsoft documents it for debugging only; Alchemy
    /// measured -5.33% FPS on two boots (one PC, 2026).
    pub use_platform_tick: Option<bool>,
    pub disable_dynamic_tick: Option<bool>,
}

/// A DWORD that may be absent (Ok(None) = Windows' default applies).
pub type RegDword = Result<Option<u32>, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct WinHealth {
    pub pending_restart: Result<PendingRestart, String>,
    /// Newest first.
    pub service_failures: Result<Vec<ServiceFailure>, String>,
    /// Newest first.
    pub updates: Result<Vec<UpdateResult>, String>,
    pub system_protection: Result<SystemProtection, String>,
    pub priority_separation: RegDword,
    pub system_responsiveness: RegDword,
    pub global_timer_resolution: RegDword,
    /// AFD `FastSendDatagramThreshold` (0.8.4): absent means Windows' default, 1024.
    pub fast_send_datagram: RegDword,
    /// MMCSS `NetworkThrottlingIndex` (0.9.0): absent or 10 is Windows' default.
    pub network_throttling: RegDword,
    /// Warden holds a backup for its own `network_throttling` tweak, so a
    /// changed value is Warden's (the user chose it there), not another tool's.
    pub network_throttling_by_warden: bool,
    /// Core services set to Disabled (names from CORE_SERVICES).
    pub disabled_services: Result<Vec<&'static str>, String>,
    /// System Restore events (newest first, last RESTORE_DAYS days).
    pub restore_events: Result<Vec<RestoreEvent>, String>,
    /// Existing restore points (oldest first); Err without admin.
    pub restore_points: Result<Vec<RestorePoint>, String>,
    /// Results of the system file checks Warden ran (saved).
    pub checks: crate::repair::Saved,
    /// Unix seconds when these readings were taken.
    pub read_at: u64,
    /// Always Err(BOOT_OPTIONS_NEED_ADMIN) from `read`.
    pub boot_options: Result<BootOptions, String>,
    /// Windows Update paused or turned off (0.9.0).
    pub update_hold: Result<UpdateHold, String>,
    /// User Account Control settings (0.9.0).
    pub uac: Result<Uac, String>,
    /// Windows build and update revision (`CurrentBuild`, `UBR`), for
    /// fixes Microsoft ships in a known cumulative update. None if unread.
    pub os_build: Option<(u32, u32)>,
    /// IPv6 `DisabledComponents` (0.9.0): absent or 0 is Windows' default.
    pub ipv6_disabled: RegDword,
    /// The system PATH as stored (unexpanded; None if the value is missing).
    pub system_path: Result<Option<String>, String>,
    /// Blocking entries in the hosts file (0.9.0).
    pub hosts: Result<HostsBlocks, String>,
}

impl WinHealth {
    /// Read everything (blocking: event log queries take up to a few seconds).
    pub fn read() -> WinHealth {
        WinHealth {
            pending_restart: read_pending_restart(),
            service_failures: read_events("System", &service_query())
                .map(|v| v.iter().filter_map(service_failure).collect()),
            updates: read_events("System", &update_query()).map(|v| v.iter().filter_map(update_result).collect()),
            system_protection: read_system_protection(),
            priority_separation: read_dword(PRIORITY_CONTROL, "Win32PrioritySeparation"),
            system_responsiveness: read_dword(SYSTEM_PROFILE, "SystemResponsiveness"),
            global_timer_resolution: read_dword(KERNEL, "GlobalTimerResolutionRequests"),
            fast_send_datagram: read_dword(AFD_PARAMETERS, "FastSendDatagramThreshold"),
            network_throttling: read_dword(SYSTEM_PROFILE, "NetworkThrottlingIndex"),
            network_throttling_by_warden: crate::tweaks::has_backup("network_throttling"),
            disabled_services: read_disabled_services(),
            restore_events: read_events("Application", &restore_query())
                .map(|v| v.iter().filter_map(restore_event).collect()),
            restore_points: read_restore_points(),
            checks: crate::repair::Saved::load(),
            read_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0),
            boot_options: Err(BOOT_OPTIONS_NEED_ADMIN.into()),
            update_hold: read_update_hold(),
            uac: read_uac(),
            os_build: read_os_build(),
            ipv6_disabled: read_dword(TCPIP6_PARAMETERS, "DisabledComponents"),
            system_path: read_system_path(),
            hosts: read_hosts(),
        }
    }
}

fn string_in(key: &RegKey, path: &str, name: &str) -> Result<Option<String>, String> {
    match key.get_value::<String, _>(name) {
        Ok(v) => Ok(Some(v)),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(format!("HKLM\\{path}\\{name}: {e}")),
    }
}

/// The latest of the pause end dates Settings records (ISO strings compare
/// by date when they share the "YYYY-MM-DD" start).
fn read_update_hold() -> Result<UpdateHold, String> {
    let mut pause_until: Option<String> = None;
    if let Some(k) = open(WU_UX_SETTINGS)? {
        for name in ["PauseUpdatesExpiryTime", "PauseQualityUpdatesEndTime", "PauseFeatureUpdatesEndTime"] {
            if let Some(v) = string_in(&k, WU_UX_SETTINGS, name)? {
                if is_iso_date(&v) && pause_until.as_deref().is_none_or(|p| v.as_str() > p) {
                    pause_until = Some(v);
                }
            }
        }
    }
    Ok(UpdateHold { pause_until, no_auto_update: read_dword(WU_POLICY_AU, "NoAutoUpdate")? })
}

/// The machine-wide PATH, unexpanded (REG_EXPAND_SZ keeps %SystemRoot%).
fn read_system_path() -> Result<Option<String>, String> {
    const ENV: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment";
    let Some(k) = open(ENV)? else { return Ok(None) };
    match k.get_raw_value("Path") {
        Ok(v) => {
            let units: Vec<u16> = v.bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            Ok(Some(String::from_utf16_lossy(&units).trim_end_matches('\0').to_string()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("couldn't read the system PATH: {e}")),
    }
}

/// `CurrentBuild` (a string) and `UBR` from the Windows version key.
fn read_os_build() -> Option<(u32, u32)> {
    let k = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", KEY_READ)
        .ok()?;
    let build = k.get_value::<String, _>("CurrentBuild").ok()?.trim().parse().ok()?;
    Some((build, k.get_value::<u32, _>("UBR").ok()?))
}

fn read_uac() -> Result<Uac, String> {
    Ok(Uac {
        enable_lua: read_dword(UAC_POLICY, "EnableLUA")?,
        consent_admin: read_dword(UAC_POLICY, "ConsentPromptBehaviorAdmin")?,
        secure_desktop: read_dword(UAC_POLICY, "PromptOnSecureDesktop")?,
    })
}

/// Starts with "YYYY-MM-DD".
pub(crate) fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 10 && b[4] == b'-' && b[7] == b'-' && [0, 1, 2, 3, 5, 6, 8, 9].iter().all(|&i| b[i].is_ascii_digit())
}

fn local_date(time: &str) -> String {
    match crate::history::unix_from_iso_utc(time) {
        Some(u) => crate::history::format_local_unix(u),
        None => time.get(..10).unwrap_or(time).to_string(),
    }
}

// ---------------------------------------------------------------------------
// Event log
// ---------------------------------------------------------------------------

fn within_days() -> u64 {
    DAYS as u64 * 24 * 3600 * 1000
}

/// XPath for the Service Control Manager failures.
pub fn service_query() -> String {
    format!(
        "*[System[Provider[@Name='Service Control Manager'] and (EventID=7000 or EventID=7001 or EventID=7031 or \
         EventID=7034) and TimeCreated[timediff(@SystemTime) <= {}]]]",
        within_days()
    )
}

/// XPath for Windows Update installation results.
pub fn update_query() -> String {
    format!(
        "*[System[Provider[@Name='Microsoft-Windows-WindowsUpdateClient'] and (EventID=19 or EventID=20) and \
         TimeCreated[timediff(@SystemTime) <= {}]]]",
        within_days()
    )
}

/// Updates Windows installed in the last `days` days (newest first, at most
/// EVENT_CAP). Includes Microsoft Store app updates, which Windows logs the same way.
pub fn installed_updates(days: u32) -> Result<Vec<UpdateResult>, String> {
    let q = format!(
        "*[System[Provider[@Name='Microsoft-Windows-WindowsUpdateClient'] and EventID=19 and \
         TimeCreated[timediff(@SystemTime) <= {}]]]",
        days as u64 * 24 * 3600 * 1000
    );
    read_events("System", &q).map(|v| v.iter().filter_map(update_result).filter(|u| u.installed).collect())
}

/// A service failure from a parsed event; None for other events or no service name.
pub fn service_failure(e: &Event) -> Option<ServiceFailure> {
    if !e.provider.eq_ignore_ascii_case("Service Control Manager") || !matches!(e.id, 7000 | 7001 | 7031 | 7034) {
        return None;
    }
    let service = e.field("param1")?.trim();
    if service.is_empty() {
        return None;
    }
    Some(ServiceFailure { service: service.to_string(), id: e.id, time: e.time.clone() })
}

/// An update result from a parsed event; None for other events or no title.
pub fn update_result(e: &Event) -> Option<UpdateResult> {
    if !e.provider.eq_ignore_ascii_case("Microsoft-Windows-WindowsUpdateClient") || !matches!(e.id, 19 | 20) {
        return None;
    }
    let title = e.field("updateTitle")?.trim();
    if title.is_empty() {
        return None;
    }
    let installed = e.id == 19;
    let error = if installed { None } else { e.field("errorCode").map(str::trim).filter(|s| !s.is_empty()) };
    Some(UpdateResult { title: title.to_string(), installed, error: error.map(str::to_string), time: e.time.clone() })
}

/// Run an XPath query on the System log. Newest first, at most EVENT_CAP.
fn read_events(channel_name: &str, query: &str) -> Result<Vec<Event>, String> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml,
        EVT_HANDLE,
    };
    let channel: Vec<u16> = channel_name.encode_utf16().chain([0]).collect();
    let q: Vec<u16> = query.encode_utf16().chain([0]).collect();
    // SAFETY: valid NUL-terminated strings; session 0 = local.
    let h = unsafe { EvtQuery(0, channel.as_ptr(), q.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection) };
    if h == 0 {
        return Err(format!("Couldn't query the {channel_name} event log ({})", std::io::Error::last_os_error()));
    }
    let mut out = Vec::new();
    let mut buf: Vec<u16> = vec![0; 16 * 1024];
    let render = |ev: EVT_HANDLE, buf: &mut Vec<u16>, used: &mut u32| {
        let mut count = 0u32;
        // SAFETY: buffer of buf.len() u16s; size passed in bytes.
        let r = unsafe {
            EvtRender(0, ev, EvtRenderEventXml, (buf.len() * 2) as u32, buf.as_mut_ptr() as *mut _, used, &mut count)
        };
        r != 0
    };
    'outer: loop {
        let mut events: [EVT_HANDLE; 32] = [0; 32];
        let mut got = 0u32;
        // SAFETY: valid query handle and array of 32 handles.
        if unsafe { EvtNext(h, 32, events.as_mut_ptr(), 2000, 0, &mut got) } == 0 {
            break;
        }
        for (i, &ev) in events[..got as usize].iter().enumerate() {
            let mut used = 0u32;
            let mut ok = render(ev, &mut buf, &mut used);
            if !ok && (used as usize) / 2 > buf.len() && used < 4 * 1024 * 1024 {
                buf.resize(used as usize / 2 + 1, 0);
                ok = render(ev, &mut buf, &mut used);
            }
            if ok {
                let n = (used as usize / 2).min(buf.len());
                let xml = String::from_utf16_lossy(&buf[..n]);
                out.extend(parse(xml.trim_end_matches('\0')));
            }
            // SAFETY: handle from EvtNext.
            unsafe { EvtClose(ev) };
            if out.len() >= EVENT_CAP {
                for &rest in &events[i + 1..got as usize] {
                    // SAFETY: remaining handles from EvtNext, not yet closed.
                    unsafe { EvtClose(rest) };
                }
                break 'outer;
            }
        }
    }
    // SAFETY: handle from EvtQuery.
    unsafe { EvtClose(h) };
    Ok(out)
}

// ---------------------------------------------------------------------------
// Restore points
// ---------------------------------------------------------------------------

/// How far back restore point events are read.
pub const RESTORE_DAYS: u32 = 180;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreEventKind {
    /// 8194: created (by a program, an installer or Windows Update).
    Created,
    /// 8212: Windows' scheduled restore point.
    Scheduled,
    /// 8216: skipped because one was created recently (Windows' frequency limit).
    Skipped,
}

/// A System Restore event from the Application log (no admin needed).
#[derive(Clone, Debug, PartialEq)]
pub struct RestoreEvent {
    pub kind: RestoreEventKind,
    pub description: String,
    pub time: String,
}

impl RestoreEvent {
    pub fn date(&self) -> String {
        local_date(&self.time)
    }

    pub fn unix(&self) -> Option<u64> {
        crate::history::unix_from_iso_utc(&self.time)
    }

    /// Requested by Warden (its descriptions start with "Warden:").
    pub fn by_warden(&self) -> bool {
        self.description.trim_start().starts_with("Warden:")
    }
}

/// Pure: restore points created, newest first. Windows logs a scheduled point
/// twice (8212 and an 8194 "Scheduled Checkpoint"), so a Scheduled event
/// within two minutes of a Created one is left out.
pub fn created_points(ev: &[RestoreEvent]) -> Vec<&RestoreEvent> {
    let created: Vec<u64> =
        ev.iter().filter(|e| e.kind == RestoreEventKind::Created).filter_map(RestoreEvent::unix).collect();
    ev.iter()
        .filter(|e| match e.kind {
            RestoreEventKind::Created => true,
            RestoreEventKind::Scheduled => e.unix().is_none_or(|t| !created.iter().any(|c| c.abs_diff(t) <= 120)),
            RestoreEventKind::Skipped => false,
        })
        .collect()
}

pub fn restore_query() -> String {
    format!(
        "*[System[Provider[@Name='System Restore'] and (EventID=8194 or EventID=8212 or EventID=8216) and \
         TimeCreated[timediff(@SystemTime) <= {}]]]",
        RESTORE_DAYS as u64 * 24 * 3600 * 1000
    )
}

/// A restore point event; None for other events. 8194 and 8216 carry the
/// process ("#0") and the description ("#1").
pub fn restore_event(e: &Event) -> Option<RestoreEvent> {
    if !e.provider.eq_ignore_ascii_case("System Restore") {
        return None;
    }
    let kind = match e.id {
        8194 => RestoreEventKind::Created,
        8212 => RestoreEventKind::Scheduled,
        8216 => RestoreEventKind::Skipped,
        _ => return None,
    };
    let description = match kind {
        RestoreEventKind::Scheduled => "Scheduled restore point".to_string(),
        _ => e.field("#1").unwrap_or("").trim().to_string(),
    };
    Some(RestoreEvent { kind, description, time: e.time.clone() })
}

/// A restore point that still exists (WMI `SystemRestore`, admin only).
#[derive(Clone, Debug, PartialEq, serde::Deserialize)]
pub struct RestorePoint {
    #[serde(rename = "Seq")]
    pub sequence: u32,
    #[serde(rename = "Description", default)]
    pub description: String,
    /// UTC, ISO 8601.
    #[serde(rename = "Created", default)]
    pub created: String,
}

impl RestorePoint {
    pub fn date(&self) -> String {
        local_date(&self.created)
    }
}

/// WQL for the existing restore points (the class Get-ComputerRestorePoint
/// wraps).
const RESTORE_POINTS_WQL: &str = "SELECT SequenceNumber,Description,CreationTime FROM SystemRestore";

/// Existing restore points, oldest first. Needs administrator rights (the
/// SystemRestore class refuses others); Warden never calls it otherwise.
pub fn read_restore_points() -> Result<Vec<RestorePoint>, String> {
    if !crate::util::is_admin() {
        return Err(RESTORE_POINTS_NEED_ADMIN.into());
    }
    query_restore_points()
}

/// The WMI read itself, without the admin check (30 s deadline).
fn query_restore_points() -> Result<Vec<RestorePoint>, String> {
    let rows = crate::wmi::query(r"root\default", RESTORE_POINTS_WQL, std::time::Duration::from_secs(30))
        .map_err(|e| format!("Windows didn't list the restore points ({e})."))?;
    restore_points_from_rows(&rows)
}

/// Pure: WMI `SystemRestore` rows as restore points, oldest first. The rows
/// are turned into the JSON shape the PowerShell read used to produce
/// (`Seq`, `Description`, `Created` as UTC ISO 8601), so `RestorePoint`
/// parses them as before. A creation time that can't be read fails the whole
/// list, as the PowerShell read did.
pub fn restore_points_from_rows(rows: &[crate::wmi::Row]) -> Result<Vec<RestorePoint>, String> {
    let mut points = rows
        .iter()
        .map(|r| {
            let raw = r.get("CreationTime").and_then(|v| v.as_str()).unwrap_or("");
            let created = cim_datetime_utc(raw)
                .ok_or_else(|| format!("Unexpected restore point list: unreadable creation time \"{raw}\""))?;
            let description = r.get("Description").and_then(|v| v.as_str()).unwrap_or("");
            let shaped = serde_json::json!({
                "Seq": r.get("SequenceNumber").cloned().unwrap_or(serde_json::Value::Null),
                "Description": description,
                "Created": created,
            });
            serde_json::from_value::<RestorePoint>(shaped).map_err(|e| format!("Unexpected restore point list: {e}"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    points.sort_by_key(|p| p.sequence);
    Ok(points)
}

/// Pure: a full CIM DATETIME (`yyyymmddHHMMSS.ffffff+UUU`, UUU = minutes
/// ahead of UTC) as UTC ISO 8601 with seven fraction digits, the format
/// .NET's `ToString('o')` gave (`2026-12-11T22:53:14.0000000Z`). None for
/// intervals, wildcards and anything malformed.
pub fn cim_datetime_utc(s: &str) -> Option<String> {
    let s = s.trim();
    let b = s.as_bytes();
    if b.len() != 25 || b[14] != b'.' || !matches!(b[21], b'+' | b'-') {
        return None;
    }
    let digits = |a: usize, z: usize| -> Option<i64> {
        b[a..z].iter().all(u8::is_ascii_digit).then(|| s[a..z].parse().ok()).flatten()
    };
    let (year, month, day) = (digits(0, 4)?, digits(4, 6)?, digits(6, 8)?);
    let (hour, minute, second) = (digits(8, 10)?, digits(10, 12)?, digits(12, 14)?);
    let micros = digits(15, 21)?;
    let offset = digits(22, 25)? * if b[21] == b'-' { -1 } else { 1 };
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let mdays = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    if year == 0 || !(1..=12).contains(&month) || day == 0 || day > mdays || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's days_from_civil).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
    let days = era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468;
    let unix = days * 86_400 + hour * 3600 + minute * 60 + second - offset * 60;
    // Back to a civil date (civil_from_days).
    let (days, secs) = (unix.div_euclid(86_400), unix.rem_euclid(86_400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    Some(format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}.{:07}Z",
        secs / 3600,
        secs % 3600 / 60,
        secs % 60,
        micros * 10
    ))
}

pub const RESTORE_POINTS_NEED_ADMIN: &str =
    "The list of existing restore points can only be read with administrator rights.";

// ---------------------------------------------------------------------------
// Registry (KEY_READ only)
// ---------------------------------------------------------------------------

fn not_found(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

/// Ok(None) when the key doesn't exist.
fn open(path: &str) -> Result<Option<RegKey>, String> {
    match RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(path, KEY_READ) {
        Ok(k) => Ok(Some(k)),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(format!("HKLM\\{path}: {e}")),
    }
}

fn key_exists(path: &str) -> Result<bool, String> {
    open(path).map(|k| k.is_some())
}

fn dword_in(key: &RegKey, path: &str, name: &str) -> RegDword {
    match key.get_value::<u32, _>(name) {
        Ok(v) => Ok(Some(v)),
        Err(e) if not_found(&e) => Ok(None),
        Err(e) => Err(format!("HKLM\\{path}\\{name}: {e}")),
    }
}

fn read_dword(path: &str, name: &str) -> RegDword {
    match open(path)? {
        Some(k) => dword_in(&k, path, name),
        None => Ok(None),
    }
}

/// Core Windows services that other tuning tools sometimes disable, with
/// Windows' usual start type. The list is fixed: Warden never enumerates
/// services, and no anti-cheat or third-party service is on it.
pub struct CoreService {
    pub name: &'static str,
    pub label: &'static str,
    pub usual: &'static str,
    pub breaks: &'static str,
    /// Only affects Xbox and Game Pass features (Informational).
    pub gaming: bool,
}

pub const CORE_SERVICES: &[CoreService] = &[
    CoreService {
        name: "wuauserv",
        label: "Windows Update",
        usual: "Manual",
        breaks: "Windows can't install updates or security fixes",
        gaming: false,
    },
    CoreService {
        name: "UsoSvc",
        label: "Update Orchestrator Service",
        usual: "Automatic (Delayed Start)",
        breaks: "Windows can't schedule or finish updates",
        gaming: false,
    },
    CoreService {
        name: "BITS",
        label: "Background Intelligent Transfer Service",
        usual: "Manual",
        breaks: "Windows Update and Microsoft Store downloads can fail",
        gaming: false,
    },
    CoreService {
        name: "TrustedInstaller",
        label: "Windows Modules Installer",
        usual: "Manual",
        breaks: "updates and system file repairs can't install",
        gaming: false,
    },
    CoreService {
        name: "CryptSvc",
        label: "Cryptographic Services",
        usual: "Automatic",
        breaks: "signature checks for updates and drivers can fail",
        gaming: false,
    },
    CoreService {
        name: "Schedule",
        label: "Task Scheduler",
        usual: "Automatic",
        breaks: "Windows maintenance and many programs' scheduled tasks don't run",
        gaming: false,
    },
    CoreService {
        name: "EventLog",
        label: "Windows Event Log",
        usual: "Automatic",
        breaks: "Windows stops recording errors, so problems can't be investigated",
        gaming: false,
    },
    CoreService {
        name: "Winmgmt",
        label: "Windows Management Instrumentation",
        usual: "Automatic",
        breaks: "many programs, including Warden, can't read hardware details",
        gaming: false,
    },
    CoreService {
        name: "Audiosrv",
        label: "Windows Audio",
        usual: "Automatic",
        breaks: "there is no sound",
        gaming: false,
    },
    CoreService {
        name: "AudioEndpointBuilder",
        label: "Windows Audio Endpoint Builder",
        usual: "Automatic",
        breaks: "there is no sound",
        gaming: false,
    },
    CoreService {
        name: "mpssvc",
        label: "Windows Defender Firewall",
        usual: "Automatic",
        breaks: "the firewall is off",
        gaming: false,
    },
    CoreService {
        name: "BFE",
        label: "Base Filtering Engine",
        usual: "Automatic",
        breaks: "the firewall and IPsec stop working",
        gaming: false,
    },
    CoreService {
        name: "XblAuthManager",
        label: "Xbox Live Auth Manager",
        usual: "Manual",
        breaks: "Xbox sign-in fails in games from the Xbox app and Game Pass",
        gaming: true,
    },
    CoreService {
        name: "XboxGipSvc",
        label: "Xbox Accessory Management Service",
        usual: "Manual",
        breaks: "Xbox controller updates and settings don't work",
        gaming: true,
    },
];

/// Start value 4 = Disabled.
const SERVICE_DISABLED: u32 = 4;

/// Names (from CORE_SERVICES) whose start type is Disabled. A service that
/// doesn't exist on this edition is skipped.
fn read_disabled_services() -> Result<Vec<&'static str>, String> {
    let mut out = Vec::new();
    for s in CORE_SERVICES {
        let path = format!(r"SYSTEM\CurrentControlSet\Services\{}", s.name);
        if read_dword(&path, "Start")? == Some(SERVICE_DISABLED) {
            out.push(s.name);
        }
    }
    Ok(out)
}

fn read_pending_restart() -> Result<PendingRestart, String> {
    let file_renames = match open(SESSION_MANAGER)? {
        Some(k) => match k.get_value::<Vec<String>, _>("PendingFileRenameOperations") {
            Ok(v) => v.iter().any(|s| !s.trim().is_empty()),
            Err(e) if not_found(&e) => false,
            Err(e) => return Err(format!("PendingFileRenameOperations: {e}")),
        },
        None => false,
    };
    Ok(PendingRestart {
        component_servicing: key_exists(CBS_REBOOT)?,
        windows_update: key_exists(WU_REBOOT)?,
        file_renames,
    })
}

fn read_system_protection() -> Result<SystemProtection, String> {
    let (rp_session_interval, disable_sr) = match open(SYSTEM_RESTORE)? {
        Some(k) => (dword_in(&k, SYSTEM_RESTORE, "RPSessionInterval")?, dword_in(&k, SYSTEM_RESTORE, "DisableSR")?),
        None => (None, None),
    };
    Ok(SystemProtection {
        rp_session_interval,
        disable_sr,
        policy_disable_sr: read_dword(SYSTEM_RESTORE_POLICY, "DisableSR")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RP_8194: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System><Provider Name='System Restore'/><EventID Qualifiers='0'>8194</EventID><TimeCreated SystemTime='2026-12-13T02:47:40.3277663Z'/><Channel>Application</Channel></System><EventData><Data>C:\\WINDOWS\\TiWorker.exe -Embedding</Data><Data>Windows Modules Installer</Data><Binary>00</Binary></EventData></Event>";

    #[test]
    fn restore_events_and_points_parse() {
        let e = crate::probe::events::parse(RP_8194).unwrap();
        let r = restore_event(&e).unwrap();
        assert_eq!(r.kind, RestoreEventKind::Created);
        assert_eq!(r.description, "Windows Modules Installer");
        assert!(!r.by_warden());
        assert!(r.unix().is_some());
        let skip = RP_8194.replace(">8194<", ">8216<").replace("Windows Modules Installer", "Warden: Competitive");
        let r = restore_event(&crate::probe::events::parse(&skip).unwrap()).unwrap();
        assert_eq!(r.kind, RestoreEventKind::Skipped);
        assert!(r.by_warden());
        assert!(restore_event(&crate::probe::events::parse(&RP_8194.replace(">8194<", ">8193<")).unwrap()).is_none());
        assert!(restore_query().contains("8216"));
        let ev = vec![
            RestoreEvent {
                kind: RestoreEventKind::Scheduled,
                description: "Scheduled restore point".into(),
                time: "2026-12-11T22:53:14Z".into(),
            },
            RestoreEvent {
                kind: RestoreEventKind::Created,
                description: "Scheduled Checkpoint".into(),
                time: "2026-12-11T22:53:10Z".into(),
            },
            RestoreEvent {
                kind: RestoreEventKind::Scheduled,
                description: "Scheduled restore point".into(),
                time: "2026-11-01T00:00:00Z".into(),
            },
            RestoreEvent {
                kind: RestoreEventKind::Skipped,
                description: "x".into(),
                time: "2026-11-02T00:00:00Z".into(),
            },
        ];
        let d: Vec<&str> = created_points(&ev).iter().map(|e| e.time.as_str()).collect();
        assert_eq!(d, vec!["2026-12-11T22:53:10Z", "2026-11-01T00:00:00Z"], "one per point, skips left out");

        let row = |seq: u64, desc: Option<&str>, created: &str| -> crate::wmi::Row {
            let mut r = crate::wmi::Row::new();
            r.insert("SequenceNumber".into(), seq.into());
            r.insert("Description".into(), desc.map_or(serde_json::Value::Null, Into::into));
            r.insert("CreationTime".into(), created.into());
            r
        };
        assert_eq!(restore_points_from_rows(&[]), Ok(vec![]));
        let rows = [
            row(13, None, "20261212010000.000000-300"),
            row(12, Some("Scheduled Checkpoint"), "20261211225314.123456+000"),
        ];
        let p = restore_points_from_rows(&rows).unwrap();
        assert_eq!(p.iter().map(|p| p.sequence).collect::<Vec<_>>(), vec![12, 13], "oldest first");
        assert_eq!(p[0].description, "Scheduled Checkpoint");
        assert_eq!(p[0].created, "2026-12-11T22:53:14.1234560Z");
        assert_eq!((p[1].description.as_str(), p[1].created.as_str()), ("", "2026-12-12T06:00:00.0000000Z"));
        assert!(restore_points_from_rows(&[row(1, None, "oops")]).is_err());
        let mut no_seq = row(1, None, "20261211225314.000000+000");
        no_seq.remove("SequenceNumber");
        assert!(restore_points_from_rows(&[no_seq]).is_err());
    }

    #[test]
    fn cim_datetime_to_utc() {
        let c = cim_datetime_utc;
        assert_eq!(c("20261211225314.000000+000").as_deref(), Some("2026-12-11T22:53:14.0000000Z"));
        assert_eq!(c("20261231230000.500000-060").as_deref(), Some("2027-01-01T00:00:00.5000000Z"), "west of UTC");
        assert_eq!(c("20240301003000.000000+060").as_deref(), Some("2024-02-29T23:30:00.0000000Z"), "leap day");
        assert_eq!(c(" 19700101000000.000000+000 ").as_deref(), Some("1970-01-01T00:00:00.0000000Z"));
        for bad in [
            "",
            "2026",
            "20261211225314",
            "00000001000000.000000:000",
            "2026121122****.000000+000",
            "20260230000000.000000+000",
        ] {
            assert_eq!(c(bad), None, "{bad}");
        }
    }

    /// Parity with the old PowerShell read (Get-ComputerRestorePoint), kept
    /// here only for this comparison. Read-only. Run it as administrator to
    /// compare real lists; unelevated both sides must fail (access denied).
    /// `cargo test restore_points_parity -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn restore_points_parity() {
        const OLD_SCRIPT: &str = "$ErrorActionPreference='Stop'; @(Get-ComputerRestorePoint | ForEach-Object { \
                  [pscustomobject]@{ Seq = [uint32]$_.SequenceNumber; Description = [string]$_.Description; \
                  Created = $_.ConvertToDateTime($_.CreationTime).ToUniversalTime().ToString('o') } }) | \
                  ConvertTo-Json -Compress";
        fn parse_old(json: &str) -> Result<Vec<RestorePoint>, String> {
            let t = json.trim();
            if t.is_empty() {
                return Ok(Vec::new());
            }
            if t.starts_with('[') {
                serde_json::from_str(t).map_err(|e| format!("Unexpected restore point list: {e}"))
            } else {
                serde_json::from_str::<RestorePoint>(t)
                    .map(|p| vec![p])
                    .map_err(|e| format!("Unexpected restore point list: {e}"))
            }
        }
        let old = crate::util::powershell_timeout(OLD_SCRIPT, std::time::Duration::from_secs(30))
            .and_then(|out| parse_old(&out));
        let new = query_restore_points();
        println!("admin: {}", crate::util::is_admin());
        println!("old (PowerShell): {old:?}");
        println!("new (WMI):        {new:?}");
        match (&old, &new) {
            // The old list came back in WMI's order; the new one is sorted
            // by sequence number (oldest first, as documented).
            (Ok(o), Ok(n)) => {
                let mut o = o.clone();
                o.sort_by_key(|p| p.sequence);
                assert_eq!(&o, n);
            }
            // Error texts differ (PowerShell's vs WMI's); both must fail.
            (Err(_), Err(_)) => {}
            _ => panic!("one side failed and the other didn't"),
        }
    }

    const SCM_7031: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
        <Provider Name='Service Control Manager' Guid='{555908d1-a6d7-4695-8e1e-26931d2012f4}' \
        EventSourceName='Service Control Manager'/><EventID Qualifiers='49152'>7031</EventID>\
        <Version>0</Version><Level>2</Level><TimeCreated SystemTime='2026-12-05T08:01:02.1234567Z'/></System>\
        <EventData><Data Name='param1'>Contoso Updater Service</Data><Data Name='param2'>1</Data>\
        <Data Name='param3'>60000</Data><Data Name='param4'>1</Data><Data Name='param5'>Restart the service</Data>\
        <Binary>43006F006E0074006F0073006F00</Binary></EventData></Event>";

    const WU_20: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
        <Provider Name='Microsoft-Windows-WindowsUpdateClient' Guid='{945a8954-c147-4acd-923f-40c45405a658}'/>\
        <EventID>20</EventID><Version>1</Version><Level>2</Level>\
        <TimeCreated SystemTime='2026-12-02T03:04:05.0000000Z'/></System><EventData>\
        <Data Name='errorCode'>0x80070643</Data>\
        <Data Name='updateTitle'>2026-11 Security Update for Windows 11 (KB5099999) &amp; more</Data>\
        <Data Name='updateGuid'>{01234567-89ab-cdef-0123-456789abcdef}</Data>\
        <Data Name='updateRevisionNumber'>1</Data><Data Name='serviceGuid'>{00000000-0000-0000-0000-000000000000}</Data>\
        </EventData></Event>";

    #[test]
    fn parses_service_failure() {
        let s = service_failure(&parse(SCM_7031).unwrap()).unwrap();
        assert_eq!(s.service, "Contoso Updater Service");
        assert_eq!(s.id, 7031);
        assert!(!s.start_failure());
        assert!(s.date().starts_with("2026-12-0"), "{}", s.date());
        // Another provider or id is ignored.
        let mut e = parse(SCM_7031).unwrap();
        e.id = 7036;
        assert!(service_failure(&e).is_none());
        e.id = 7000;
        e.data.clear();
        assert!(service_failure(&e).is_none(), "no service name, no failure");
    }

    #[test]
    fn parses_update_failure_and_install() {
        let u = update_result(&parse(WU_20).unwrap()).unwrap();
        assert!(!u.installed);
        assert_eq!(u.error.as_deref(), Some("0x80070643"));
        assert_eq!(u.title, "2026-11 Security Update for Windows 11 (KB5099999) & more");
        let ok = update_result(&parse(&WU_20.replace("<EventID>20<", "<EventID>19<")).unwrap()).unwrap();
        assert!(ok.installed && ok.error.is_none());
    }

    #[test]
    fn queries_name_only_the_listed_events() {
        let s = service_query();
        assert!(s.contains("Provider[@Name='Service Control Manager']"));
        assert!(s.contains("EventID=7034") && s.contains("timediff(@SystemTime) <= 2592000000"));
        assert!(update_query().contains("EventID=19 or EventID=20"));
    }

    #[test]
    fn system_protection_state() {
        let sp = |rp, d, p| SystemProtection { rp_session_interval: rp, disable_sr: d, policy_disable_sr: p };
        assert_eq!(sp(Some(1), None, None).enabled(), Some(true));
        assert_eq!(sp(Some(0), None, None).enabled(), Some(false));
        assert_eq!(sp(Some(1), Some(1), None).enabled(), Some(false));
        assert!(sp(Some(1), None, Some(1)).by_policy());
        assert_eq!(sp(None, Some(0), None).enabled(), None, "nothing says on or off");
    }

    #[test]
    fn reads_this_pc() {
        let h = WinHealth::read();
        match &h.restore_events {
            Ok(v) => {
                println!("restore events: {}", v.len());
                for e in v.iter().take(8) {
                    println!("  {} {:?} {} warden={}", e.date(), e.kind, e.description, e.by_warden());
                }
            }
            Err(e) => println!("restore events: Err({e})"),
        }
        println!("restore points: {:?}", h.restore_points.as_ref().map(Vec::len));
        match installed_updates(365) {
            Ok(u) => {
                println!("installed updates (365 days): {}", u.len());
                for x in u.iter().take(4) {
                    println!("  {} {}", x.date(), x.title);
                }
            }
            Err(e) => println!("installed updates: Err({e})"),
        }
        println!("pending restart: {:?}", h.pending_restart);
        match &h.service_failures {
            Ok(v) => {
                println!("service failures: {}", v.len());
                for s in v.iter().take(40) {
                    println!("  {} {} {}", s.date(), s.id, s.service);
                }
            }
            Err(e) => println!("service failures: Err({e})"),
        }
        match &h.updates {
            Ok(v) => {
                println!("update results: {}", v.len());
                for u in v.iter().take(40) {
                    println!("  {} installed={} {:?} {}", u.date(), u.installed, u.error, u.title);
                }
            }
            Err(e) => println!("updates: Err({e})"),
        }
        println!("system protection: {:?}", h.system_protection);
        println!("Win32PrioritySeparation: {:?}", h.priority_separation);
        println!("SystemResponsiveness: {:?}", h.system_responsiveness);
        println!("GlobalTimerResolutionRequests: {:?}", h.global_timer_resolution);
        println!("boot options: {:?}", h.boot_options);
    }
}
