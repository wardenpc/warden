//! Windows gaming configuration auditor (read-only).
//!
//! `read()` performs blocking, read-only registry queries of documented
//! locations and returns raw values (every part may fail independently);
//! `evaluate()` is pure and turns them into plain-language audit items.
//! Nothing here writes to the registry, enumerates processes or opens handles
//! to other programs. There is no score: the Competitive Readiness score is
//! the only score in Warden.
//!
//! `read_directx_global` / `parse_directx_settings` are SHARED (the Display page
//! also uses them to show the Windows VRR toggle); keep their signatures.

use std::collections::HashMap;

use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ};
use winreg::RegKey;

use crate::display::{self, DisplayReport, FeatureState};
use crate::tweaks::{HagsCaps, Status};

/// Per-user DirectX preferences written by Settings > Display > Graphics.
pub const USER_GPU_PREFS: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
/// Value holding the global options ("SwapEffectUpgradeEnable=1;VRROptimizeEnable=0;").
pub const DIRECTX_GLOBAL_VALUE: &str = "DirectXUserGlobalSettings";

/// Global DirectX options from Settings > Display > Graphics > Advanced/Default settings.
/// `None` = not set (Windows default applies).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DirectXGlobal {
    /// "Optimizations for windowed games" (SwapEffectUpgradeEnable).
    pub windowed_optimizations: Option<bool>,
    /// "Variable refresh rate" (VRROptimizeEnable).
    pub vrr: Option<bool>,
    /// Raw value as stored, for display.
    pub raw: Option<String>,
}

/// Pure parser for the `key=value;` string Windows stores.
pub fn parse_directx_settings(raw: &str) -> DirectXGlobal {
    let mut out = DirectXGlobal { raw: Some(raw.to_string()), ..Default::default() };
    for part in raw.split(';') {
        let Some((k, v)) = part.split_once('=') else { continue };
        let flag = match v.trim() {
            "1" => Some(true),
            "0" => Some(false),
            _ => None,
        };
        match k.trim() {
            "SwapEffectUpgradeEnable" => out.windowed_optimizations = flag,
            "VRROptimizeEnable" => out.vrr = flag,
            _ => {}
        }
    }
    out
}

/// Blocking registry read. Ok(default) when nothing is stored (Windows defaults).
pub fn read_directx_global() -> Result<DirectXGlobal, String> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(USER_GPU_PREFS, KEY_READ) {
        Ok(k) => k,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(DirectXGlobal::default()),
        Err(e) => return Err(format!("Couldn't read DirectX preferences: {e}")),
    };
    match key.get_value::<String, _>(DIRECTX_GLOBAL_VALUE) {
        Ok(s) => Ok(parse_directx_settings(&s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(DirectXGlobal::default()),
        Err(e) => Err(format!("Couldn't read DirectX preferences: {e}")),
    }
}

// ---------------------------------------------------------------------------
// Raw data
// ---------------------------------------------------------------------------

/// HKCU\System\GameConfigStore. Explanation of values used here:
/// GameDVR_FSEBehaviorMode / GameDVR_FSEBehavior = 2 together with
/// GameDVR_HonorUserFSEBehaviorMode = 1 is the widely used "disable fullscreen
/// optimizations globally" combination. `None` = value not present.
pub const GAME_CONFIG_STORE: &str = r"System\GameConfigStore";
/// Compatibility layers (per-app compatibility settings), HKCU and HKLM.
pub const APPCOMPAT_LAYERS: &str = r"Software\Microsoft\Windows NT\CurrentVersion\AppCompatFlags\Layers";
/// Compatibility flag for "Disable fullscreen optimizations".
pub const FSO_DISABLE_FLAG: &str = "DISABLEDXMAXIMIZEDWINDOWEDMODE";
const CURRENT_VERSION: &str = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
/// First Windows 11 22H2 build ("Optimizations for windowed games" appears here).
pub const WIN11_22H2_BUILD: u32 = 22621;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FseValues {
    pub behavior_mode: Option<u32>,
    pub behavior: Option<u32>,
    pub honor_user: Option<u32>,
    pub dxgi_honor: Option<u32>,
}

/// One per-app GPU preference from `USER_GPU_PREFS`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuPref {
    /// Executable file name (path stripped).
    pub app: String,
    /// 0 = let Windows decide, 1 = power saving, 2 = high performance; None = unrecognised.
    pub preference: Option<u32>,
}

/// Game Mode values (HKCU\Software\Microsoft\GameBar). `None` = not stored.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameModeValues {
    /// AutoGameModeEnabled: written by Settings > Gaming > Game Mode.
    pub auto_game_mode: Option<u32>,
    /// AllowAutoGameMode: older companion value.
    pub allow_auto_game_mode: Option<u32>,
}

/// Game Bar capture master switches (Game DVR). `None` = not stored.
/// Not background recording: that is [`read_background_recording`], the
/// only value Warden's `game_dvr_off` switch changes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameDvrValues {
    /// HKCU\System\GameConfigStore\GameDVR_Enabled.
    pub gamedvr_enabled: Option<u32>,
    /// HKCU\...\CurrentVersion\GameDVR\AppCaptureEnabled.
    pub app_capture: Option<u32>,
}

/// One power plan from `powercfg /list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PowerPlan {
    /// Lowercase GUID.
    pub guid: String,
    /// Name as Windows lists it (may be localized).
    pub name: Option<String>,
    /// Marked active (`*`) in the list.
    pub active: bool,
}

impl PowerPlan {
    /// "Balanced" or the GUID when no name is listed.
    pub fn label(&self) -> String {
        self.name.clone().unwrap_or_else(|| self.guid.clone())
    }
}

/// Everything `read()` found. Each part fails independently.
#[derive(Clone, Debug, PartialEq)]
pub struct AuditRaw {
    pub fse: Result<FseValues, String>,
    /// Exe file names with fullscreen optimizations disabled (HKCU).
    pub fso_apps_user: Result<Vec<String>, String>,
    /// Same, machine-wide (HKLM).
    pub fso_apps_machine: Result<Vec<String>, String>,
    pub directx: Result<DirectXGlobal, String>,
    pub gpu_prefs: Result<Vec<GpuPref>, String>,
    /// Windows build number (CurrentBuildNumber), if readable.
    pub windows_build: Option<u32>,
    pub game_mode: Result<GameModeValues, String>,
    /// Background recording, HistoricalCaptureEnabled (see
    /// [`read_background_recording`]); `None` = not stored.
    pub background_recording: Result<Option<u32>, String>,
    /// HwSchMode (hardware-accelerated GPU scheduling); `None` = not stored.
    pub hags: Result<Option<u32>, String>,
    /// Power plans as listed by `powercfg /list` (read-only query).
    pub power_plans: Result<Vec<PowerPlan>, String>,
}

impl AuditRaw {
    /// The active power plan, if the list marks one.
    pub fn active_plan(&self) -> Option<&PowerPlan> {
        self.power_plans.as_ref().ok()?.iter().find(|p| p.active)
    }
}

fn is_not_found(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::NotFound
}

fn read_dword(key: &RegKey, name: &str) -> Result<Option<u32>, String> {
    match key.get_value::<u32, _>(name) {
        Ok(v) => Ok(Some(v)),
        Err(e) if is_not_found(&e) => Ok(None),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

fn read_fse() -> Result<FseValues, String> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(GAME_CONFIG_STORE, KEY_READ) {
        Ok(k) => k,
        Err(e) if is_not_found(&e) => return Ok(FseValues::default()),
        Err(e) => return Err(format!("Couldn't open GameConfigStore: {e}")),
    };
    Ok(FseValues {
        behavior_mode: read_dword(&key, "GameDVR_FSEBehaviorMode")?,
        behavior: read_dword(&key, "GameDVR_FSEBehavior")?,
        honor_user: read_dword(&key, "GameDVR_HonorUserFSEBehaviorMode")?,
        dxgi_honor: read_dword(&key, "GameDVR_DXGIHonorFSEWindowsCompatible")?,
    })
}

/// Pure: file name of a path ("C:\Games\x.exe" -> "x.exe").
pub fn file_name(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).trim().to_string()
}

/// Pure: does a compatibility-layer string disable fullscreen optimizations?
pub fn layer_disables_fso(data: &str) -> bool {
    data.split_whitespace().any(|t| t.eq_ignore_ascii_case(FSO_DISABLE_FLAG))
}

fn read_fso_apps(hive: winreg::HKEY) -> Result<Vec<String>, String> {
    let key = match RegKey::predef(hive).open_subkey_with_flags(APPCOMPAT_LAYERS, KEY_READ) {
        Ok(k) => k,
        Err(e) if is_not_found(&e) => return Ok(Vec::new()),
        Err(e) => return Err(format!("Couldn't read compatibility settings: {e}")),
    };
    let mut out = Vec::new();
    for item in key.enum_values() {
        let (name, value) = item.map_err(|e| format!("Couldn't read compatibility settings: {e}"))?;
        let data = value.to_string();
        if layer_disables_fso(&data) {
            out.push(file_name(&name));
        }
    }
    Ok(out)
}

/// Pure: parse "GpuPreference=N;" (other keys may be present).
pub fn parse_gpu_preference(raw: &str) -> Option<u32> {
    raw.split(';').find_map(|part| {
        let (k, v) = part.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("GpuPreference") {
            v.trim().parse().ok()
        } else {
            None
        }
    })
}

