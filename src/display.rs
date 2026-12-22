//! Display diagnostics (read-only).
//!
//! This module implements `collect` and `findings`.
//! Shared types below are used by the Display page, Competitive Readiness and
//! the gaming configuration auditor: change them with care.
//!
//! Rules: documented Win32 display APIs only (QueryDisplayConfig,
//! DisplayConfigGetDeviceInfo with documented request types, EnumDisplaySettingsW,
//! EnumDisplayDevicesW, GetDpiForMonitor...). Never change display settings.
//! Anything that cannot be read is `None` / `FeatureState::Unknown`: never guessed.
//!
//! Notes:
//! - `collect` switches only the *calling thread's* DPI awareness to
//!   per-monitor v2 for the duration of the read (restored afterwards) so that
//!   resolutions and scaling are reported unvirtualised even from a test thread.
//!   This does not touch any display setting.
//! - Per-monitor VRR (FreeSync / G-SYNC) has no documented, reliable Windows API,
//!   so `Monitor::vrr` is always `FeatureState::Unknown` here. Windows' own
//!   "Variable refresh rate" graphics toggle lives in `audit::read_directx_global`.

/// A feature as Windows reports it for one monitor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum FeatureState {
    /// Supported and currently enabled.
    On,
    /// Supported but currently disabled.
    Off,
    /// Windows reports the display does not support it.
    NotSupported,
    /// Could not be determined reliably.
    #[default]
    Unknown,
}

/// One active monitor (a display path Windows is currently driving).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Monitor {
    /// GDI source device name, e.g. `\\.\DISPLAY1` (stable key for this session).
    pub device_name: String,
    /// Monitor name from EDID (e.g. "AW2524HF"), if Windows exposes it.
    pub friendly_name: Option<String>,
    /// Manufacturer decoded from the EDID PnP id (e.g. "Dell"), or the raw id.
    pub manufacturer: Option<String>,
    /// Model / product code when no friendly name exists.
    pub model: Option<String>,
    /// Name of the GPU driving it.
    pub adapter: Option<String>,
    /// "DisplayPort", "HDMI", "Internal", ...
    pub connection: Option<String>,
    pub primary: bool,
    /// Active desktop resolution (pixels).
    pub resolution: Option<(u32, u32)>,
    /// The monitor's preferred (native) mode, if reported.
    pub native_resolution: Option<(u32, u32)>,
    /// Current refresh rate in Hz (fractional rates kept, e.g. 59.94).
    pub refresh_hz: Option<f64>,
    /// Refresh rates Windows offers at the current resolution, ascending.
    pub refresh_rates: Vec<f64>,
    /// Highest refresh rate Windows offers at any resolution, with that resolution.
    pub max_refresh_any: Option<(f64, (u32, u32))>,
    /// Display scaling in percent (100, 125, 150...).
    pub scaling_pct: Option<u32>,
    pub bits_per_color: Option<u32>,
    /// HDR (advanced colour).
    pub hdr: FeatureState,
    /// Variable refresh rate support on this display path, only if reliably detectable.
    pub vrr: FeatureState,
    /// The monitor's device interface path (DISPLAYCONFIG_TARGET_DEVICE_NAME), used to find its EDID.
    pub device_path: Option<String>,
    /// EDID manufacturer and product code as Windows reports them, to check an EDID read elsewhere.
    pub edid_ids: Option<(u16, u16)>,
}

/// Everything Display Diagnostics found.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DisplayReport {
    /// Primary first, then the others in Windows order.
    pub monitors: Vec<Monitor>,
    /// Non-fatal problems (shown to the user; never hidden).
    pub errors: Vec<String>,
}

impl DisplayReport {
    pub fn primary(&self) -> Option<&Monitor> {
        self.monitors.iter().find(|m| m.primary).or(self.monitors.first())
    }
}

/// Status of one finding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Optimal,
    NeedsAttention,
    Informational,
    Unavailable,
}

/// One diagnostic result (e.g. "refresh rate below maximum").
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// Stable id, e.g. "refresh_rate", "resolution", "hdr", "vrr", "mixed_refresh".
    pub id: &'static str,
    /// Index into `DisplayReport::monitors`; None for whole-setup findings.
    pub monitor: Option<usize>,
    pub level: Level,
    pub title: String,
    /// What was found, in plain words.
    pub detail: String,
    /// How to change it in Windows (None when nothing needs doing).
    pub how_to_fix: Option<String>,
}

// ---------------------------------------------------------------------------
// Public helpers (pure)
// ---------------------------------------------------------------------------

/// Rates closer than this are treated as the same (59.94 vs 60, 239.76 vs 240).
pub const REFRESH_TOLERANCE_HZ: f64 = 1.0;

/// Shows the same picture as another monitor (Windows' Duplicate): both then
/// have the same device name and share one mode.
pub fn duplicated(m: &Monitor, all: &[Monitor]) -> bool {
    !m.device_name.is_empty() && all.iter().filter(|o| o.device_name.eq_ignore_ascii_case(&m.device_name)).count() > 1
}

/// Human name for a monitor: EDID name, else manufacturer + model, else device.
pub fn monitor_label(m: &Monitor) -> String {
    if let Some(n) = m.friendly_name.as_deref().filter(|s| !s.trim().is_empty()) {
        return n.to_string();
    }
    match (m.manufacturer.as_deref(), m.model.as_deref()) {
        (Some(mf), Some(md)) => return format!("{mf} {md}"),
        (None, Some(md)) => return md.to_string(),
        (Some(mf), None) => return format!("{mf} display"),
        (None, None) => {}
    }
    let dev = m.device_name.trim_start_matches(r"\\.\").trim();
    if dev.is_empty() {
        "Display".to_string()
    } else {
        dev.to_string()
    }
}

/// "240 Hz", "59.94 Hz".
pub fn fmt_hz(hz: f64) -> String {
    format!("{} Hz", fmt_hz_num(hz))
}

/// "240", "59.94" (no unit).
pub fn fmt_hz_num(hz: f64) -> String {
    if (hz - hz.round()).abs() < 0.005 {
        format!("{}", hz.round() as i64)
    } else {
        let s = format!("{hz:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// "2560 × 1440".
pub fn fmt_res((w, h): (u32, u32)) -> String {
    format!("{w} \u{00D7} {h}")
}

/// Same mode ignoring orientation (a rotated panel reports width/height swapped).
fn same_res(a: (u32, u32), b: (u32, u32)) -> bool {
    a == b || (a.0 == b.1 && a.1 == b.0)
}

fn pixels((w, h): (u32, u32)) -> u64 {
    w as u64 * h as u64
}

/// Decode an EDID manufacturer id as reported by DisplayConfig (bytes 8–9 of the
/// EDID read little-endian, so they are swapped back first). None if not A–Z.
pub fn decode_pnp_id(raw: u16) -> Option<String> {
    let v = raw.swap_bytes();
    if v & 0x8000 != 0 {
        return None;
    }
    let parts = [(v >> 10) & 0x1f, (v >> 5) & 0x1f, v & 0x1f];
    if parts.iter().all(|c| (1..=26).contains(c)) {
        Some(parts.iter().map(|&c| (b'A' + c as u8 - 1) as char).collect())
    } else {
        None
    }
}

/// Friendly manufacturer for common PnP ids; otherwise the raw id.
pub fn manufacturer_name(pnp: &str) -> String {
    let name = match pnp {
        "DEL" => "Dell",
        "AUS" => "ASUS",
        "SAM" | "SEC" => "Samsung",
        "GSM" => "LG",
        "BNQ" => "BenQ",
        "AOC" => "AOC",
        "ACR" => "Acer",
        "MSI" => "MSI",
        "GBT" => "Gigabyte",
        "HPN" | "HWP" => "HP",
        "LEN" => "Lenovo",
        "VSC" => "ViewSonic",
        "PHL" => "Philips",
        "SNY" => "Sony",
        "AAA" => "Alienware",
        "IVM" => "iiyama",
        "NEC" => "NEC",
        "SHP" => "Sharp",
        "BOE" => "BOE",
        "AUO" => "AU Optronics",
        "LGD" => "LG Display",
        "CMN" => "Chimei Innolux",
        "APP" => "Apple",
        "MEI" => "Panasonic",
        "XMI" => "Xiaomi",
        "HKC" => "HKC",
        _ => return pnp.to_string(),
    };
    name.to_string()
}

/// HDR from the bits of DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO (before Windows
/// 11 24H2). wingdi.h: bit 0 "a type of advanced color is supported", bit 1 "a
/// type of advanced color is enabled", bit 2 "wide color gamut is enabled".
/// With bit 2 it can be Auto Color Management on an SDR display, so HDR is unknown.
fn classic_hdr(v: u32) -> FeatureState {
    match (v & 0b001 != 0, v & 0b010 != 0, v & 0b100 != 0) {
        (false, _, _) => FeatureState::NotSupported,
        (true, _, true) => FeatureState::Unknown,
        (true, true, false) => FeatureState::On,
        (true, false, false) => FeatureState::Off,
    }
}

/// Label for a DISPLAYCONFIG_VIDEO_OUTPUT_TECHNOLOGY value.
pub fn connection_label(tech: i32) -> Option<&'static str> {
    Some(match tech {
        0 => "VGA",
        1 => "S-Video",
        2 => "Composite",
        3 => "Component",
        4 => "DVI",
        5 => "HDMI",
        6 => "Internal (LVDS)",
        8 => "D-Jpn",
        9 => "SDI",
        10 => "DisplayPort",
        11 => "Internal (eDP)",
        12 => "UDI",
        13 => "Internal (UDI)",
        14 => "SDTV dongle",
        15 => "Miracast (wireless)",
        16 => "Indirect (wired)",
        17 => "Virtual",
        18 => "USB-C (DisplayPort)",
        i32::MIN => "Internal",
        _ => return None,
    })
}

/// A rational refresh rate in Hz, rounded to 0.01. None if absent / nonsense.
fn rational_hz(num: u32, den: u32) -> Option<f64> {
    if num == 0 || den == 0 {
        return None;
    }
    let hz = num as f64 / den as f64;
    (hz.is_finite() && hz > 1.0).then(|| (hz * 100.0).round() / 100.0)
}

/// From a raw mode list (w, h, Hz): rates at `current` (ascending, deduped) and
/// the highest rate anywhere. Among resolutions offering that rate the current
/// one wins, then the native one, then the largest that is not above native
/// (GPU super-resolution modes such as VSR/DSR are listed above native).
/// (refresh rates at the current resolution, highest rate anywhere + its resolution).
type RefreshSummary = (Vec<f64>, Option<(f64, (u32, u32))>);

fn summarise_modes(
    modes: &[(u32, u32, u32)],
    current: Option<(u32, u32)>,
    native: Option<(u32, u32)>,
) -> RefreshSummary {
    let mut here: Vec<u32> = match current {
        Some(cur) => modes.iter().filter(|m| m.2 > 1 && (m.0, m.1) == cur).map(|m| m.2).collect(),
        None => Vec::new(),
    };
    here.sort_unstable();
    here.dedup();
    let valid = || modes.iter().filter(|m| m.2 > 1 && m.0 > 0 && m.1 > 0);
    let max_any = valid().map(|m| m.2).max().map(|top| {
        let at_top: Vec<(u32, u32)> = valid().filter(|m| m.2 == top).map(|m| (m.0, m.1)).collect();
        let pixels = |r: &(u32, u32)| r.0 as u64 * r.1 as u64;
        let not_above_native = |r: &&(u32, u32)| native.is_none_or(|n| pixels(r) <= pixels(&n));
        let res = current
            .filter(|c| at_top.contains(c))
            .or_else(|| native.filter(|n| at_top.contains(n)))
            .or_else(|| at_top.iter().filter(not_above_native).max_by_key(|r| pixels(r)).copied())
            .or_else(|| at_top.iter().min_by_key(|r| pixels(r)).copied())
            .unwrap_or_default();
        (top as f64, res)
    });
    (here.into_iter().map(f64::from).collect(), max_any)
}

// ---------------------------------------------------------------------------
// Findings (pure)
// ---------------------------------------------------------------------------

const REFRESH_FIX: &str = "Settings > System > Display > Advanced display > Choose a refresh rate";
const RESOLUTION_FIX: &str =
    "Settings > System > Display > Display resolution (the entry marked \"Recommended\" is the native resolution)";
const HDR_FIX: &str = "Settings > System > Display > Use HDR (or HDR settings for this display)";

fn finding(
    id: &'static str,
    monitor: Option<usize>,
    level: Level,
    title: impl Into<String>,
    detail: impl Into<String>,
    how_to_fix: Option<String>,
) -> Finding {
    Finding { id, monitor, level, title: title.into(), detail: detail.into(), how_to_fix }
}

fn refresh_finding(i: usize, m: &Monitor) -> Finding {
    let id = "refresh_rate";
    let Some(cur) = m.refresh_hz else {
        return finding(
            id,
            Some(i),
            Level::Unavailable,
            "Refresh rate unavailable",
            "Windows did not report the current refresh rate for this display.",
            None,
        );
    };
    let max_here = m.refresh_rates.iter().copied().fold(None, |a: Option<f64>, r| Some(a.map_or(r, |a| a.max(r))));
    if let Some(mh) = max_here {
        if mh > cur + REFRESH_TOLERANCE_HZ {
            return finding(
                id,
                Some(i),
                Level::NeedsAttention,
                "Refresh rate below maximum",
                format!(
                    "Your display supports {}, but Windows is currently configured for {}.",
                    fmt_hz(mh),
                    fmt_hz(cur)
                ),
                Some(REFRESH_FIX.to_string()),
            );
        }
    }
    if let Some((ma, res)) = m.max_refresh_any {
        if ma > cur + REFRESH_TOLERANCE_HZ {
            let here = match m.resolution {
                Some(r) => {
                    format!("At {} the highest rate Windows offers is {}", fmt_res(r), fmt_hz(max_here.unwrap_or(cur)))
                }
                None => format!(
                    "At the current resolution the highest rate Windows offers is {}",
                    fmt_hz(max_here.unwrap_or(cur))
                ),
            };
            return finding(
                id,
                Some(i),
                Level::Informational,
                "Higher refresh rate available at another resolution",
                format!(
                    "{here}. {} is available at {}. Switching resolution trades sharpness for smoothness \
                     (or the other way round). Pick whichever matters more for the games you play.",
                    fmt_hz(ma),
                    fmt_res(res)
                ),
                Some(format!("Change the resolution first (Settings > System > Display > Display resolution), then {REFRESH_FIX}")),
            );
        }
    }
    if max_here.is_none() && m.max_refresh_any.is_none() {
        return finding(
            id,
            Some(i),
            Level::Unavailable,
            format!("Running at {}", fmt_hz(cur)),
            "Windows did not list the refresh rates this display supports, so Warden can't tell whether a higher one is available.",
            None,
        );
    }
    finding(
        id,
        Some(i),
        Level::Optimal,
        "Running at the highest refresh rate",
        format!(
            "Windows is using {}, the highest rate this display offers on this connection. If it's sold as faster, \
             another input (often DisplayPort) or an overclock option in its own menu may unlock more.",
            fmt_hz(cur)
        ),
        None,
    )
}

fn resolution_finding(i: usize, m: &Monitor) -> Finding {
    let id = "resolution";
    match (m.resolution, m.native_resolution) {
        (Some(cur), Some(native)) if same_res(cur, native) => finding(
            id,
            Some(i),
            Level::Optimal,
            "Native resolution",
            format!("Running at the display's native resolution ({}).", fmt_res(cur)),
            None,
        ),
        (Some(cur), Some(native)) if pixels(cur) > pixels(native) => finding(
            id,
            Some(i),
            Level::Informational,
            "Running above native resolution",
            format!(
                "The desktop is at {} while the display's native resolution is {}. This usually means GPU \
                 super-resolution (AMD VSR / NVIDIA DSR) is rendering more pixels and scaling them down: smoother \
                 edges, but more GPU work and lower frame rates in games that use the desktop resolution.",
                fmt_res(cur),
                fmt_res(native)
            ),
            Some(format!("{RESOLUTION_FIX}. Super-resolution itself is switched in your GPU control panel.")),
        ),
        (Some(cur), Some(native)) => finding(
            id,
            Some(i),
            Level::Informational,
            "Running below native resolution",
            format!(
                "The desktop is at {} while the display's native resolution is {}. Many competitive players use a \
                 lower or stretched resolution on purpose for higher frame rates or bigger targets. The trade-off \
                 is a softer, scaled image on the desktop and in games that follow it.",
                fmt_res(cur),
                fmt_res(native)
            ),
            Some(format!(
                "{RESOLUTION_FIX}. Stretched vs. black bars is chosen in your GPU control panel's scaling options."
            )),
        ),
        (Some(cur), None) => finding(
            id,
            Some(i),
            Level::Unavailable,
            "Native resolution unknown",
            format!("Running at {}; the display did not report its native resolution.", fmt_res(cur)),
            None,
        ),
        (None, _) => finding(
            id,
            Some(i),
            Level::Unavailable,
            "Resolution unavailable",
            "Windows did not report the current resolution for this display.",
            None,
        ),
    }
}

fn hdr_finding(i: usize, m: &Monitor) -> Finding {
    let id = "hdr";
    match m.hdr {
        FeatureState::On => finding(
            id,
            Some(i),
            Level::Informational,
            "HDR is on",
            "Good for games and videos made for HDR. Some competitive players keep it off: SDR games can look \
             washed out or too dim unless Auto HDR or the SDR brightness slider is tuned, and switching modes \
             can cause a brief black screen.",
            Some(HDR_FIX.to_string()),
        ),
        FeatureState::Off => finding(
            id,
            Some(i),
            Level::Optimal,
            "HDR is off",
            "This display supports HDR, but it is off, which is the usual choice for competitive play. Turn it on for \
             games that support HDR if you prefer.",
            None,
        ),
        FeatureState::NotSupported => finding(
            id,
            Some(i),
            Level::Informational,
            "HDR not supported",
            "Windows reports this display (or its connection) does not support HDR. Nothing to change.",
            None,
        ),
        FeatureState::Unknown => finding(
            id,
            Some(i),
            Level::Unavailable,
            "HDR status unavailable",
            "Windows did not report HDR support for this display.",
            None,
        ),
    }
}

fn vrr_finding(i: usize, m: &Monitor) -> Finding {
    let id = "vrr";
    let check = "FreeSync / G-SYNC status must be checked in your GPU's control panel (NVIDIA Control Panel, \
                 AMD Software, Intel Graphics Command Center) and the monitor's on-screen menu.";
    match m.vrr {
        FeatureState::On => {
            finding(id, Some(i), Level::Optimal, "Variable refresh rate active", "VRR is active on this display.", None)
        }
        FeatureState::Off => finding(
            id,
            Some(i),
            Level::Informational,
            "Variable refresh rate off",
            format!("VRR is supported but off on this display. {check}"),
            None,
        ),
        FeatureState::NotSupported => finding(
            id,
            Some(i),
            Level::Informational,
            "Variable refresh rate not supported",
            "This display does not report VRR support.",
            None,
        ),
        FeatureState::Unknown => finding(
            id,
            Some(i),
            Level::Unavailable,
            "FreeSync / G-SYNC not detectable",
            format!("Windows has no reliable way to report this per display. {check}"),
            None,
        ),
    }
}

/// Pure: turn a report into findings (no I/O).
pub fn findings(report: &DisplayReport) -> Vec<Finding> {
    let mut out = Vec::new();
    for (i, m) in report.monitors.iter().enumerate() {
        out.push(refresh_finding(i, m));
        out.push(resolution_finding(i, m));
        out.push(hdr_finding(i, m));
        out.push(vrr_finding(i, m));
    }

    let n = report.monitors.len();
    out.push(if n == 0 {
        finding(
            "display_count",
            None,
            Level::Unavailable,
            "No active displays found",
            "Windows did not report any active display.",
            None,
        )
    } else {
        finding(
            "display_count",
            None,
            Level::Informational,
            if n == 1 { "1 active display".to_string() } else { format!("{n} active displays") },
            if n == 1 {
                "A single display is active.".to_string()
            } else {
                format!("{n} displays are active. The primary display is the one games normally open on.")
            },
            None,
        )
    });

    let rates: Vec<f64> = report.monitors.iter().filter_map(|m| m.refresh_hz).collect();
    if rates.len() >= 2 {
        let min = rates.iter().copied().fold(f64::INFINITY, f64::min);
        let max = rates.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if max - min > REFRESH_TOLERANCE_HZ {
            let list = report
                .monitors
                .iter()
                .filter_map(|m| m.refresh_hz.map(|hz| format!("{} at {}", monitor_label(m), fmt_hz(hz))))
                .collect::<Vec<_>>()
                .join(", ");
            out.push(finding(
                "mixed_refresh",
                None,
                Level::Informational,
                "Displays run at different refresh rates",
                format!(
                    "{list}. This is normal and usually fine, but on some systems video or animated content \
                     playing on the slower screen can cause stutter or uneven frame pacing in a game on the faster one."
                ),
                Some(
                    "If you notice stutter, pause videos on the second screen while gaming, or set both displays to \
                     matching rates (Settings > System > Display > Advanced display)."
                        .to_string(),
                ),
            ));
        } else {
            out.push(finding(
                "mixed_refresh",
                None,
                Level::Optimal,
                "Displays share the same refresh rate",
                format!("All active displays run at about {}.", fmt_hz(max)),
                None,
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Collection (Win32, read-only)
// ---------------------------------------------------------------------------

/// Blocking, read-only. Never panics on missing data; problems go to `errors`.
pub fn collect() -> DisplayReport {
    imp::collect()
}

mod imp {
    use super::*;
    use std::collections::HashMap;
    use std::mem::{size_of, zeroed};
    use std::ptr::{null, null_mut};

    use windows_sys::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_DEVICE_INFO_TYPE, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
        DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO, DISPLAYCONFIG_SOURCE_DEVICE_NAME,
        DISPLAYCONFIG_TARGET_DEVICE_NAME, DISPLAYCONFIG_TARGET_PREFERRED_MODE, QDC_ONLY_ACTIVE_PATHS,
    };
    use windows_sys::Win32::Foundation::{BOOL, ERROR_INSUFFICIENT_BUFFER, ERROR_SUCCESS, LPARAM, LUID, RECT};
    use windows_sys::Win32::Graphics::Gdi::{
        EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetMonitorInfoW, DEVMODEW, DISPLAY_DEVICEW,
        DISPLAY_DEVICE_ATTACHED_TO_DESKTOP, DISPLAY_DEVICE_PRIMARY_DEVICE, ENUM_CURRENT_SETTINGS, HDC, HMONITOR,
        MONITORINFO, MONITORINFOEXW,
    };
    use windows_sys::Win32::UI::HiDpi::{
        GetDpiForMonitor, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, MDT_EFFECTIVE_DPI,
    };

    /// Documented (Windows 11 24H2+) request type DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2.
    const GET_ADVANCED_COLOR_INFO_2: DISPLAYCONFIG_DEVICE_INFO_TYPE = 15;
    /// DISPLAYCONFIG_ADVANCED_COLOR_MODE_HDR.
    const ADVANCED_COLOR_MODE_HDR: i32 = 2;
    const PATH_MODE_IDX_INVALID: u32 = 0xffff_ffff;
    /// DISPLAYCONFIG_MODE_INFO_TYPE_TARGET.
    const MODE_INFO_TYPE_TARGET: i32 = 2;
    const MAX_MODES: u32 = 20_000;

    /// wingdi.h DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 (not in windows-sys 0.59).
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AdvancedColorInfo2 {
        header: DISPLAYCONFIG_DEVICE_INFO_HEADER,
        /// Bits: 0 advancedColorSupported, 1 advancedColorActive, 2 reserved,
        /// 3 advancedColorLimitedByPolicy, 4 highDynamicRangeSupported,
        /// 5 highDynamicRangeUserEnabled, 6 wideColorSupported, 7 wideColorUserEnabled.
        value: u32,
        color_encoding: i32,
        bits_per_color_channel: u32,
        active_color_mode: i32,
    }

    /// Restores the calling thread's previous DPI awareness on drop.
    struct ThreadDpiGuard(DPI_AWARENESS_CONTEXT);

    impl ThreadDpiGuard {
        fn per_monitor() -> Self {
            // SAFETY: affects only this thread; returns null on failure.
            ThreadDpiGuard(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
        }
    }

    impl Drop for ThreadDpiGuard {
        fn drop(&mut self) {
            if !self.0.is_null() {
                // SAFETY: restoring the context returned by the earlier call.
                unsafe { SetThreadDpiAwarenessContext(self.0) };
            }
        }
    }

    fn wide_to_string(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        String::from_utf16_lossy(&buf[..end]).trim().to_string()
    }

    fn short(dev: &str) -> &str {
        dev.trim_start_matches(r"\\.\")
    }

    /// GDI device (\\.\DISPLAYn) as listed by EnumDisplayDevicesW.
    struct GdiDevice {
        name: String,
        adapter: Option<String>,
        primary: bool,
        attached: bool,
    }

    fn enum_gdi_devices() -> Vec<GdiDevice> {
        let mut out = Vec::new();
        for i in 0..64u32 {
            // SAFETY: zeroed POD struct with cb set, as documented.
            let mut dd: DISPLAY_DEVICEW = unsafe { zeroed() };
            dd.cb = size_of::<DISPLAY_DEVICEW>() as u32;
            if unsafe { EnumDisplayDevicesW(null(), i, &mut dd, 0) } == 0 {
                break;
            }
            let adapter = wide_to_string(&dd.DeviceString);
            out.push(GdiDevice {
                name: wide_to_string(&dd.DeviceName),
                adapter: (!adapter.is_empty()).then_some(adapter),
                primary: dd.StateFlags & DISPLAY_DEVICE_PRIMARY_DEVICE != 0,
                attached: dd.StateFlags & DISPLAY_DEVICE_ATTACHED_TO_DESKTOP != 0,
            });
        }
        out
    }

    unsafe extern "system" fn monitor_proc(h: HMONITOR, _dc: HDC, _r: *mut RECT, data: LPARAM) -> BOOL {
        // SAFETY: `data` is the &mut Vec passed by `scaling_by_device`, alive for the call.
        let v = &mut *(data as *mut Vec<HMONITOR>);
        v.push(h);
        1
    }

    /// Effective DPI scaling per GDI device name (upper-cased).
    fn scaling_by_device(errors: &mut Vec<String>) -> HashMap<String, u32> {
        let mut handles: Vec<HMONITOR> = Vec::new();
        // SAFETY: callback only pushes into `handles`, which outlives the call.
        let ok =
            unsafe { EnumDisplayMonitors(null_mut(), null(), Some(monitor_proc), &mut handles as *mut _ as LPARAM) };
        if ok == 0 {
            errors.push("Could not list monitors to read display scaling.".into());
        }
        let mut out = HashMap::new();
        for h in handles {
            // SAFETY: zeroed POD with cbSize set to the EX size, as documented.
            let mut mi: MONITORINFOEXW = unsafe { zeroed() };
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            if unsafe { GetMonitorInfoW(h, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) } == 0 {
                errors.push("Could not read monitor information for display scaling.".into());
                continue;
            }
            let dev = wide_to_string(&mi.szDevice);
            let (mut dx, mut dy) = (0u32, 0u32);
            let hr = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) };
            if hr < 0 || dx == 0 {
                errors.push(format!("{}: could not read display scaling (HRESULT 0x{:08X}).", short(&dev), hr as u32));
                continue;
            }
            out.insert(dev.to_ascii_uppercase(), ((dx as f64) * 100.0 / 96.0).round() as u32);
        }
        out
    }

    /// Active display paths and the mode array they index into.
    fn query_paths() -> Result<(Vec<DISPLAYCONFIG_PATH_INFO>, Vec<DISPLAYCONFIG_MODE_INFO>), String> {
        for _ in 0..5 {
            let (mut np, mut nm) = (0u32, 0u32);
            // SAFETY: out-params are valid u32s.
            let rc = unsafe { GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm) };
            if rc != ERROR_SUCCESS {
                return Err(format!("Could not size the display configuration (error {rc})."));
            }
            // SAFETY: plain-data structs; zeroed is a valid bit pattern.
            let mut paths: Vec<DISPLAYCONFIG_PATH_INFO> = vec![unsafe { zeroed() }; np as usize];
            let mut modes: Vec<DISPLAYCONFIG_MODE_INFO> = vec![unsafe { zeroed() }; nm as usize];
            // SAFETY: arrays are sized to the counts passed in.
            let rc = unsafe {
                QueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    paths.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    null_mut(),
                )
            };
            match rc {
                ERROR_SUCCESS => {
                    paths.truncate(np as usize);
                    modes.truncate(nm as usize);
                    return Ok((paths, modes));
                }
                ERROR_INSUFFICIENT_BUFFER => continue, // topology changed in between; retry
                _ => return Err(format!("Could not read the display configuration (error {rc}).")),
            }
        }
        Err("The display configuration kept changing while being read.".into())
    }

    /// DisplayConfigGetDeviceInfo for a packet type T starting with a header.
    fn device_info<T: Copy>(kind: DISPLAYCONFIG_DEVICE_INFO_TYPE, adapter: LUID, id: u32) -> Result<T, i32> {
        // SAFETY: T is a #[repr(C)] POD packet beginning with DISPLAYCONFIG_DEVICE_INFO_HEADER;
        // the header's size field tells Windows how large the buffer is.
        unsafe {
            let mut packet: T = zeroed();
            let header = &mut packet as *mut T as *mut DISPLAYCONFIG_DEVICE_INFO_HEADER;
            (*header).r#type = kind;
            (*header).size = size_of::<T>() as u32;
            (*header).adapterId = adapter;
            (*header).id = id;
            let rc = DisplayConfigGetDeviceInfo(header);
            if rc == 0 {
                Ok(packet)
            } else {
                Err(rc)
            }
        }
    }

    /// Reads (w, h, Hz) of the current mode, its desktop position and all modes.
    struct Devmodes {
        current: Option<(u32, u32, u32, (i32, i32))>,
        all: Vec<(u32, u32, u32)>,
    }

    fn read_devmodes(device: &str) -> Devmodes {
        let wide = crate::util::wide(device);
        let read = |index: u32| -> Option<DEVMODEW> {
            // SAFETY: zeroed DEVMODEW with dmSize set, as documented; read-only query.
            let mut dm: DEVMODEW = unsafe { zeroed() };
            dm.dmSize = size_of::<DEVMODEW>() as u16;
            (unsafe { EnumDisplaySettingsW(wide.as_ptr(), index, &mut dm) } != 0).then_some(dm)
        };
        let current = read(ENUM_CURRENT_SETTINGS).map(|dm| {
            // SAFETY: display devices fill the display (Anonymous2) arm of the union.
            let pos = unsafe { dm.Anonymous1.Anonymous2.dmPosition };
            (dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency, (pos.x, pos.y))
        });
        let mut all = Vec::new();
        let mut i = 0u32;
        while i < MAX_MODES {
            match read(i) {
                Some(dm) => all.push((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency)),
                None => break,
            }
            i += 1;
        }
        Devmodes { current, all }
    }

    pub fn collect() -> DisplayReport {
        let _dpi = ThreadDpiGuard::per_monitor();
        let mut report = DisplayReport::default();
        let gdi = enum_gdi_devices();
        if gdi.is_empty() {
            report.errors.push("Windows did not list any display devices (graphics adapter names unavailable).".into());
        }
        let scaling = scaling_by_device(&mut report.errors);

        let mut monitors: Vec<Monitor> = Vec::new();
        match query_paths() {
            Ok((paths, modes)) => {
                for p in &paths {
                    monitors.push(path_monitor(p, &modes, &mut report.errors));
                }
            }
            Err(e) => {
                report.errors.push(format!("{e} Falling back to basic display information."));
                for d in gdi.iter().filter(|d| d.attached) {
                    monitors.push(Monitor { device_name: d.name.clone(), ..Default::default() });
                }
            }
        }

        let mut positions: Vec<Option<(i32, i32)>> = Vec::with_capacity(monitors.len());
        for m in monitors.iter_mut() {
            if m.device_name.is_empty() {
                positions.push(None);
                continue;
            }
            let label = short(&m.device_name).to_string();
            let key = m.device_name.to_ascii_uppercase();
            if let Some(d) = gdi.iter().find(|d| d.name.eq_ignore_ascii_case(&m.device_name)) {
                m.adapter = d.adapter.clone();
            }
            m.scaling_pct = scaling.get(&key).copied();
            if m.scaling_pct.is_none() && !scaling.is_empty() {
                report.errors.push(format!("{label}: display scaling not reported."));
            }

            let dm = read_devmodes(&m.device_name);
            match dm.current {
                Some((w, h, hz, pos)) => {
                    if w > 0 && h > 0 {
                        m.resolution = Some((w, h));
                    }
                    if m.refresh_hz.is_none() && hz > 1 {
                        m.refresh_hz = Some(hz as f64);
                    }
                    positions.push(Some(pos));
                }
                None => {
                    report.errors.push(format!("{label}: could not read the current display mode."));
                    positions.push(None);
                }
            }
            if dm.all.is_empty() {
                report.errors.push(format!("{label}: Windows did not list the supported display modes."));
            }
            let (rates, max_any) = summarise_modes(&dm.all, m.resolution, m.native_resolution);
            m.refresh_rates = rates;
            m.max_refresh_any = max_any;
        }

        // Primary: Windows' primary flag, else the display at desktop origin (0,0).
        let flagged = |m: &Monitor| gdi.iter().any(|d| d.primary && d.name.eq_ignore_ascii_case(&m.device_name));
        let idx = monitors
            .iter()
            .position(|m| !m.device_name.is_empty() && flagged(m))
            .or_else(|| positions.iter().position(|p| *p == Some((0, 0))));
        if let Some(i) = idx {
            monitors[i].primary = true;
        }
        monitors.sort_by_key(|m| !m.primary); // stable: others keep Windows order

        report.monitors = monitors;
        report
    }

    fn path_monitor(
        p: &DISPLAYCONFIG_PATH_INFO,
        modes: &[DISPLAYCONFIG_MODE_INFO],
        errors: &mut Vec<String>,
    ) -> Monitor {
        let mut m = Monitor::default();
        let src = &p.sourceInfo;
        let tgt = &p.targetInfo;

        match device_info::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
            src.adapterId,
            src.id,
        ) {
            Ok(s) => m.device_name = wide_to_string(&s.viewGdiDeviceName),
            Err(rc) => errors.push(format!("A display's Windows device name could not be read (error {rc}).")),
        }
        let label = if m.device_name.is_empty() {
            format!("Display target {}", tgt.id)
        } else {
            short(&m.device_name).to_string()
        };

        m.connection = connection_label(tgt.outputTechnology).map(str::to_string);
        match device_info::<DISPLAYCONFIG_TARGET_DEVICE_NAME>(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
            tgt.adapterId,
            tgt.id,
        ) {
            Ok(t) => {
                let friendly = wide_to_string(&t.monitorFriendlyDeviceName);
                let path = wide_to_string(&t.monitorDevicePath);
                if !path.is_empty() {
                    m.device_path = Some(path);
                }
                if !friendly.is_empty() {
                    m.friendly_name = Some(friendly);
                }
                if m.connection.is_none() {
                    m.connection = connection_label(t.outputTechnology).map(str::to_string);
                }
                // SAFETY: reading the plain u32 arm of the flags union.
                let flags = unsafe { t.flags.Anonymous.value };
                let edid_ids_valid = flags & 0b100 != 0;
                if edid_ids_valid {
                    m.edid_ids = Some((t.edidManufactureId, t.edidProductCodeId));
                    let pnp = decode_pnp_id(t.edidManufactureId);
                    m.manufacturer = pnp.as_deref().map(manufacturer_name);
                    if m.friendly_name.is_none() {
                        m.model = Some(format!("{}{:04X}", pnp.unwrap_or_default(), t.edidProductCodeId));
                    }
                }
            }
            Err(rc) => errors.push(format!("{label}: monitor name could not be read (error {rc}).")),
        }

        match device_info::<DISPLAYCONFIG_TARGET_PREFERRED_MODE>(
            DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE,
            tgt.adapterId,
            tgt.id,
        ) {
            Ok(pm) if pm.width > 0 && pm.height > 0 => m.native_resolution = Some((pm.width, pm.height)),
            Ok(_) => errors.push(format!("{label}: the display reported no native resolution.")),
            Err(rc) => errors.push(format!("{label}: native resolution could not be read (error {rc}).")),
        }

        // HDR: prefer the 24H2+ packet (distinguishes HDR from wide-colour / ACM), else the classic one.
        match device_info::<AdvancedColorInfo2>(GET_ADVANCED_COLOR_INFO_2, tgt.adapterId, tgt.id) {
            Ok(c) => {
                let hdr_supported = c.value & (1 << 4) != 0;
                // "On" means HDR is actually active. The user-toggle bit (1 << 5)
                // can be set while HDR is not active, so it is not used here.
                let hdr_enabled = c.active_color_mode == ADVANCED_COLOR_MODE_HDR;
                m.hdr = match (hdr_supported, hdr_enabled) {
                    (true, true) => FeatureState::On,
                    (true, false) => FeatureState::Off,
                    (false, _) => FeatureState::NotSupported,
                };
                if c.bits_per_color_channel > 0 {
                    m.bits_per_color = Some(c.bits_per_color_channel);
                }
            }
            Err(_) => match device_info::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>(
                DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
                tgt.adapterId,
                tgt.id,
            ) {
                Ok(c) => {
                    // SAFETY: reading the plain u32 arm of the bitfield union.
                    let v = unsafe { c.Anonymous.value };
                    m.hdr = classic_hdr(v);
                    if c.bitsPerColorChannel > 0 {
                        m.bits_per_color = Some(c.bitsPerColorChannel);
                    }
                }
                Err(rc) => errors.push(format!("{label}: HDR / colour information could not be read (error {rc}).")),
            },
        }

        // Refresh: the path's rational rate, else the target mode's vSync rate (DEVMODE later).
        m.refresh_hz = rational_hz(tgt.refreshRate.Numerator, tgt.refreshRate.Denominator).or_else(|| {
            // SAFETY: plain u32 arm of the union (QDC_VIRTUAL_MODE_AWARE not requested).
            let idx = unsafe { tgt.Anonymous.modeInfoIdx };
            if idx == PATH_MODE_IDX_INVALID {
                return None;
            }
            let mode = modes.get(idx as usize)?;
            if mode.infoType != MODE_INFO_TYPE_TARGET {
                return None;
            }
            // SAFETY: infoType says this is the targetMode arm.
            let v = unsafe { mode.Anonymous.targetMode.targetVideoSignalInfo.vSyncFreq };
            rational_hz(v.Numerator, v.Denominator)
        });

        m.vrr = FeatureState::Unknown; // no documented, reliable per-monitor source
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(res: (u32, u32), hz: f64, rates: &[f64], max_any: Option<(f64, (u32, u32))>) -> Monitor {
        Monitor {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: Some("TestMon".into()),
            resolution: Some(res),
            native_resolution: Some(res),
            refresh_hz: Some(hz),
            refresh_rates: rates.to_vec(),
            max_refresh_any: max_any,
            ..Default::default()
        }
    }

    fn get<'a>(f: &'a [Finding], id: &str, monitor: Option<usize>) -> &'a Finding {
        f.iter().find(|x| x.id == id && x.monitor == monitor).unwrap_or_else(|| panic!("missing {id}"))
    }

    #[test]
    fn no_monitors() {
        let f = findings(&DisplayReport::default());
        assert_eq!(f.len(), 1);
        assert_eq!(f[0].id, "display_count");
        assert_eq!(f[0].level, Level::Unavailable);
        assert!(DisplayReport::default().primary().is_none());
    }

    #[test]
    fn all_none_monitor() {
        let r = DisplayReport { monitors: vec![Monitor::default()], errors: vec![] };
        let f = findings(&r);
        for id in ["refresh_rate", "resolution", "hdr", "vrr"] {
            assert_eq!(get(&f, id, Some(0)).level, Level::Unavailable, "{id}");
        }
        assert_eq!(get(&f, "display_count", None).level, Level::Informational);
        assert!(f.iter().all(|x| x.id != "mixed_refresh"));
        assert_eq!(monitor_label(&Monitor::default()), "Display");
    }

    #[test]
    fn partial_data() {
        let m = Monitor { resolution: Some((1920, 1080)), refresh_hz: Some(144.0), ..Default::default() };
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec!["x".into()] });
        assert_eq!(get(&f, "refresh_rate", Some(0)).level, Level::Unavailable);
        assert_eq!(get(&f, "resolution", Some(0)).level, Level::Unavailable);
        assert!(get(&f, "resolution", Some(0)).detail.contains("1920 \u{00D7} 1080"));
    }

    #[test]
    fn below_max() {
        let m = mon((1920, 1080), 240.0, &[60.0, 144.0, 240.0, 500.0], Some((500.0, (1920, 1080))));
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec![] });
        let r = get(&f, "refresh_rate", Some(0));
        assert_eq!(r.level, Level::NeedsAttention);
        assert_eq!(r.detail, "Your display supports 500 Hz, but Windows is currently configured for 240 Hz.");
        assert!(r.how_to_fix.as_deref().unwrap().contains("Choose a refresh rate"));
    }

    #[test]
    fn at_max_and_fractional() {
        let m = mon((2560, 1440), 239.76, &[60.0, 144.0, 240.0], Some((240.0, (2560, 1440))));
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec![] });
        assert_eq!(get(&f, "refresh_rate", Some(0)).level, Level::Optimal);
        assert_eq!(get(&f, "resolution", Some(0)).level, Level::Optimal);
        assert_eq!(fmt_hz(59.94), "59.94 Hz");
        assert_eq!(fmt_hz(240.0), "240 Hz");
        assert_eq!(fmt_hz(143.9), "143.9 Hz");
        assert_eq!(rational_hz(60000, 1001), Some(59.94));
        assert_eq!(rational_hz(0, 0), None);
    }

    #[test]
    fn higher_only_at_other_resolution() {
        let m = mon((2560, 1440), 144.0, &[60.0, 144.0], Some((240.0, (1920, 1080))));
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec![] });
        let r = get(&f, "refresh_rate", Some(0));
        assert_eq!(r.level, Level::Informational);
        assert!(r.detail.contains("240 Hz"));
        assert!(r.detail.contains("1920 \u{00D7} 1080"));
    }

    #[test]
    fn resolution_and_hdr() {
        let mut m = mon((1920, 1080), 240.0, &[240.0], None);
        m.native_resolution = Some((2560, 1440));
        m.hdr = FeatureState::On;
        let f = findings(&DisplayReport { monitors: vec![m.clone()], errors: vec![] });
        assert_eq!(get(&f, "resolution", Some(0)).level, Level::Informational);
        assert_eq!(get(&f, "hdr", Some(0)).level, Level::Informational);
        // Rotated panels count as native.
        m.resolution = Some((1440, 2560));
        m.hdr = FeatureState::Off;
        let f = findings(&DisplayReport { monitors: vec![m.clone()], errors: vec![] });
        assert_eq!(get(&f, "resolution", Some(0)).level, Level::Optimal);
        assert_eq!(get(&f, "hdr", Some(0)).level, Level::Optimal);
        m.hdr = FeatureState::NotSupported;
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec![] });
        assert_ne!(get(&f, "hdr", Some(0)).level, Level::NeedsAttention);
        assert_eq!(get(&f, "vrr", Some(0)).level, Level::Unavailable);
    }

    #[test]
    fn multi_monitor() {
        let mut a = mon((2560, 1440), 240.0, &[240.0], None);
        a.primary = true;
        let mut b = mon((1920, 1080), 59.94, &[59.0, 60.0], None);
        b.friendly_name = Some("Side".into());
        let r = DisplayReport { monitors: vec![a.clone(), b], errors: vec![] };
        let f = findings(&r);
        assert_eq!(get(&f, "display_count", None).title, "2 active displays");
        let mixed = get(&f, "mixed_refresh", None);
        assert_eq!(mixed.level, Level::Informational);
        assert!(mixed.detail.contains("Side at 59.94 Hz"));
        assert_eq!(get(&f, "refresh_rate", Some(1)).level, Level::Optimal); // 59.94 vs 60 tolerated
        assert_eq!(r.primary().unwrap().friendly_name.as_deref(), Some("TestMon"));

        let r2 = DisplayReport { monitors: vec![a.clone(), a], errors: vec![] };
        assert_eq!(get(&findings(&r2), "mixed_refresh", None).level, Level::Optimal);
    }

    #[test]
    fn mode_summary() {
        let modes = [
            (1920, 1080, 60),
            (1920, 1080, 240),
            (1920, 1080, 144),
            (1920, 1080, 240),
            (2560, 1440, 144),
            (1280, 720, 240),
            (800, 600, 1),
            (5760, 3240, 240), // GPU super-resolution mode above native
        ];
        let (rates, max_any) = summarise_modes(&modes, Some((2560, 1440)), Some((2560, 1440)));
        assert_eq!(rates, vec![144.0]);
        assert_eq!(max_any, Some((240.0, (1920, 1080))));
        let (rates, max_any) = summarise_modes(&modes, Some((1920, 1080)), Some((1920, 1080)));
        assert_eq!(rates, vec![60.0, 144.0, 240.0]);
        assert_eq!(max_any, Some((240.0, (1920, 1080))));
        // Current resolution preferred when it offers the top rate.
        assert_eq!(summarise_modes(&modes, Some((1280, 720)), None).1, Some((240.0, (1280, 720))));
        assert_eq!(summarise_modes(&[], None, None), (vec![], None));
    }

    #[test]
    fn above_native_resolution() {
        let mut m = mon((2560, 1440), 500.0, &[500.0], None);
        m.native_resolution = Some((1920, 1080));
        let f = findings(&DisplayReport { monitors: vec![m], errors: vec![] });
        let r = get(&f, "resolution", Some(0));
        assert_eq!(r.level, Level::Informational);
        assert_eq!(r.title, "Running above native resolution");
    }

    #[test]
    fn auto_color_management_is_not_called_hdr() {
        assert_eq!(classic_hdr(0b000), FeatureState::NotSupported);
        assert_eq!(classic_hdr(0b001), FeatureState::Off);
        assert_eq!(classic_hdr(0b011), FeatureState::On);
        assert_eq!(classic_hdr(0b111), FeatureState::Unknown, "wide colour: may be an SDR display");
    }

    #[test]
    fn pnp_ids() {
        // "DEL" = 0x10AC in EDID byte order; DisplayConfig reports it byte-swapped.
        assert_eq!(decode_pnp_id(0xAC10).as_deref(), Some("DEL"));
        assert_eq!(manufacturer_name("DEL"), "Dell");
        assert_eq!(manufacturer_name("GSM"), "LG");
        assert_eq!(manufacturer_name("XYZ"), "XYZ");
        assert_eq!(decode_pnp_id(0), None);
        assert_eq!(connection_label(10), Some("DisplayPort"));
        assert_eq!(connection_label(i32::MIN), Some("Internal"));
        assert_eq!(connection_label(-1), None);
    }

    /// Live, read-only: `cargo test live_display -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_display() {
        let r = collect();
        println!("monitors: {}", r.monitors.len());
        for (i, m) in r.monitors.iter().enumerate() {
            println!("[{i}] {:#?}", m);
        }
        println!("errors: {:#?}", r.errors);
        for f in findings(&r) {
            println!("{:?} {:?} {:?}: {}. {}", f.monitor, f.id, f.level, f.title, f.detail);
        }
    }
}