fn read_gpu_prefs() -> Result<Vec<GpuPref>, String> {
    let key = match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(USER_GPU_PREFS, KEY_READ) {
        Ok(k) => k,
        Err(e) if is_not_found(&e) => return Ok(Vec::new()),
        Err(e) => return Err(format!("Couldn't read graphics preferences: {e}")),
    };
    let mut out = Vec::new();
    for item in key.enum_values() {
        let (name, value) = item.map_err(|e| format!("Couldn't read graphics preferences: {e}"))?;
        if name.eq_ignore_ascii_case(DIRECTX_GLOBAL_VALUE) {
            continue;
        }
        let data = value.to_string();
        if !data.to_ascii_lowercase().contains("gpupreference") {
            continue;
        }
        out.push(GpuPref { app: file_name(&name), preference: parse_gpu_preference(&data) });
    }
    Ok(out)
}

/// The Windows build number, e.g. 26200.
pub fn read_windows_build() -> Option<u32> {
    let key = RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey_with_flags(CURRENT_VERSION, KEY_READ).ok()?;
    let s: String = key.get_value("CurrentBuildNumber").ok()?;
    s.trim().parse().ok()
}

const GAME_BAR: &str = r"Software\Microsoft\GameBar";
const GAME_DVR_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\GameDVR";
const GRAPHICS_DRIVERS: &str = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
/// First build with Game Mode (Windows 10 1703).
pub const GAME_MODE_BUILD: u32 = 15063;
/// First build with hardware-accelerated GPU scheduling (Windows 10 2004).
pub const HAGS_BUILD: u32 = 19041;

/// Read one DWORD through the shared read-only helper. A value of another
/// type is an error (shown as "Unable to verify"), never a guess.
pub(crate) fn reg_dword(root: &str, path: &str, name: &str) -> Result<Option<u32>, String> {
    match crate::backup::read_value(root, path, name)? {
        None => Ok(None),
        Some(crate::backup::RegValue::Dword(v)) => Ok(Some(v)),
        Some(crate::backup::RegValue::Sz(_)) => Err(format!("{name}: unexpected text value")),
    }
}

fn read_game_mode() -> Result<GameModeValues, String> {
    Ok(GameModeValues {
        auto_game_mode: reg_dword("HKCU", GAME_BAR, "AutoGameModeEnabled")?,
        allow_auto_game_mode: reg_dword("HKCU", GAME_BAR, "AllowAutoGameMode")?,
    })
}

/// "Record what happened" in Settings > Gaming > Captures.
pub const HISTORICAL_CAPTURE: &str = "HistoricalCaptureEnabled";

/// The one reader of Game Bar's background recording:
/// HKCU\Software\Microsoft\Windows\CurrentVersion\GameDVR\HistoricalCaptureEnabled,
/// the value `tweaks::game_dvr_off` changes. The readiness check, the
/// checklist expectation, the audit row, the tweak's status, the gaming
/// finding and the benchmark context all read it here, and judge it with
/// [`background_recording_state`], so they can't disagree. A value of
/// another type is an error (Unable to verify).
pub fn read_background_recording() -> Result<Option<u32>, String> {
    reg_dword("HKCU", GAME_DVR_KEY, HISTORICAL_CAPTURE)
}

/// The only command this module runs: `powercfg /list`, a read-only query.
pub const POWERCFG_LIST_ARGS: [&str; 1] = ["/list"];

fn read_power_plans() -> Result<Vec<PowerPlan>, String> {
    let out = crate::util::run_hidden("powercfg", &POWERCFG_LIST_ARGS)?;
    let plans = parse_power_list(&out);
    if plans.is_empty() {
        Err("powercfg listed no power plans".into())
    } else {
        Ok(plans)
    }
}

/// Pure: first GUID (8-4-4-4-12 hex) in `s`, as (byte offset, lowercase GUID).
fn find_guid(s: &str) -> Option<(usize, String)> {
    const SHAPE: [usize; 5] = [8, 4, 4, 4, 12];
    let b = s.as_bytes();
    'outer: for start in 0..b.len().saturating_sub(35) {
        let mut pos = start;
        for (i, len) in SHAPE.iter().enumerate() {
            if !b[pos..pos + len].iter().all(u8::is_ascii_hexdigit) {
                continue 'outer;
            }
            pos += len;
            if i < 4 {
                if b[pos] != b'-' {
                    continue 'outer;
                }
                pos += 1;
            }
        }
        return Some((start, s[start..start + 36].to_ascii_lowercase()));
    }
    None
}

/// Pure: parse `powercfg /list` output. Labels are localized, so only the
/// GUID, the name in parentheses after it and the trailing `*` are used.
pub fn parse_power_list(out: &str) -> Vec<PowerPlan> {
    let mut plans = Vec::new();
    for line in out.lines() {
        let Some((at, guid)) = find_guid(line) else { continue };
        let rest = &line[at + 36..];
        let name = match (rest.find('('), rest.rfind(')')) {
            (Some(a), Some(b)) if b > a => Some(rest[a + 1..b].trim().to_string()).filter(|n| !n.is_empty()),
            _ => None,
        };
        let active = rest.trim_end().ends_with('*');
        if !plans.iter().any(|p: &PowerPlan| p.guid == guid) {
            plans.push(PowerPlan { guid, name, active });
        }
    }
    plans
}

/// Blocking, read-only. Each part is isolated: one failure never hides the others.
pub fn read() -> AuditRaw {
    fn guarded<T>(what: &str, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
            .unwrap_or_else(|_| Err(format!("Internal error while reading {what}")))
    }
    AuditRaw {
        fse: guarded("fullscreen settings", read_fse),
        fso_apps_user: guarded("compatibility settings", || read_fso_apps(HKEY_CURRENT_USER)),
        fso_apps_machine: guarded("compatibility settings", || read_fso_apps(HKEY_LOCAL_MACHINE)),
        directx: guarded("DirectX preferences", read_directx_global),
        gpu_prefs: guarded("graphics preferences", read_gpu_prefs),
        windows_build: std::panic::catch_unwind(read_windows_build).ok().flatten(),
        game_mode: guarded("Game Mode", read_game_mode),
        background_recording: guarded("background recording", read_background_recording),
        hags: guarded("GPU scheduling", || reg_dword("HKLM", GRAPHICS_DRIVERS, "HwSchMode")),
        power_plans: guarded("power plans", read_power_plans),
    }
}

// ---------------------------------------------------------------------------
// Evaluation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditLevel {
    /// Matches the Windows default or a sensible choice for this setup.
    Fine,
    /// Worth a look: may not suit this setup.
    Review,
    Informational,
    /// No data yet.
    NotChecked,
    /// Tried but could not be read.
    Unavailable,
}

/// The one state set every audit row uses. Anything that could not be read
/// or is ambiguous is `UnableToVerify`, never `Disabled`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigState {
    Enabled,
    Disabled,
    /// This Windows version (or hardware) does not offer it.
    NotSupported,
    /// Nothing for it to apply to on this system.
    NotApplicable,
    /// Not read yet, could not be read, or the stored values are ambiguous.
    UnableToVerify,
}

impl ConfigState {
    pub fn label(self) -> &'static str {
        match self {
            ConfigState::Enabled => "Enabled",
            ConfigState::Disabled => "Disabled",
            ConfigState::NotSupported => "Not supported",
            ConfigState::NotApplicable => "Not applicable",
            ConfigState::UnableToVerify => "Unable to verify",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Management {
    /// Has a Warden switch on Optimize > Tweaks (tweak id).
    ManagedByWarden(&'static str),
    /// Warden only reports it; change it in Windows.
    InspectOnly,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AuditItem {
    pub id: &'static str,
    pub name: &'static str,
    /// State of the setting named by `name` (see `ConfigState`).
    pub state: ConfigState,
    /// Current value in plain words.
    pub current: String,
    /// Why it matters (or not) on this hardware / setup.
    pub relevance: String,
    pub level: AuditLevel,
    pub recommendation: String,
    pub benefits: &'static str,
    pub drawbacks: &'static str,
    /// Where to change it in Windows.
    pub how_to_change: &'static str,
    pub management: Management,
    /// Listed entries (apps), if any.
    pub entries: Vec<String>,
}

/// The primary monitor as Display Diagnostics reported it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PrimaryDisplay {
    pub label: String,
    pub resolution: Option<(u32, u32)>,
    pub refresh_hz: Option<f64>,
    /// Highest refresh rate Windows offers at the current resolution.
    pub max_refresh_here: Option<f64>,
}

/// What the auditor knows about the displays (from Display Diagnostics).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplaySummary {
    pub monitors: usize,
    /// Distinct GPU names driving displays (None names ignored).
    pub distinct_adapters: usize,
    pub vrr_on: usize,
    pub vrr_off: usize,
    pub vrr_not_supported: usize,
    pub vrr_unknown: usize,
    pub primary: Option<PrimaryDisplay>,
}

impl DisplaySummary {
    pub fn from_report(r: &DisplayReport) -> Self {
        let mut adapters: Vec<String> =
            r.monitors.iter().filter_map(|m| m.adapter.as_ref()).map(|a| a.trim().to_ascii_lowercase()).collect();
        adapters.sort();
        adapters.dedup();
        let count = |s: FeatureState| r.monitors.iter().filter(|m| m.vrr == s).count();
        let primary = r.primary().map(|m| PrimaryDisplay {
            label: display::monitor_label(m),
            resolution: m.resolution,
            refresh_hz: m.refresh_hz,
            max_refresh_here: m.refresh_rates.iter().copied().filter(|r| r.is_finite()).reduce(f64::max),
        });
        DisplaySummary {
            monitors: r.monitors.len(),
            distinct_adapters: adapters.len(),
            vrr_on: count(FeatureState::On),
            vrr_off: count(FeatureState::Off),
            vrr_not_supported: count(FeatureState::NotSupported),
            vrr_unknown: count(FeatureState::Unknown),
            primary,
        }
    }
}

/// Context for `evaluate` (live UI state).
#[derive(Clone, Debug, Default)]
pub struct AuditCtx {
    /// None until Display Diagnostics has a report.
    pub display: Option<DisplaySummary>,
    /// False until the first tweak-status read has finished.
    pub tweaks_loaded: bool,
    pub statuses: HashMap<String, Status>,
    /// The HAGS state the graphics driver reported at the last tweak-status
    /// read (`tweaks::hags_caps_seen`). None: not read yet, or no answer.
    pub hags: Option<HagsCaps>,
}

fn item(id: &'static str, name: &'static str) -> AuditItem {
    AuditItem {
        id,
        name,
        state: ConfigState::UnableToVerify,
        current: String::new(),
        relevance: String::new(),
        level: AuditLevel::NotChecked,
        recommendation: String::new(),
        benefits: "",
        drawbacks: "",
        how_to_change: "",
        management: Management::InspectOnly,
        entries: Vec::new(),
    }
}

fn not_checked(mut it: AuditItem) -> AuditItem {
    it.level = AuditLevel::NotChecked;
    it.state = ConfigState::UnableToVerify;
    it.current = "Not read yet".into();
    it
}

fn unavailable(mut it: AuditItem, err: &str) -> AuditItem {
    it.level = AuditLevel::Unavailable;
    it.state = ConfigState::UnableToVerify;
    it.current = format!("Couldn't be read ({err})");
    it
}

fn dword_txt(v: Option<u32>) -> String {
    v.map(|v| v.to_string()).unwrap_or_else(|| "not set".into())
}

fn eval_fse(raw: Option<&AuditRaw>) -> AuditItem {
    let mut it = item("fso_global", "Fullscreen optimizations (global)");
    it.benefits = "Fullscreen optimizations let games run as an optimised borderless window: fast Alt-Tab, \
        overlays and notifications that work, and on modern Windows latency comparable to exclusive fullscreen.";
    it.drawbacks = "A few older DirectX 9/10/11 games behave better in true exclusive fullscreen \
        (frame pacing, refresh-rate switching). Disabling it globally affects every game, not just those.";
    it.how_to_change = "Per game: right-click the game's .exe > Properties > Compatibility > \"Disable fullscreen \
        optimizations\". There is no supported global switch in current Windows Settings.";
    it.relevance = "Applies to every game that runs in fullscreen mode.".into();
    let Some(raw) = raw else { return not_checked(it) };
    let v = match &raw.fse {
        Ok(v) => v,
        Err(e) => return unavailable(it, e),
    };
    let values = format!(
        "FSEBehaviorMode {}, FSEBehavior {}, HonorUserFSEBehaviorMode {}, DXGIHonorFSEWindowsCompatible {}",
        dword_txt(v.behavior_mode),
        dword_txt(v.behavior),
        dword_txt(v.honor_user),
        dword_txt(v.dxgi_honor)
    );
    let disabled_globally = v.honor_user == Some(1) && (v.behavior_mode == Some(2) || v.behavior == Some(2));
    if *v == FseValues::default() {
        it.level = AuditLevel::Fine;
        it.state = ConfigState::Enabled;
        it.current = "Windows default (no override stored)".into();
        it.recommendation = "Nothing to do. Fullscreen optimizations are generally fine on modern Windows; \
            disable them per game only if that game measurably benefits."
            .into();
    } else if disabled_globally {
        it.level = AuditLevel::Review;
        it.state = ConfigState::Disabled;
        it.current = format!("Turned off globally by a registry override ({values})");
        it.recommendation = "This is a common tweak, but on Windows 10 2004+ / Windows 11 it rarely helps and \
            can cost Alt-Tab speed, overlays and windowed-game features. Consider disabling fullscreen \
            optimizations only for the specific games that benefit."
            .into();
    } else if v.honor_user.unwrap_or(0) == 0 {
        it.level = AuditLevel::Fine;
        it.state = ConfigState::Enabled;
        it.current = format!("Windows decides. No global override is active ({values})");
        it.recommendation = "Nothing to do. Windows stores some of these values by itself.".into();
    } else {
        // Ambiguous combination: not claimed to be on or off.
        it.level = AuditLevel::Informational;
        it.state = ConfigState::UnableToVerify;
        it.current = format!("Custom values are set ({values})");
        it.recommendation = "These values don't match the Windows default or the usual global-disable \
            combination. If you didn't set them on purpose, a tool may have changed them."
            .into();
    }
    it
}

fn eval_fso_apps(raw: Option<&AuditRaw>) -> AuditItem {
    let mut it = item("fso_per_app", "Fullscreen optimizations (per app)");
    it.benefits = "Some older games run with better frame pacing or proper refresh-rate switching in \
        exclusive fullscreen.";
    it.drawbacks = "Slower Alt-Tab and overlays for that game. Windows windowed-game features (Auto HDR, \
        windowed VRR, flip-model upgrades) may not apply to it.";
    it.how_to_change = "Right-click the game's .exe > Properties > Compatibility > untick \"Disable fullscreen \
        optimizations\" (or \"Change settings for all users\" for machine-wide entries).";
    it.relevance = "Affects only the listed programs.".into();
    let Some(raw) = raw else { return not_checked(it) };
    let mut apps: Vec<String> = Vec::new();
    let mut errors: Vec<&str> = Vec::new();
    for part in [&raw.fso_apps_user, &raw.fso_apps_machine] {
        match part {
            Ok(list) => apps.extend(list.iter().cloned()),
            Err(e) => errors.push(e),
        }
    }
    apps.sort_by_key(|a| a.to_ascii_lowercase());
    apps.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    if apps.is_empty() && !errors.is_empty() {
        return unavailable(it, errors[0]);
    }
    if apps.is_empty() {
        it.level = AuditLevel::Fine;
        it.state = ConfigState::Enabled;
        it.current = "No program has fullscreen optimizations disabled".into();
        it.recommendation = "Nothing to do.".into();
    } else {
        it.level = AuditLevel::Informational;
        it.state = ConfigState::Disabled;
        it.current = format!("Disabled for {} program{}", apps.len(), if apps.len() == 1 { "" } else { "s" });
        it.recommendation = "Usually set on purpose for a specific game. Keep it only where it measurably \
            helps. Remove it for games that no longer need it."
            .into();
        it.entries = apps;
    }
    if !errors.is_empty() && it.level != AuditLevel::Unavailable {
        it.current.push_str(" (some entries couldn't be read)");
    }
    it
}

fn eval_windowed(raw: Option<&AuditRaw>) -> AuditItem {
    let mut it = item("windowed_optimizations", "Optimizations for windowed games");
    it.benefits = "Upgrades older DirectX 10/11 games running windowed or borderless to the flip presentation \
        model: lower latency and support for VRR and Auto HDR in a window.";
    it.drawbacks = "A small number of games or overlays/capture tools misbehave with it. Turning it off \
        for those games is possible per app.";
    it.how_to_change = "Settings > System > Display > Graphics > Advanced graphics settings (or \"Change default \
        graphics settings\") > Optimizations for windowed games.";
    let Some(raw) = raw else { return not_checked(it) };
    let old = raw.windows_build.map(|b| b < WIN11_22H2_BUILD);
    it.relevance = match (raw.windows_build, old) {
        (Some(b), Some(true)) => format!("Windows build {b}: this option needs Windows 11 22H2 or newer."),
        (Some(b), _) => {
            format!("Windows build {b}: available. Affects DirectX 10/11 games in windowed or borderless mode.")
        }
        (None, _) => {
            "Available on Windows 11 22H2 or newer. Affects DirectX 10/11 games in windowed or borderless mode.".into()
        }
    };
    let g = match &raw.directx {
        Ok(g) => g,
        Err(e) => return unavailable(it, e),
    };
    if old == Some(true) {
        it.level = AuditLevel::Informational;
        it.state = ConfigState::NotSupported;
        it.current = "Not available on this Windows version".into();
        it.recommendation = "Nothing to do.".into();
        return it;
    }
    match g.windowed_optimizations {
        None => {
            // The default differs between Windows versions, so it is not claimed either way.
            it.level = AuditLevel::Fine;
            it.state = ConfigState::UnableToVerify;
            it.current = "Not set (the Windows default applies, which differs between Windows versions)".into();
            it.recommendation =
                "Nothing to do. Check the setting in Windows if you play mostly in borderless windowed mode.".into();
        }
        Some(true) => {
            it.level = AuditLevel::Fine;
            it.state = ConfigState::Enabled;
            it.current = "On".into();
            it.recommendation = "Nothing to do. Turn it off per game only if that game misbehaves.".into();
        }
        Some(false) => {
            it.level = AuditLevel::Review;
            it.state = ConfigState::Disabled;
            it.current = "Off".into();
            it.recommendation = "If you play older DirectX 11 games in borderless windowed mode, turning this on \
                usually lowers latency. Keep it off if you turned it off to fix a specific problem."
                .into();
        }
    }
    it
}

fn eval_vrr(raw: Option<&AuditRaw>, ctx: &AuditCtx) -> AuditItem {
    let mut it = item("windows_vrr", "Variable refresh rate (Windows option)");
    it.benefits = "Lets DirectX 11 and windowed games that don't support VRR natively use your monitor's \
        variable refresh rate, reducing tearing and stutter below the maximum refresh rate.";
    it.drawbacks = "Rarely, flicker or brightness changes in some games or on some monitors. This is Windows' \
        own VRR helper. It is separate from FreeSync / G-SYNC in your GPU control panel, which must also be on.";
    it.how_to_change = "Settings > System > Display > Graphics > Advanced graphics settings (or \"Change default \
        graphics settings\") > Variable refresh rate. Only shown when Windows detects a VRR-capable display.";
    it.relevance = match &ctx.display {
        None => "Display settings not read yet. Relevance depends on whether your monitor supports VRR.".into(),
        Some(d) => {
            let mut s = if d.monitors == 0 {
                "No active monitor was reported.".to_string()
            } else if d.vrr_on + d.vrr_off > 0 {
                "At least one connected display supports variable refresh rate.".to_string()
            } else if d.vrr_not_supported == d.monitors {
                "Windows reports no VRR support on your displays. This option has no effect there.".to_string()
            } else {
                "VRR support of your displays: unable to verify. Windows has no reliable way to report it.".to_string()
            };
            if d.monitors > 1 {
                s.push_str(" With several monitors, VRR applies to the monitor the game is on, and mixed refresh rates can interfere.");
            }
            s
        }
    };
    let Some(raw) = raw else { return not_checked(it) };
    let g = match &raw.directx {
        Ok(g) => g,
        Err(e) => return unavailable(it, e),
    };
    // Display support is only "verified" when Windows reported On/Off for at least one display.
    let capable = ctx.display.as_ref().map(|d| d.vrr_on + d.vrr_off > 0);
    let none_supported = ctx.display.as_ref().map(|d| d.monitors > 0 && d.vrr_not_supported == d.monitors);
    let (state, value) = match g.vrr {
        None => (ConfigState::UnableToVerify, "Not set (the Windows default applies)"),
        Some(true) => (ConfigState::Enabled, "On"),
        Some(false) => (ConfigState::Disabled, "Off"),
    };
    it.state = state;
    it.current = value.into();
    if none_supported == Some(true) {
        it.level = AuditLevel::Informational;
        it.state = ConfigState::NotApplicable;
        it.current = format!("{value}; no connected display supports VRR");
        it.recommendation = "Nothing to do unless you connect a VRR-capable monitor.".into();
        return it;
    }
    match (g.vrr, capable) {
        // Only judged when a display verifiably supports VRR.
        (Some(false), Some(true)) => {
            it.level = AuditLevel::Review;
            it.recommendation = "Your display supports VRR but Windows' VRR option is off, so DirectX 11 / \
                windowed games may not use it. Consider turning it on (and FreeSync / G-SYNC in the GPU panel)."
                .into();
        }
        (Some(true), _) => {
            it.level = AuditLevel::Fine;
            it.recommendation =
                "Nothing to do. Make sure FreeSync / G-SYNC is also on in your GPU control panel.".into();
        }
        _ => {
            // Display support unknown: say so instead of implying a problem.
            it.level = AuditLevel::Informational;
            if capable != Some(true) {
                it.current.push_str(". Display VRR support: unable to verify");
            }
            it.recommendation = "Check the option in Windows if your monitor supports FreeSync / G-SYNC / \
                Adaptive-Sync and you play in windowed or borderless mode."
                .into();
        }
    }
    it
}

fn pref_word(p: Option<u32>) -> &'static str {
    match p {
        Some(0) => "Let Windows decide",
        Some(1) => "Power saving",
        Some(2) => "High performance",
        _ => "Unrecognised value",
    }
}

fn eval_gpu_prefs(raw: Option<&AuditRaw>, ctx: &AuditCtx) -> AuditItem {
    let mut it = item("gpu_preference", "Per-app GPU preference");
    it.benefits = "On laptops and other systems with two GPUs, makes sure a game runs on the fast GPU \
        (High performance) instead of the integrated one.";
    it.drawbacks = "High performance on battery costs battery life and heat. On single-GPU desktops these \
        entries have no effect.";
    it.how_to_change = "Settings > System > Display > Graphics > choose the app > Options (or the app's GPU \
        setting in the list).";
    let multi = ctx.display.as_ref().map(|d| d.distinct_adapters > 1);
    it.relevance = match multi {
        Some(true) => {
            "More than one GPU drives your displays, so these preferences decide which GPU runs each app.".into()
        }
        Some(false) => "Only one GPU drives your displays (likely a single-GPU desktop). On a laptop with \
            switchable graphics the fast GPU may not drive a display, so these preferences can still matter."
            .into(),
        None => "Mainly relevant on laptops and multi-GPU systems.".into(),
    };
    let Some(raw) = raw else { return not_checked(it) };
    let prefs = match &raw.gpu_prefs {
        Ok(p) => p,
        Err(e) => return unavailable(it, e),
    };
    if prefs.is_empty() {
        it.level = AuditLevel::Fine;
        it.state = ConfigState::NotApplicable;
        it.current = "No per-app preferences set (Windows decides)".into();
        it.recommendation = "Nothing to do on a single-GPU system. On a laptop, set your games to High \
            performance if they run on the integrated GPU."
            .into();
        return it;
    }
    let mut entries: Vec<String> = prefs.iter().map(|p| format!("{}: {}", p.app, pref_word(p.preference))).collect();
    entries.sort_by_key(|e| e.to_ascii_lowercase());
    let power_saving = prefs.iter().filter(|p| p.preference == Some(1)).count();
    it.state = ConfigState::Enabled;
    it.current = format!("{} app{} with a preference", prefs.len(), if prefs.len() == 1 { "" } else { "s" });
    it.entries = entries;
    if power_saving > 0 && multi == Some(true) {
        it.level = AuditLevel::Review;
        it.recommendation = format!(
            "{power_saving} app{} set to Power saving. If any of them is a game, set it to High performance.",
            if power_saving == 1 { " is" } else { "s are" }
        );
    } else {
        it.level = AuditLevel::Informational;
        it.recommendation = "Nothing to do unless a game uses the wrong GPU.".into();
    }
    it
}

fn flag_txt(name: &str, v: Option<u32>) -> String {
    format!("{name} {}", dword_txt(v))
}

/// Pure: Game Mode state from the stored values.
///
/// - Windows before 1703 has no Game Mode: Not supported.
/// - AutoGameModeEnabled (what Settings writes) decides: 1 = Enabled, 0 = Disabled.
/// - Nothing stored: Enabled (Windows' default since 1703).
/// - Only the legacy AllowAutoGameMode = 0, conflicting values (Auto 1 + Allow 0)
///   or values other than 0/1: Unable to verify.
pub fn game_mode_state(v: &GameModeValues, build: Option<u32>) -> (ConfigState, String) {
    if build.is_some_and(|b| b < GAME_MODE_BUILD) {
        return (ConfigState::NotSupported, "Not available on this Windows version".into());
    }
    let values = format!(
        "{}, {}",
        flag_txt("AutoGameModeEnabled", v.auto_game_mode),
        flag_txt("AllowAutoGameMode", v.allow_auto_game_mode)
    );
    let valid = |x: Option<u32>| matches!(x, None | Some(0) | Some(1));
    if !valid(v.auto_game_mode) || !valid(v.allow_auto_game_mode) {
        return (ConfigState::UnableToVerify, format!("Unrecognised values ({values})"));
    }
    match (v.auto_game_mode, v.allow_auto_game_mode) {
        (Some(1), Some(0)) => (ConfigState::UnableToVerify, format!("Conflicting values ({values})")),
        (Some(1), _) => (ConfigState::Enabled, "On".into()),
        (Some(0), _) => (ConfigState::Disabled, "Off".into()),
        (None, Some(0)) => (ConfigState::UnableToVerify, format!("Only a legacy value is stored ({values})")),
        _ => (ConfigState::Enabled, "On (Windows default, nothing stored)".into()),
    }
}

/// Pure: background recording ("Record what happened") from
/// HistoricalCaptureEnabled.
///
/// - 1: Enabled.
/// - 0, or nothing stored (Windows' default): Disabled.
/// - Any other value: Unable to verify, never a guess.
pub fn background_recording_state(v: Option<u32>) -> (ConfigState, String) {
    match v {
        Some(1) => (ConfigState::Enabled, "On".into()),
        Some(0) => (ConfigState::Disabled, "Off".into()),
        None => (ConfigState::Disabled, "Off (Windows default, nothing stored)".into()),
        Some(x) => (ConfigState::UnableToVerify, format!("Unrecognised value ({HISTORICAL_CAPTURE} {x})")),
    }
}

/// Pure: Game Bar capture as a whole (the master switches) from the stored
/// values. Used by the X3D check; background recording is judged by
/// [`background_recording_state`] instead.
///
/// - Values other than 0/1: Unable to verify.
/// - Either value explicitly 0: Disabled (each one turns capture off).
/// - Otherwise Enabled (explicit 1, or nothing stored = Windows' default).
pub fn game_dvr_state(v: &GameDvrValues) -> (ConfigState, String) {
    let values =
        format!("{}, {}", flag_txt("GameDVR_Enabled", v.gamedvr_enabled), flag_txt("AppCaptureEnabled", v.app_capture));
    let valid = |x: Option<u32>| matches!(x, None | Some(0) | Some(1));
    if !valid(v.gamedvr_enabled) || !valid(v.app_capture) {
        return (ConfigState::UnableToVerify, format!("Unrecognised values ({values})"));
    }
    if v.gamedvr_enabled == Some(0) || v.app_capture == Some(0) {
        (ConfigState::Disabled, format!("Off ({values})"))
    } else if v.gamedvr_enabled.is_none() && v.app_capture.is_none() {
        (ConfigState::Enabled, "On (Windows default, nothing stored)".into())
    } else {
        (ConfigState::Enabled, format!("On ({values})"))
    }
}

/// Pure: HAGS state from HwSchMode and, once Warden has read it, the state the
/// graphics driver reports (`tweaks::hags_caps_seen`). A stored value takes
/// effect after a restart, so the driver's running state can differ until then.
pub fn hags_state(v: Option<u32>, build: Option<u32>, caps: Option<HagsCaps>) -> (ConfigState, String) {
    if build.is_some_and(|b| b < HAGS_BUILD) {
        return (ConfigState::NotSupported, "Not available on this Windows version".into());
    }
    if caps.is_some_and(|c| !c.supported) {
        // The tweak keeps showing a stored 2 as applied, so it can be reverted.
        if v == Some(2) {
            return (
                ConfigState::NotSupported,
                "On is stored (HwSchMode 2), but this graphics card's driver doesn't support it, so it has no effect"
                    .into(),
            );
        }
        return (ConfigState::NotSupported, "This graphics card's driver doesn't support it".into());
    }
    // The driver's running state, when the adapters agree on one.
    let running = caps.filter(|c| !c.mixed).map(|c| c.enabled);
    let restart = |stored: bool| if running == Some(!stored) { " (takes effect after the next restart)" } else { "" };
    match v {
        Some(2) => (ConfigState::Enabled, format!("On{}", restart(true))),
        Some(1) => (ConfigState::Disabled, format!("Off{}", restart(false))),
        None => match caps {
            Some(c) if c.mixed => (
                ConfigState::UnableToVerify,
                "Not stored. Your graphics adapters report different states for it".into(),
            ),
            Some(c) => {
                let state = if c.enabled { ConfigState::Enabled } else { ConfigState::Disabled };
                let default = if c.enabled_by_default { "on" } else { "off" };
                let now = match (c.enabled, c.enabled_by_default) {
                    (true, false) => " (on until the next restart)",
                    (false, true) => " (off until the next restart)",
                    _ => "",
                };
                (state, format!("Not stored. Your graphics driver turns it {default} by default{now}"))
            }
            None => (
                ConfigState::UnableToVerify,
                "Not stored. Windows and the GPU driver decide (support depends on the GPU)".into(),
            ),
        },
        Some(n) => (ConfigState::UnableToVerify, format!("Unrecognised value (HwSchMode {n})")),
    }
}

fn eval_hags(raw: Option<&AuditRaw>, ctx: &AuditCtx) -> AuditItem {
    let mut it = item("hags", "Hardware-accelerated GPU scheduling");
    it.management = Management::ManagedByWarden("hags");
    it.benefits = "Lets the GPU manage its own scheduling queue. Required for NVIDIA DLSS Frame Generation. \
        Smoother frame pacing on some systems.";
    it.drawbacks = "Most games show no difference, and results vary by GPU, driver and game. Some combinations \
        stutter or run slightly slower. Needs a restart to change.";
    it.how_to_change = "Settings > System > Display > Graphics > Change default graphics settings > \
        Hardware-accelerated GPU scheduling (or Optimize > Tweaks).";
    it.relevance = "Depends on your GPU and driver. Neither setting is universally better.".into();
    let Some(raw) = raw else { return not_checked(it) };
    let v = match &raw.hags {
        Ok(v) => *v,
        Err(e) => return unavailable(it, e),
    };
    let (state, current) = hags_state(v, raw.windows_build, ctx.hags);
    it.state = state;
    it.current = current;
    it.level = AuditLevel::Informational;
    it.recommendation = if state == ConfigState::NotSupported {
        "Nothing to do.".into()
    } else {
        "Nothing to do unless a specific game or feature needs it changed.".into()
    };
    it
}

fn eval_game_mode(raw: Option<&AuditRaw>) -> AuditItem {
    let mut it = item("game_mode", "Game Mode");
    it.management = Management::ManagedByWarden("game_mode");
    it.benefits = "Windows prioritises the foreground game and holds back Windows Update work and some \
        notifications while you play.";
    it.drawbacks = "Rarely, background apps (streaming, recording) get less CPU time while a game runs.";
    it.how_to_change = "Settings > Gaming > Game Mode (or Optimize > Tweaks).";
    it.relevance = "Applies to every game Windows recognises.".into();
    let Some(raw) = raw else { return not_checked(it) };
    let v = match &raw.game_mode {
        Ok(v) => v,
        Err(e) => return unavailable(it, e),
    };
    let (state, current) = game_mode_state(v, raw.windows_build);
    it.state = state;
    it.current = current;
    (it.level, it.recommendation) = match state {
        ConfigState::Enabled => (AuditLevel::Fine, "Nothing to do. This is Microsoft's default.".to_string()),
        ConfigState::Disabled => (
            AuditLevel::Review,
            "Game Mode is on by default in Windows. Turn it back on unless you turned it off on purpose.".into(),
        ),
        _ => (AuditLevel::Informational, "Check Settings > Gaming > Game Mode.".into()),
    };
    it
}

fn eval_game_dvr(raw: Option<&AuditRaw>) -> AuditItem {
    let mut it = item("game_dvr", "Background recording (Game Bar)");
    it.management = Management::ManagedByWarden("game_dvr_off");
    it.benefits = "Instant replay: Game Bar keeps the last minutes of play so you can save a clip of something \
        that already happened.";
    it.drawbacks = "Records all the time while you play, which costs some GPU encoder time and disk writes.";
    it.how_to_change = "Settings > Gaming > Captures > Record what happened (or the switch in Optimize > Tweaks).";
    it.relevance = "Matters only if you don't use instant replay.".into();
    let Some(raw) = raw else { return not_checked(it) };
    let v = match &raw.background_recording {
        Ok(v) => *v,
        Err(e) => return unavailable(it, e),
    };
    let (state, current) = background_recording_state(v);
    it.state = state;
    it.current = current;
    it.level = match state {
        ConfigState::Disabled => AuditLevel::Fine,
        _ => AuditLevel::Informational,
    };
    it.recommendation = match state {
        ConfigState::Enabled => "Keep it if you use instant replay. Otherwise turn it off in Optimize > Tweaks.",
        ConfigState::Disabled => "Nothing to do.",
        _ => "Check Settings > Gaming > Captures.",
    }
    .into();
    it
}

fn eval_power_plan(raw: Option<&AuditRaw>, ctx: &AuditCtx) -> AuditItem {
    let mut it = item("power_plan", "High-performance power plan");
    it.management = Management::ManagedByWarden("power_plan");
    it.benefits = "Keeps the processor at a higher minimum speed and stops core parking, so clocks respond faster \
        to sudden load. No controlled test of game frame times on current Windows shows a gain.";
    it.drawbacks = "Higher idle power, heat and fan noise, and shorter battery life on laptops. On Ryzen 9 X3D \
        processors with two CCDs it can make games slower, because AMD's driver needs the Balanced plan's core \
        parking.";
    it.how_to_change = "Control Panel > Power Options (or Optimize > Tweaks).";
    it.relevance = "AMD and Intel tune current processors for the Balanced plan. Intel says Core Ultra 200S \
        processors get full performance on Balanced with an up-to-date Windows."
        .into();
    let active = raw.and_then(AuditRaw::active_plan);
    let plan_txt = match (raw.map(|r| &r.power_plans), active) {
        (_, Some(p)) => format!("Active plan: {} ({})", p.label(), p.guid),
        (Some(Err(e)), None) => format!("Active plan couldn't be listed ({e})"),
        (Some(Ok(_)), None) => "Active plan: not marked in the list".to_string(),
        (None, None) => "Active plan: not read yet".to_string(),
    };
    if !ctx.tweaks_loaded {
        let mut it = not_checked(it);
        it.current = format!("Not read yet. {plan_txt}");
        return it;
    }
    match ctx.statuses.get("power_plan").copied().unwrap_or(Status::Unknown) {
        Status::Applied => {
            it.state = ConfigState::Enabled;
            it.level = AuditLevel::Informational;
            it.recommendation = "Keep it if you measured a gain in your games. Otherwise Balanced is the plan AMD \
                and Intel tune for, and it uses less power."
                .into();
        }
        Status::NotApplied => {
            it.state = ConfigState::Disabled;
            it.level = AuditLevel::Fine;
            it.recommendation = "Nothing to do if Balanced is active: it is the plan AMD and Intel tune current \
                processors for."
                .into();
        }
        Status::Partial | Status::Unknown | Status::WindowsDefault | Status::Unsupported => {
            let mut it = unavailable(it, "the active plan couldn't be classified");
            it.current.push_str(&format!(". {plan_txt}"));
            return it;
        }
    }
    it.current = plan_txt;
    it
}

fn eval_primary_display(ctx: &AuditCtx) -> AuditItem {
    let mut it = item("primary_display", "Primary display at its highest refresh rate");
    it.benefits = "Running at the highest refresh rate the monitor offers shows newer frames more often, so \
        motion looks smoother and input feels more direct.";
    it.drawbacks = "Higher refresh rates need more GPU work to fill. Some cables or ports limit the rate.";
    it.how_to_change = "Settings > System > Display > Advanced display > Choose a refresh rate.";
    it.relevance = "Games normally open on the primary display.".into();
    let Some(d) = &ctx.display else {
        let mut it = not_checked(it);
        it.current = "Display settings not read yet".into();
        return it;
    };
    let Some(p) = &d.primary else {
        it.state = ConfigState::NotApplicable;
        it.level = AuditLevel::Informational;
        it.current = "No active display was reported".into();
        it.recommendation = "Nothing to do.".into();
        return it;
    };
    let res = p.resolution.map(display::fmt_res).unwrap_or_else(|| "unknown resolution".into());
    match (p.refresh_hz, p.max_refresh_here) {
        (Some(cur), Some(max)) => {
            it.current = format!(
                "{}: {res} at {} (highest at this resolution: {})",
                p.label,
                display::fmt_hz(cur),
                display::fmt_hz(max)
            );
            if max > cur + display::REFRESH_TOLERANCE_HZ {
                it.state = ConfigState::Disabled;
                it.level = AuditLevel::Review;
                it.recommendation = format!(
                    "Windows runs this display below the highest rate it offers. Choose {} unless you \
                     lowered it on purpose.",
                    display::fmt_hz(max)
                );
            } else {
                it.state = ConfigState::Enabled;
                it.level = AuditLevel::Fine;
                it.recommendation = "Nothing to do.".into();
            }
        }
        (cur, _) => {
            it.state = ConfigState::UnableToVerify;
            it.level = AuditLevel::Informational;
            it.current = match cur {
                Some(c) => {
                    format!("{}: {res} at {}; the available rates weren't reported", p.label, display::fmt_hz(c))
                }
                None => format!("{}: the current refresh rate wasn't reported", p.label),
            };
            it.recommendation = "Check the rate in Windows display settings.".into();
        }
    }
    it
}

/// Pure: build the audit list. `raw` None = registry not read yet.
pub fn evaluate(raw: Option<&AuditRaw>, ctx: &AuditCtx) -> Vec<AuditItem> {
    vec![
        eval_fse(raw),
        eval_fso_apps(raw),
        eval_windowed(raw),
        eval_vrr(raw, ctx),
        eval_gpu_prefs(raw, ctx),
        eval_primary_display(ctx),
        eval_hags(raw, ctx),
        eval_game_mode(raw),
        eval_game_dvr(raw),
        eval_power_plan(raw, ctx),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::Monitor;

    #[test]
    fn parses_flags() {
        let g = parse_directx_settings("SwapEffectUpgradeEnable=1;VRROptimizeEnable=0;");
        assert_eq!(g.windowed_optimizations, Some(true));
        assert_eq!(g.vrr, Some(false));
    }

    #[test]
    fn missing_and_garbage_are_none() {
        let g = parse_directx_settings("AutoHDREnable=1;VRROptimizeEnable=x;;=;");
        assert_eq!(g.windowed_optimizations, None);
        assert_eq!(g.vrr, None);
        assert_eq!(parse_directx_settings(""), DirectXGlobal { raw: Some(String::new()), ..Default::default() });
    }

    fn raw() -> AuditRaw {
        AuditRaw {
            fse: Ok(FseValues::default()),
            fso_apps_user: Ok(vec![]),
            fso_apps_machine: Ok(vec![]),
            directx: Ok(DirectXGlobal::default()),
            gpu_prefs: Ok(vec![]),
            windows_build: Some(26100),
            game_mode: Ok(GameModeValues::default()),
            background_recording: Ok(None),
            hags: Ok(Some(2)),
            power_plans: Ok(parse_power_list(POWER_LIST)),
        }
    }

    const POWER_LIST: &str = "Existing Power Schemes (* Active)\n-----------------------------------\n\
        Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced) *\n\
        Power Scheme GUID: 8C5E7FDA-e8bf-4a96-9a85-a6e23a8c635c  (High performance)\n";

    fn ctx() -> AuditCtx {
        let mut statuses = HashMap::new();
        statuses.insert("hags".to_string(), Status::Applied);
        statuses.insert("game_mode".to_string(), Status::Applied);
        statuses.insert("game_dvr_off".to_string(), Status::NotApplied);
        statuses.insert("power_plan".to_string(), Status::NotApplied);
        AuditCtx { display: None, tweaks_loaded: true, statuses, hags: None }
    }

    fn get<'a>(items: &'a [AuditItem], id: &str) -> &'a AuditItem {
        items.iter().find(|i| i.id == id).unwrap()
    }

    fn mon(adapter: &str, vrr: FeatureState) -> Monitor {
        Monitor { adapter: Some(adapter.into()), vrr, ..Default::default() }
    }

    #[test]
    fn small_parsers() {
        assert_eq!(parse_gpu_preference("GpuPreference=2;"), Some(2));
        assert_eq!(parse_gpu_preference("SwapEffectUpgradeEnable=1;GpuPreference=1;"), Some(1));
        assert_eq!(parse_gpu_preference("GpuPreference=x;"), None);
        assert_eq!(parse_gpu_preference(""), None);
        assert!(layer_disables_fso("~ DISABLEDXMAXIMIZEDWINDOWEDMODE HIGHDPIAWARE"));
        assert!(layer_disables_fso("~ disabledxmaximizedwindowedmode"));
        assert!(!layer_disables_fso("~ HIGHDPIAWARE"));
        assert_eq!(file_name(r"C:\Games\cs2\cs2.exe"), "cs2.exe");
        assert_eq!(file_name("game.exe"), "game.exe");
    }

    const ALL_IDS: [&str; 10] = [
        "fso_global",
        "fso_per_app",
        "windowed_optimizations",
        "windows_vrr",
        "gpu_preference",
        "primary_display",
        "hags",
        "game_mode",
        "game_dvr",
        "power_plan",
    ];

    #[test]
    fn not_checked_without_data() {
        let items = evaluate(None, &AuditCtx::default());
        assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), ALL_IDS);
        assert!(items.iter().all(|i| i.level == AuditLevel::NotChecked), "{items:#?}");
        // Not read yet is never a claim either way.
        assert!(items.iter().all(|i| i.state == ConfigState::UnableToVerify), "{items:#?}");
        // Every item explains itself.
        for i in &items {
            assert!(!i.benefits.is_empty() && !i.drawbacks.is_empty() && !i.how_to_change.is_empty(), "{}", i.id);
        }
    }

    fn failed_raw() -> AuditRaw {
        AuditRaw {
            fse: Err("denied".into()),
            fso_apps_user: Err("denied".into()),
            fso_apps_machine: Err("denied".into()),
            directx: Err("denied".into()),
            gpu_prefs: Err("denied".into()),
            windows_build: None,
            game_mode: Err("denied".into()),
            background_recording: Err("denied".into()),
            hags: Err("denied".into()),
            power_plans: Err("denied".into()),
        }
    }

    #[test]
    fn failures_are_unavailable_never_fine() {
        let mut c = ctx();
        c.statuses.insert("power_plan".into(), Status::Unknown);
        let items = evaluate(Some(&failed_raw()), &c);
        for id in ALL_IDS.iter().filter(|id| **id != "primary_display") {
            let it = get(&items, id);
            assert_eq!(it.level, AuditLevel::Unavailable, "{id}");
            assert_eq!(it.state, ConfigState::UnableToVerify, "{id}");
            assert!(it.current.contains("Couldn't be read"), "{id}: {}", it.current);
        }
    }

    #[test]
    fn unknown_is_never_disabled() {
        // Whatever fails or is missing, no row claims "Disabled".
        let mut c = ctx();
        for status in [Status::Unknown, Status::Partial] {
            c.statuses.insert("power_plan".into(), status);
            for display in [None, Some(DisplaySummary::default())] {
                c.display = display;
                for raw in [None, Some(failed_raw())] {
                    for it in evaluate(raw.as_ref(), &c) {
                        assert_ne!(it.state, ConfigState::Disabled, "{}: {}", it.id, it.current);
                    }
                }
            }
        }
        // Level Unavailable always means Unable to verify.
        for it in evaluate(Some(&failed_raw()), &ctx()) {
            if it.level == AuditLevel::Unavailable {
                assert_eq!(it.state, ConfigState::UnableToVerify, "{}", it.id);
            }
        }
    }

    #[test]
    fn state_labels() {
        assert_eq!(ConfigState::Enabled.label(), "Enabled");
        assert_eq!(ConfigState::Disabled.label(), "Disabled");
        assert_eq!(ConfigState::NotSupported.label(), "Not supported");
        assert_eq!(ConfigState::NotApplicable.label(), "Not applicable");
        assert_eq!(ConfigState::UnableToVerify.label(), "Unable to verify");
    }

    #[test]
    fn defaults_are_fine() {
        let items = evaluate(Some(&raw()), &ctx());
        assert_eq!(get(&items, "fso_global").level, AuditLevel::Fine);
        assert_eq!(get(&items, "fso_per_app").level, AuditLevel::Fine);
        assert_eq!(get(&items, "windowed_optimizations").level, AuditLevel::Fine);
        assert_eq!(get(&items, "gpu_preference").level, AuditLevel::Fine);
        // VRR with no display data and no stored value: informational, not judged.
        assert_eq!(get(&items, "windows_vrr").level, AuditLevel::Informational);
        // No item claims universal optimality.
        for i in &items {
            let t = format!("{} {}", i.current, i.recommendation).to_lowercase();
            assert!(!t.contains("optimal") && !t.contains("always best"), "{}", i.id);
        }
    }

    #[test]
    fn fse_states() {
        let mut r = raw();
        r.fse = Ok(FseValues { behavior_mode: Some(2), behavior: Some(2), honor_user: Some(1), dxgi_honor: Some(1) });
        let it = eval_fse(Some(&r));
        assert_eq!(it.level, AuditLevel::Review);
        assert_eq!(it.state, ConfigState::Disabled);
        assert!(it.current.contains("Turned off globally"));
        // Windows' own stored values (mode 2, honor 0) are not an override.
        r.fse = Ok(FseValues { behavior_mode: Some(2), honor_user: Some(0), ..Default::default() });
        assert_eq!(eval_fse(Some(&r)).level, AuditLevel::Fine);
        assert_eq!(eval_fse(Some(&r)).state, ConfigState::Enabled);
        // Ambiguous custom values: Unable to verify, not Disabled.
        r.fse = Ok(FseValues { behavior_mode: Some(0), honor_user: Some(1), ..Default::default() });
        assert_eq!(eval_fse(Some(&r)).level, AuditLevel::Informational);
        assert_eq!(eval_fse(Some(&r)).state, ConfigState::UnableToVerify);
        r.fse = Ok(FseValues::default());
        assert_eq!(eval_fse(Some(&r)).state, ConfigState::Enabled);
    }

    #[test]
    fn fso_app_list() {
        let mut r = raw();
        r.fso_apps_user = Ok(vec!["b.exe".into(), "A.exe".into()]);
        r.fso_apps_machine = Ok(vec!["a.exe".into()]);
        let it = eval_fso_apps(Some(&r));
        assert_eq!(it.level, AuditLevel::Informational);
        assert_eq!(it.state, ConfigState::Disabled);
        assert_eq!(it.entries, vec!["A.exe".to_string(), "b.exe".to_string()]);
        // One hive failing still lists the other, with a note.
        r.fso_apps_machine = Err("denied".into());
        let it = eval_fso_apps(Some(&r));
        assert_eq!(it.level, AuditLevel::Informational);
        assert!(it.current.contains("couldn't be read"));
        // Nothing found + an error => Unavailable (not "Fine", not "Enabled").
        r.fso_apps_user = Ok(vec![]);
        assert_eq!(eval_fso_apps(Some(&r)).level, AuditLevel::Unavailable);
        assert_eq!(eval_fso_apps(Some(&r)).state, ConfigState::UnableToVerify);
        // Nothing found anywhere => enabled for every program.
        r.fso_apps_machine = Ok(vec![]);
        assert_eq!(eval_fso_apps(Some(&r)).state, ConfigState::Enabled);
    }

    #[test]
    fn windowed_states() {
        let mut r = raw();
        r.directx = Ok(DirectXGlobal { windowed_optimizations: Some(false), ..Default::default() });
        assert_eq!(eval_windowed(Some(&r)).level, AuditLevel::Review);
        assert_eq!(eval_windowed(Some(&r)).state, ConfigState::Disabled);
        r.directx = Ok(DirectXGlobal { windowed_optimizations: Some(true), ..Default::default() });
        assert_eq!(eval_windowed(Some(&r)).level, AuditLevel::Fine);
        assert_eq!(eval_windowed(Some(&r)).state, ConfigState::Enabled);
        // Not stored: the default differs by Windows version => not claimed.
        r.directx = Ok(DirectXGlobal::default());
        assert_eq!(eval_windowed(Some(&r)).state, ConfigState::UnableToVerify);
        r.windows_build = Some(19045);
        let it = eval_windowed(Some(&r));
        assert_eq!(it.level, AuditLevel::Informational);
        assert_eq!(it.state, ConfigState::NotSupported);
        assert!(it.relevance.contains("22H2"));
    }

    #[test]
    fn vrr_uses_display_context() {
        let mut r = raw();
        r.directx = Ok(DirectXGlobal { vrr: Some(false), ..Default::default() });
        let mut c = ctx();
        let report = DisplayReport {
            monitors: vec![mon("GPU A", FeatureState::On), mon("GPU A", FeatureState::Unknown)],
            errors: vec![],
        };
        c.display = Some(DisplaySummary::from_report(&report));
        let it = eval_vrr(Some(&r), &c);
        // Verified capable display + option off => worth a look.
        assert_eq!(it.level, AuditLevel::Review);
        assert_eq!(it.state, ConfigState::Disabled);
        assert!(it.relevance.contains("several monitors"));
        assert!(it.drawbacks.contains("FreeSync"));

        r.directx = Ok(DirectXGlobal { vrr: Some(true), ..Default::default() });
        assert_eq!(eval_vrr(Some(&r), &c).level, AuditLevel::Fine);
        assert_eq!(eval_vrr(Some(&r), &c).state, ConfigState::Enabled);

        let none = DisplayReport { monitors: vec![mon("GPU A", FeatureState::NotSupported)], errors: vec![] };
        c.display = Some(DisplaySummary::from_report(&none));
        r.directx = Ok(DirectXGlobal { vrr: Some(false), ..Default::default() });
        assert_eq!(eval_vrr(Some(&r), &c).level, AuditLevel::Informational);
        assert_eq!(eval_vrr(Some(&r), &c).state, ConfigState::NotApplicable);

        // Unknown display support (what Windows gives today): never "Review";
        // the row says Unable to verify.
        let unk = DisplayReport { monitors: vec![mon("GPU A", FeatureState::Unknown)], errors: vec![] };
        c.display = Some(DisplaySummary::from_report(&unk));
        let it = eval_vrr(Some(&r), &c);
        assert_eq!(it.level, AuditLevel::Informational);
        assert!(it.current.contains("unable to verify"), "{}", it.current);
        assert!(it.relevance.contains("unable to verify"), "{}", it.relevance);
        // Same before Display Diagnostics has a report.
        c.display = None;
        assert_ne!(eval_vrr(Some(&r), &c).level, AuditLevel::Review);
        // Option not stored => state Unable to verify.
        r.directx = Ok(DirectXGlobal::default());
        assert_eq!(eval_vrr(Some(&r), &c).state, ConfigState::UnableToVerify);
    }

    #[test]
    fn gpu_pref_states() {
        let mut r = raw();
        r.gpu_prefs = Ok(vec![
            GpuPref { app: "game.exe".into(), preference: Some(1) },
            GpuPref { app: "browser.exe".into(), preference: Some(2) },
        ]);
        let mut c = ctx();
        // Single GPU desktop => informational.
        let one = DisplayReport {
            monitors: vec![mon("GPU A", FeatureState::On), mon("gpu a", FeatureState::On)],
            errors: vec![],
        };
        c.display = Some(DisplaySummary::from_report(&one));
        assert_eq!(c.display.as_ref().unwrap().distinct_adapters, 1);
        let it = eval_gpu_prefs(Some(&r), &c);
        assert_eq!(it.level, AuditLevel::Informational);
        assert!(it.relevance.contains("single-GPU"));
        assert_eq!(it.entries, vec!["browser.exe: High performance".to_string(), "game.exe: Power saving".to_string()]);
        // Two GPUs + power saving entry => review.
        let two = DisplayReport {
            monitors: vec![mon("GPU A", FeatureState::On), mon("GPU B", FeatureState::On)],
            errors: vec![],
        };
        c.display = Some(DisplaySummary::from_report(&two));
        assert_eq!(eval_gpu_prefs(Some(&r), &c).level, AuditLevel::Review);
        assert_eq!(eval_gpu_prefs(Some(&r), &c).state, ConfigState::Enabled);
        r.gpu_prefs = Ok(vec![]);
        assert_eq!(eval_gpu_prefs(Some(&r), &c).state, ConfigState::NotApplicable);
    }

    #[test]
    fn managed_rows() {
        let items = evaluate(Some(&raw()), &ctx());
        let hags = get(&items, "hags");
        assert_eq!(hags.management, Management::ManagedByWarden("hags"));
        assert_eq!(hags.current, "On");
        assert_eq!(hags.state, ConfigState::Enabled);
        assert_eq!(get(&items, "game_dvr").management, Management::ManagedByWarden("game_dvr_off"));
        assert_eq!(get(&items, "game_mode").management, Management::ManagedByWarden("game_mode"));
        assert_eq!(get(&items, "power_plan").management, Management::ManagedByWarden("power_plan"));
        assert_eq!(get(&items, "primary_display").management, Management::InspectOnly);
    }

    #[test]
    fn game_mode_mapping() {
        let gm = |a: Option<u32>, b: Option<u32>| {
            game_mode_state(&GameModeValues { auto_game_mode: a, allow_auto_game_mode: b }, Some(26100)).0
        };
        assert_eq!(gm(Some(1), None), ConfigState::Enabled);
        assert_eq!(gm(Some(1), Some(1)), ConfigState::Enabled);
        assert_eq!(gm(Some(0), None), ConfigState::Disabled);
        assert_eq!(gm(Some(0), Some(1)), ConfigState::Disabled);
        assert_eq!(gm(None, None), ConfigState::Enabled, "Windows default");
        assert_eq!(gm(None, Some(1)), ConfigState::Enabled);
        // Ambiguous => Unable to verify, never Disabled.
        assert_eq!(gm(None, Some(0)), ConfigState::UnableToVerify);
        assert_eq!(gm(Some(1), Some(0)), ConfigState::UnableToVerify);
        assert_eq!(gm(Some(7), None), ConfigState::UnableToVerify);
        let v = GameModeValues::default();
        assert_eq!(game_mode_state(&v, Some(14393)).0, ConfigState::NotSupported);
        // Unknown build: evaluated normally.
        assert_eq!(game_mode_state(&v, None).0, ConfigState::Enabled);

        let mut r = raw();
        r.game_mode = Ok(GameModeValues { auto_game_mode: Some(0), allow_auto_game_mode: None });
        let it = eval_game_mode(Some(&r));
        assert_eq!((it.state, it.level), (ConfigState::Disabled, AuditLevel::Review));
        r.game_mode = Ok(GameModeValues::default());
        assert_eq!(eval_game_mode(Some(&r)).level, AuditLevel::Fine);
        r.game_mode = Err("denied".into());
        assert_eq!(eval_game_mode(Some(&r)).state, ConfigState::UnableToVerify);
        assert_eq!(eval_game_mode(None).state, ConfigState::UnableToVerify);
    }

    #[test]
    fn game_dvr_mapping() {
        let dvr =
            |a: Option<u32>, b: Option<u32>| game_dvr_state(&GameDvrValues { gamedvr_enabled: a, app_capture: b }).0;
        assert_eq!(dvr(Some(0), Some(0)), ConfigState::Disabled);
        assert_eq!(dvr(Some(0), None), ConfigState::Disabled);
        assert_eq!(dvr(Some(1), Some(0)), ConfigState::Disabled);
        assert_eq!(dvr(Some(1), Some(1)), ConfigState::Enabled);
        assert_eq!(dvr(Some(1), None), ConfigState::Enabled);
        assert_eq!(dvr(None, None), ConfigState::Enabled, "Windows default");
        assert_eq!(dvr(Some(2), Some(0)), ConfigState::UnableToVerify);
    }

    /// 0.8.0 judged the audit row by GameDVR_Enabled / AppCaptureEnabled, so
    /// nothing stored read as "on" while background recording was off.
    #[test]
    fn background_recording_row_judges_historical_capture() {
        let st = |v: Option<u32>| background_recording_state(v).0;
        assert_eq!(st(None), ConfigState::Disabled, "Windows default: off");
        assert_eq!(st(Some(0)), ConfigState::Disabled);
        assert_eq!(st(Some(1)), ConfigState::Enabled);
        assert_eq!(st(Some(2)), ConfigState::UnableToVerify);
        let mut r = raw();
        r.background_recording = Ok(None);
        let it = eval_game_dvr(Some(&r));
        assert_eq!((it.state, it.level), (ConfigState::Disabled, AuditLevel::Fine));
        r.background_recording = Ok(Some(1));
        let it = eval_game_dvr(Some(&r));
        assert_eq!((it.state, it.level), (ConfigState::Enabled, AuditLevel::Informational));
        assert!(it.recommendation.contains("Optimize > Tweaks"));
        r.background_recording = Ok(Some(7));
        assert_eq!(eval_game_dvr(Some(&r)).state, ConfigState::UnableToVerify);
        r.background_recording = Err("denied".into());
        assert_eq!(eval_game_dvr(Some(&r)).state, ConfigState::UnableToVerify);
    }

    #[test]
    fn hags_mapping() {
        assert_eq!(hags_state(Some(2), Some(26100), None).0, ConfigState::Enabled);
        assert_eq!(hags_state(Some(1), Some(26100), None).0, ConfigState::Disabled);
        // Not stored: Windows/driver decide => not claimed as off.
        assert_eq!(hags_state(None, Some(26100), None).0, ConfigState::UnableToVerify);
        assert_eq!(hags_state(Some(5), Some(26100), None).0, ConfigState::UnableToVerify);
        assert_eq!(hags_state(Some(2), Some(18363), None).0, ConfigState::NotSupported);
    }

    #[test]
    fn hags_uses_the_driver_reported_state() {
        let caps = |s, e, d| Some(HagsCaps { supported: s, enabled: e, enabled_by_default: d, mixed: false });
        let (st, txt) = hags_state(Some(1), Some(26100), caps(false, false, false));
        assert_eq!((st, txt.as_str()), (ConfigState::NotSupported, "This graphics card's driver doesn't support it"));
        // A stored 2 the driver can't use: the tweak still shows it (so it can be
        // reverted); the row says it has no effect.
        let (st, txt) = hags_state(Some(2), Some(26100), caps(false, false, false));
        assert_eq!(st, ConfigState::NotSupported);
        assert!(txt.contains("On is stored") && txt.contains("no effect"), "{txt}");
        assert_eq!(hags_state(Some(2), Some(26100), caps(true, true, true)).1, "On");
        assert_eq!(
            hags_state(Some(2), Some(26100), caps(true, false, true)).1,
            "On (takes effect after the next restart)"
        );
        assert_eq!(
            hags_state(Some(1), Some(26100), caps(true, true, true)).1,
            "Off (takes effect after the next restart)"
        );
        let (st, txt) = hags_state(None, Some(26100), caps(true, true, true));
        assert_eq!(
            (st, txt.as_str()),
            (ConfigState::Enabled, "Not stored. Your graphics driver turns it on by default")
        );
        let (st, txt) = hags_state(None, Some(26100), caps(true, false, false));
        assert_eq!(st, ConfigState::Disabled);
        assert_eq!(txt, "Not stored. Your graphics driver turns it off by default");
        assert!(hags_state(None, Some(26100), caps(true, false, true)).1.ends_with("(off until the next restart)"));
        let mixed = Some(HagsCaps { supported: true, enabled: false, enabled_by_default: false, mixed: true });
        assert_eq!(hags_state(None, Some(26100), mixed).0, ConfigState::UnableToVerify);
        assert_eq!(hags_state(Some(2), Some(26100), mixed).1, "On", "no single running state to compare");
        // The audit row reads the caps from the context.
        let mut c = ctx();
        c.hags = caps(false, false, false);
        let mut r = raw();
        r.hags = Ok(None);
        let it = eval_hags(Some(&r), &c);
        assert_eq!((it.state, it.recommendation.as_str()), (ConfigState::NotSupported, "Nothing to do."));
    }

    #[test]
    fn power_plan_row() {
        let r = raw();
        let mut c = ctx();
        let it = eval_power_plan(Some(&r), &c);
        assert_eq!((it.state, it.level), (ConfigState::Disabled, AuditLevel::Fine));
        assert!(it.current.contains("Balanced") && it.current.contains("381b4222"), "{}", it.current);
        c.statuses.insert("power_plan".into(), Status::Applied);
        let it = eval_power_plan(Some(&r), &c);
        // Experimental setting: shown, never presented as the better choice.
        assert_eq!((it.state, it.level), (ConfigState::Enabled, AuditLevel::Informational));
        assert!(it.recommendation.contains("Balanced"), "{}", it.recommendation);
        c.statuses.insert("power_plan".into(), Status::Unknown);
        let it = eval_power_plan(Some(&r), &c);
        assert_eq!((it.state, it.level), (ConfigState::UnableToVerify, AuditLevel::Unavailable));
        c.statuses.remove("power_plan");
        assert_eq!(eval_power_plan(Some(&r), &c).state, ConfigState::UnableToVerify);
        c.tweaks_loaded = false;
        assert_eq!(eval_power_plan(Some(&r), &c).level, AuditLevel::NotChecked);
    }

    #[test]
    fn power_list_parsing() {
        let p = parse_power_list(POWER_LIST);
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].guid, "381b4222-f694-41f0-9685-ff5bb260df2e");
        assert_eq!(p[0].name.as_deref(), Some("Balanced"));
        assert!(p[0].active && !p[1].active);
        assert_eq!(p[1].guid, "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c", "lowercased");
        // Localized labels, no name, no active marker.
        let de = "Energieschemas\nGUID des Energieschemas: 381b4222-f694-41f0-9685-ff5bb260df2e\n";
        let p = parse_power_list(de);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].name, None);
        assert!(!p[0].active);
        assert_eq!(p[0].label(), "381b4222-f694-41f0-9685-ff5bb260df2e");
        assert!(parse_power_list("").is_empty());
        assert!(parse_power_list("381b4222-f694-41f0-9685-ff5bb260df2").is_empty(), "too short");
        // Only a read-only query is ever run.
        assert_eq!(POWERCFG_LIST_ARGS, ["/list"]);
    }

    fn display_with(cur: Option<f64>, rates: Vec<f64>) -> DisplaySummary {
        let m = Monitor {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: Some("TestMon".into()),
            primary: true,
            resolution: Some((2560, 1440)),
            refresh_hz: cur,
            refresh_rates: rates,
            ..Default::default()
        };
        DisplaySummary::from_report(&DisplayReport { monitors: vec![m], errors: vec![] })
    }

    #[test]
    fn primary_display_row() {
        let mut c = ctx();
        c.display = Some(display_with(Some(143.98), vec![60.0, 120.0, 144.0]));
        let it = eval_primary_display(&c);
        // 143.98 vs 144 is the same rate (tolerance), not "below maximum".
        assert_eq!((it.state, it.level), (ConfigState::Enabled, AuditLevel::Fine));
        assert!(it.current.contains("TestMon") && it.current.contains("2560"), "{}", it.current);
        c.display = Some(display_with(Some(60.0), vec![60.0, 144.0]));
        let it = eval_primary_display(&c);
        assert_eq!((it.state, it.level), (ConfigState::Disabled, AuditLevel::Review));
        assert!(it.recommendation.contains("144 Hz"));
        c.display = Some(display_with(Some(60.0), vec![]));
        assert_eq!(eval_primary_display(&c).state, ConfigState::UnableToVerify);
        c.display = Some(display_with(None, vec![60.0]));
        assert_eq!(eval_primary_display(&c).state, ConfigState::UnableToVerify);
        c.display = Some(DisplaySummary::default());
        assert_eq!(eval_primary_display(&c).state, ConfigState::NotApplicable);
        c.display = None;
        assert_eq!(eval_primary_display(&c).level, AuditLevel::NotChecked);
    }

    /// Live, read-only: `cargo test live_audit_read -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_audit_read() {
        let r = read();
        println!("{r:#?}");
        for i in evaluate(Some(&r), &AuditCtx::default()) {
            println!("{:?} {}: {}", i.level, i.name, i.current);
        }
    }
}
