//! Display resolution and refresh rate changes (v0.6, Gaming & Display).
//!
//! Documented Win32 APIs only:
//! - `EnumDisplaySettingsExW` without `EDS_RAWMODE` lists the modes "compatible
//!   with current monitors" in the current orientation; only those are offered.
//! - `ChangeDisplaySettingsExW` with `CDS_TEST` checks a mode without changing
//!   anything; with flags 0 it changes the mode dynamically (nothing saved);
//!   `CDS_UPDATEREGISTRY | CDS_NORESET` saves a mode without switching to it;
//!   a NULL mode with flags 0 returns the device to its saved mode.
//!
//! Flow (see [`begin`], [`confirm`], [`revert`]):
//! 1. The monitor is checked to still be the one the user picked (its device
//!    path), and the mode to be one Windows lists for it; `CDS_TEST` must pass.
//! 2. A pending marker is written, then the mode is applied dynamically to that
//!    one device. Windows' saved setting is untouched, so a restart or sign-out
//!    also brings the old mode back.
//! 3. The user confirms within the countdown ("Keep" saves the mode for that
//!    device; "Keep until restart" doesn't), or the old mode is put back. If
//!    putting it back fails, the device returns to its saved mode.
//!
//! Warden never changes a display at startup, never touches GPU driver
//! settings, and only sets Windows' own scaling field when the user picks it.

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Mode {
    pub width: u32,
    pub height: u32,
    /// Whole Hz as Windows lists it (59 for 59.94).
    pub hz: u32,
    #[serde(default)]
    pub bpp: u32,
}

impl Mode {
    pub fn res(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn label(&self) -> String {
        format!("{} × {} @ {} Hz", self.width, self.height, self.hz)
    }
}

/// Windows' scaling request for a mode below the panel's resolution
/// (DEVMODE dmDisplayFixedOutput). GPU driver settings can override it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Scaling {
    /// Don't send a scaling request (whatever is set now stays).
    #[default]
    Keep,
    /// Let the display or driver decide (DMDFO_DEFAULT).
    Default,
    /// Fill the screen (DMDFO_STRETCH): "stretched".
    Stretch,
    /// Keep the image's shape with black bars (DMDFO_CENTER).
    Center,
}

impl Scaling {
    pub fn label(self) -> &'static str {
        match self {
            Scaling::Keep => "Keep current scaling",
            Scaling::Default => "Display or driver decides",
            Scaling::Stretch => "Stretched (full screen)",
            Scaling::Center => "Black bars (centred)",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Target {
    pub mode: Mode,
    #[serde(default)]
    pub scaling: Scaling,
}

impl Target {
    pub fn describe(&self) -> String {
        match self.scaling {
            Scaling::Keep => self.mode.label(),
            s => format!("{}, {}", self.mode.label(), s.label().to_lowercase()),
        }
    }
}

/// The device's mode right now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Current {
    pub mode: Mode,
    /// Scaling as reported (None when the driver doesn't report it).
    pub scaling: Option<Scaling>,
    /// DMDO_* (0 = landscape, the monitor's natural orientation).
    pub orientation: u32,
    /// Top-left corner on the desktop (tells two identical monitors apart).
    pub position: (i32, i32),
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 {
        a
    } else {
        gcd(b, a % b)
    }
}

/// "16:9", "4:3", "16:10", "21:9", or the reduced ratio.
pub fn aspect((w, h): (u32, u32)) -> String {
    if w == 0 || h == 0 {
        return "?".into();
    }
    let r = w as f64 / h as f64;
    let named =
        [(16.0 / 9.0, "16:9"), (16.0 / 10.0, "16:10"), (4.0 / 3.0, "4:3"), (5.0 / 4.0, "5:4"), (32.0 / 9.0, "32:9")];
    if let Some((_, n)) = named.iter().find(|(x, _)| (r - x).abs() < 0.01) {
        return (*n).into();
    }
    // 2560x1080, 3440x1440 and 3840x1600 are all sold as "21:9".
    if (2.3..2.45).contains(&r) {
        return "21:9".into();
    }
    let g = gcd(w, h);
    format!("{}:{}", w / g, h / g)
}

/// Distinct resolutions, largest first.
pub fn resolutions(modes: &[Mode]) -> Vec<(u32, u32)> {
    let mut v: Vec<(u32, u32)> = modes.iter().map(Mode::res).collect();
    v.sort_by_key(|a| std::cmp::Reverse((a.0 as u64 * a.1 as u64, a.0)));
    v.dedup();
    v
}

/// Refresh rates offered at one resolution, highest first.
pub fn rates(modes: &[Mode], res: (u32, u32)) -> Vec<u32> {
    let mut v: Vec<u32> = modes.iter().filter(|m| m.res() == res).map(|m| m.hz).collect();
    v.sort_by_key(|h| std::cmp::Reverse(*h));
    v.dedup();
    v
}

/// The listed mode for a resolution and rate (highest colour depth).
pub fn find(modes: &[Mode], res: (u32, u32), hz: u32) -> Option<Mode> {
    modes.iter().filter(|m| m.res() == res && m.hz == hz).max_by_key(|m| m.bpp).copied()
}

/// A one-click choice built only from modes Windows lists.
#[derive(Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub target: Target,
    pub note: &'static str,
}

pub const NOTE_STRETCH: &str = "Stretching only happens if the scaling is done where Windows' request is followed. \
     AMD: turn on GPU Scaling and set Scaling mode to Full panel in AMD Software. NVIDIA: in the NVIDIA Control \
     Panel, set Perform scaling on GPU and Full-screen. Warden doesn't change those driver settings.";
pub const NOTE_CENTER: &str = "Black bars need the scaling mode set to Center or Preserve aspect ratio in AMD \
     Software or the NVIDIA Control Panel if the driver overrides Windows' request.";

/// Pure: presets for one monitor from its listed modes.
pub fn presets(modes: &[Mode], native: Option<(u32, u32)>) -> Vec<Preset> {
    let best = |res: (u32, u32)| rates(modes, res).first().and_then(|&hz| find(modes, res, hz));
    let mut out = Vec::new();
    if let Some(m) = native.and_then(best) {
        out.push(Preset {
            name: format!("Native {} ({})", aspect(m.res()), m.label()),
            target: Target { mode: m, scaling: Scaling::Keep },
            note: "The panel's own resolution at its highest listed refresh rate: the sharpest image.",
        });
    }
    if native != Some((1920, 1080)) {
        if let Some(m) = best((1920, 1080)) {
            out.push(Preset {
                name: format!("16:9 1920 × 1080 @ {} Hz", m.hz),
                target: Target { mode: m, scaling: Scaling::Keep },
                note: "Full HD.",
            });
        }
    }
    let native_is_43 = native.is_some_and(|r| aspect(r) == "4:3");
    for res in [(1440, 1080), (1280, 960), (1024, 768)] {
        if native_is_43 || Some(res) == native {
            continue;
        }
        if let Some(m) = best(res) {
            out.push(Preset {
                name: format!("4:3 stretched {} × {} @ {} Hz", res.0, res.1, m.hz),
                target: Target { mode: m, scaling: Scaling::Stretch },
                note: NOTE_STRETCH,
            });
            out.push(Preset {
                name: format!("4:3 black bars {} × {} @ {} Hz", res.0, res.1, m.hz),
                target: Target { mode: m, scaling: Scaling::Center },
                note: NOTE_CENTER,
            });
        }
    }
    out
}

/// Seconds to confirm a new mode before the old one comes back.
pub const CONFIRM_SECS: u64 = 15;

// ---------------------------------------------------------------------------
// Applying
// ---------------------------------------------------------------------------

/// Every call that reads or changes a display. The real one is [`WinDisplay`].
pub trait DisplayIo {
    fn modes(&self, device: &str) -> Result<Vec<Mode>, String>;
    fn current(&self, device: &str) -> Result<Current, String>;
    /// The monitor's device path behind a GDI device name (identity check).
    fn monitor_path(&self, device: &str) -> Option<String>;
    fn test(&mut self, device: &str, t: &Target) -> Result<(), String>;
    /// Dynamic change of this one device (nothing saved).
    fn apply(&mut self, device: &str, t: &Target) -> Result<(), String>;
    /// Save the mode as this device's setting without switching.
    fn persist(&mut self, device: &str, t: &Target) -> Result<(), String>;
    /// Return the device to its saved mode.
    fn restore_saved(&mut self, device: &str) -> Result<(), String>;
}

/// A change waiting for the user (also written to disk while it waits).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    pub device: String,
    pub monitor_path: Option<String>,
    /// Monitor name for messages and History.
    pub monitor: String,
    pub previous: Target,
    pub new: Target,
    pub applied_at: u64,
}

/// Where the pending marker goes (a file in the app; memory in tests).
pub trait Marker {
    fn set(&mut self, p: Option<&Pending>);
}

/// Check, test and apply. On success the new mode is showing and must be
/// confirmed or reverted. On failure nothing has changed (or it was put back).
#[allow(clippy::too_many_arguments)]
pub fn begin(
    io: &mut dyn DisplayIo,
    marker: &mut dyn Marker,
    device: &str,
    expected_path: Option<&str>,
    monitor: &str,
    target: Target,
    now: u64,
) -> Result<Pending, String> {
    let path = io.monitor_path(device);
    if let Some(want) = expected_path {
        if path.as_deref() != Some(want) {
            return Err("The display list changed since it was read (a monitor was connected, disconnected or \
                        renumbered). Press Refresh and choose again."
                .into());
        }
    }
    let modes = io.modes(device)?;
    let Some(mode) = find(&modes, target.mode.res(), target.mode.hz) else {
        return Err(format!("{} isn't a mode Windows lists for {monitor}.", target.mode.label()));
    };
    let target = Target { mode, scaling: target.scaling };
    let current = io.current(device)?;
    if current.mode.res() == mode.res() && current.mode.hz == mode.hz && target.scaling == Scaling::Keep {
        return Err(format!("{monitor} is already at {}.", mode.label()));
    }
    io.test(device, &target).map_err(|e| format!("Windows reports that {} can't be used: {e}", mode.label()))?;
    let previous = Target { mode: current.mode, scaling: current.scaling.unwrap_or(Scaling::Keep) };
    let p = Pending {
        device: device.into(),
        monitor_path: path,
        monitor: monitor.into(),
        previous,
        new: target,
        applied_at: now,
    };
    // Written before the change, so a crash leaves a record to recover from.
    marker.set(Some(&p));
    if let Err(e) = io.apply(device, &target) {
        let back = revert(io, marker, &p);
        return Err(match back {
            Ok(()) => format!("The change failed ({e}); the display is as it was."),
            Err(b) => format!("The change failed ({e}), and putting the old mode back also failed ({b})."),
        });
    }
    Ok(p)
}

/// The device name now belongs to another monitor (one was connected,
/// disconnected or renumbered since). A name with no monitor behind it isn't
/// one: the display may only be off after a mode it can't show.
fn other_monitor(io: &dyn DisplayIo, p: &Pending) -> Result<(), String> {
    let now = io.monitor_path(&p.device);
    if p.monitor_path.is_some() && now.is_some() && now != p.monitor_path {
        return Err("the connected monitors changed meanwhile".into());
    }
    Ok(())
}

fn put_back(io: &mut dyn DisplayIo, p: &Pending) -> Result<(), String> {
    other_monitor(io, p)?;
    match io.apply(&p.device, &p.previous) {
        Ok(()) => Ok(()),
        Err(e) => io.restore_saved(&p.device).map_err(|f| format!("{e}; returning to the saved mode: {f}")),
    }
}

/// Keep the new mode. `save`: also make it this device's saved setting (else
/// it lasts until restart or sign-out). Returns a note when saving failed.
pub fn confirm(io: &mut dyn DisplayIo, marker: &mut dyn Marker, p: &Pending, save: bool) -> Option<String> {
    marker.set(None);
    if !save {
        return None;
    }
    other_monitor(io, p)
        .and_then(|()| io.persist(&p.device, &p.new))
        .err()
        .map(|e| format!("The new mode is in use, but Windows couldn't save it ({e}), so it lasts until restart."))
}

/// Put the previous mode back (countdown ran out, or the user chose Revert).
/// The marker stays when that failed, so the old mode is still offered.
pub fn revert(io: &mut dyn DisplayIo, marker: &mut dyn Marker, p: &Pending) -> Result<(), String> {
    put_back(io, p)?;
    marker.set(None);
    Ok(())
}

/// What the user chose while the new mode showed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Keep and save as the display's setting.
    Keep,
    /// Keep until restart or sign-out.
    KeepUntilRestart,
    Revert,
    /// No answer in time (or Warden closed the window): revert.
    TimedOut,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    /// The new mode is showing; waiting for a [`Decision`].
    Waiting(Pending),
    Failed(String),
    /// Kept; the note says when saving it failed.
    Kept(Pending, bool, Option<String>),
    Reverted(Pending, Decision, Result<(), String>),
}

/// One whole change: apply, wait for the decision, then keep or revert. Runs
/// on its own thread in the app, so the timeout reverts even if the window is
/// hidden or busy. `wait` blocks until the user decides or time runs out.
#[allow(clippy::too_many_arguments)]
pub fn session(
    io: &mut dyn DisplayIo,
    marker: &mut dyn Marker,
    device: &str,
    expected_path: Option<&str>,
    monitor: &str,
    target: Target,
    now: u64,
    wait: impl FnOnce() -> Decision,
    mut report: impl FnMut(Status),
) {
    let p = match begin(io, marker, device, expected_path, monitor, target, now) {
        Ok(p) => p,
        Err(e) => return report(Status::Failed(e)),
    };
    report(Status::Waiting(p.clone()));
    match wait() {
        d @ (Decision::Keep | Decision::KeepUntilRestart) => {
            let save = d == Decision::Keep;
            let note = confirm(io, marker, &p, save);
            record(&p, save && note.is_none());
            report(Status::Kept(p, save && note.is_none(), note));
        }
        d => {
            let r = revert(io, marker, &p);
            report(Status::Reverted(p, d, r));
        }
    }
}

// ---------------------------------------------------------------------------
// Pending marker, profiles and History
// ---------------------------------------------------------------------------

fn data_file(name: &str) -> std::path::PathBuf {
    crate::util::data_dir().join(name)
}

/// The marker file `display-pending.json`.
pub struct FileMarker;

impl Marker for FileMarker {
    fn set(&mut self, p: Option<&Pending>) {
        if cfg!(test) {
            return;
        }
        let path = data_file("display-pending.json");
        match p.and_then(|p| serde_json::to_string_pretty(p).ok()) {
            Some(json) => {
                // Temp file then rename: a crash mid-write never leaves a
                // half-written marker that hides the leftover change (audit C1).
                let _ = crate::safe_fs::replace_file(&path, json.as_bytes());
            }
            None => {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// A change that was never confirmed or put back (Warden crashed during the
/// countdown, or going back failed). Only offered to the user, never acted on
/// automatically.
pub fn leftover() -> Option<Pending> {
    let t = crate::safe_fs::read_data_text(&data_file("display-pending.json"))?;
    serde_json::from_str(&t).ok()
}

pub fn forget_leftover() {
    FileMarker.set(None);
}

/// Pure: the display is already back in the mode from before the unconfirmed
/// change (a restart does that), so there is nothing to put back.
pub fn already_back(p: &Pending, now: &Current) -> bool {
    let same = |a: Mode, b: Mode| a.res() == b.res() && a.hz == b.hz;
    same(now.mode, p.previous.mode)
        // Only the scaling was changed: the mode alone doesn't tell.
        && (!same(p.new.mode, p.previous.mode) || now.scaling == Some(p.previous.scaling))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub name: String,
    /// Device path of the monitor it was saved for.
    #[serde(default)]
    pub monitor_path: Option<String>,
    pub monitor: String,
    pub target: Target,
}

const PROFILES_FILE: &str = "display-profiles.json";
const PROFILES_WHAT: &str = "saved display modes";

/// The saved modes. A damaged file loads as none, after a copy of it was
/// kept (`display-profiles.corrupt-*.json`). `Err`: the file exists but
/// couldn't be read (locked, access denied, too large); the list is unknown,
/// so nothing may be saved over it (the message says why).
pub fn load_profiles() -> Result<Vec<Profile>, String> {
    use crate::backup::Lenient;
    let path = data_file(PROFILES_FILE);
    match crate::backup::read_lenient::<Vec<Profile>>(&path) {
        Lenient::Parsed(list) => Ok(list),
        Lenient::Missing | Lenient::Damaged { .. } => Ok(Vec::new()),
        Lenient::Unreadable => Err(crate::backup::unreadable_message(&path, PROFILES_WHAT)),
    }
}

/// Replace the saved modes with `p` (the list from [`load_profiles`] with
/// the user's change). Refused, leaving the file as it is, when it exists
/// but couldn't be read, or is damaged and no copy of it could be kept.
pub fn save_profiles(p: &[Profile]) -> Result<(), String> {
    let path = data_file(PROFILES_FILE);
    crate::backup::may_replace_lenient::<Vec<Profile>>(&path, PROFILES_WHAT)?;
    let json = serde_json::to_string_pretty(p).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(&path, json.as_bytes()).map_err(|e| e.to_string())
}

/// A connected monitor: its device path and name.
pub type Connected = (Option<String>, String);

/// "DELA238" from "\\\\?\\DISPLAY#DELA238#7&26919d76&0&UID256#{...}". The part
/// after it changes with the port and the graphics card.
fn model_of(path: &str) -> Option<&str> {
    path.split('#').nth(1).filter(|m| !m.is_empty())
}

/// Pure: whether `monitor` is the one saved as `path` and `name`, now on another
/// port (its path is a new one then): the same model and name, and no other
/// connected monitor could be meant.
pub fn moved_here(path: &str, name: &str, monitor: &Connected, connected: &[Connected]) -> bool {
    let fits =
        |c: &&Connected| c.1 == name && model_of(path).is_some() && c.0.as_deref().and_then(model_of) == model_of(path);
    fits(&monitor)
        && connected.iter().filter(fits).count() == 1
        && !connected.iter().any(|c| c.0.as_deref() == Some(path))
}

/// Pure: profiles that belong to a monitor: the same device path (or
/// [`moved_here`]), or the same name when the path wasn't known.
pub fn profiles_for<'a>(all: &'a [Profile], monitor: &Connected, connected: &[Connected]) -> Vec<&'a Profile> {
    let (path, name) = monitor;
    all.iter()
        .filter(|p| match (&p.monitor_path, path) {
            (Some(a), Some(b)) => a == b || moved_here(a, &p.monitor, monitor, connected),
            _ => p.monitor == *name,
        })
        .collect()
}

/// Pure: the list after saving `new`. It replaces only a mode of that name saved
/// for exactly this monitor: one from another port could be an identical
/// monitor's that is off now.
pub fn with_profile(mut list: Vec<Profile>, new: Profile) -> Vec<Profile> {
    list.retain(|p| !(p.name == new.name && p.monitor_path == new.monitor_path));
    list.push(new);
    list
}

pub const HISTORY_PREFIX: &str = "display:";

pub fn is_history_id(id: &str) -> bool {
    id.starts_with(HISTORY_PREFIX)
}

/// Record a kept change in History (one-way: changed back from the page).
pub fn record(p: &Pending, saved: bool) {
    if cfg!(test) {
        return;
    }
    let id = format!("{HISTORY_PREFIX}{}", p.monitor_path.as_deref().unwrap_or(&p.device));
    let new = if saved { p.new.describe() } else { format!("{} (until restart)", p.new.describe()) };
    crate::history::record_applied(
        crate::history::ChangeKind::Tweak,
        &id,
        &format!("Display mode: {}", p.monitor),
        "Resolution and refresh rate, changed on Gaming & Display > Resolution.",
        &p.previous.describe(),
        &new,
        false,
        false,
    );
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

pub struct WinDisplay;

mod win {
    use super::*;
    use std::mem::{size_of, zeroed};
    use windows_sys::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, EnumDisplaySettingsExW, CDS_NORESET, CDS_TEST, CDS_TYPE, CDS_UPDATEREGISTRY,
        DEVMODEW, DISP_CHANGE_SUCCESSFUL, DMDFO_CENTER, DMDFO_DEFAULT, DMDFO_STRETCH, DM_BITSPERPEL,
        DM_DISPLAYFIXEDOUTPUT, DM_DISPLAYFREQUENCY, DM_INTERLACED, DM_PELSHEIGHT, DM_PELSWIDTH, ENUM_CURRENT_SETTINGS,
    };

    fn read(device: &str, index: u32) -> Option<DEVMODEW> {
        let w = crate::util::wide(device);
        // SAFETY: zeroed DEVMODEW with dmSize set, as documented; read-only query.
        let mut dm: DEVMODEW = unsafe { zeroed() };
        dm.dmSize = size_of::<DEVMODEW>() as u16;
        (unsafe { EnumDisplaySettingsExW(w.as_ptr(), index, &mut dm, 0) } != 0).then_some(dm)
    }

    fn mode_of(dm: &DEVMODEW) -> Mode {
        Mode { width: dm.dmPelsWidth, height: dm.dmPelsHeight, hz: dm.dmDisplayFrequency, bpp: dm.dmBitsPerPel }
    }

    fn devmode(t: &Target) -> DEVMODEW {
        // SAFETY: plain data; dmSize set as documented.
        let mut dm: DEVMODEW = unsafe { zeroed() };
        dm.dmSize = size_of::<DEVMODEW>() as u16;
        dm.dmPelsWidth = t.mode.width;
        dm.dmPelsHeight = t.mode.height;
        dm.dmDisplayFrequency = t.mode.hz;
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY;
        if t.mode.bpp > 0 {
            dm.dmBitsPerPel = t.mode.bpp;
            dm.dmFields |= DM_BITSPERPEL;
        }
        let fixed = match t.scaling {
            Scaling::Keep => None,
            Scaling::Default => Some(DMDFO_DEFAULT),
            Scaling::Stretch => Some(DMDFO_STRETCH),
            Scaling::Center => Some(DMDFO_CENTER),
        };
        if let Some(f) = fixed {
            dm.dmFields |= DM_DISPLAYFIXEDOUTPUT;
            // Writing a Copy field of a union is safe; display devices use this arm.
            dm.Anonymous1.Anonymous2.dmDisplayFixedOutput = f;
        }
        dm
    }

    fn change(device: &str, dm: Option<&DEVMODEW>, flags: CDS_TYPE) -> Result<(), String> {
        let w = crate::util::wide(device);
        let ptr = dm.map_or(std::ptr::null(), |d| d as *const DEVMODEW);
        // SAFETY: valid device name and DEVMODEW (or NULL, documented); hwnd and lparam NULL.
        let r = unsafe { ChangeDisplaySettingsExW(w.as_ptr(), ptr, std::ptr::null_mut(), flags, std::ptr::null()) };
        if r == DISP_CHANGE_SUCCESSFUL {
            Ok(())
        } else {
            Err(disp_change_text(r))
        }
    }

    pub(super) fn disp_change_text(r: i32) -> String {
        match r {
            1 => "Windows needs a restart to use this mode".into(),
            -1 => "the display driver refused the mode".into(),
            -2 => "the mode is not supported".into(),
            -3 => "Windows couldn't save the setting".into(),
            -4 => "invalid flags".into(),
            -5 => "invalid parameter".into(),
            -6 => "not possible on a DualView system".into(),
            n => format!("error {n}"),
        }
    }

    impl DisplayIo for WinDisplay {
        fn modes(&self, device: &str) -> Result<Vec<Mode>, String> {
            let mut out = Vec::new();
            let mut i = 0u32;
            while i < 20_000 {
                let Some(dm) = read(device, i) else { break };
                // SAFETY: display devices fill the dmDisplayFlags arm.
                let interlaced = unsafe { dm.Anonymous2.dmDisplayFlags } & DM_INTERLACED != 0;
                if !interlaced && dm.dmBitsPerPel >= 32 {
                    out.push(mode_of(&dm));
                }
                i += 1;
            }
            if out.is_empty() {
                Err(format!("Windows listed no display modes for {device}."))
            } else {
                Ok(out)
            }
        }

        fn current(&self, device: &str) -> Result<Current, String> {
            let dm = read(device, ENUM_CURRENT_SETTINGS)
                .ok_or_else(|| format!("Couldn't read the current mode of {device}."))?;
            // SAFETY: display arm of the union.
            let (orientation, fixed, pos) = unsafe {
                let d = dm.Anonymous1.Anonymous2;
                (d.dmDisplayOrientation, d.dmDisplayFixedOutput, d.dmPosition)
            };
            let scaling = (dm.dmFields & DM_DISPLAYFIXEDOUTPUT != 0).then_some(match fixed {
                DMDFO_STRETCH => Scaling::Stretch,
                DMDFO_CENTER => Scaling::Center,
                _ => Scaling::Default,
            });
            Ok(Current { mode: mode_of(&dm), scaling, orientation, position: (pos.x, pos.y) })
        }

        fn monitor_path(&self, device: &str) -> Option<String> {
            crate::display::collect()
                .monitors
                .into_iter()
                .find(|m| m.device_name.eq_ignore_ascii_case(device))
                .and_then(|m| m.device_path)
        }

        fn test(&mut self, device: &str, t: &Target) -> Result<(), String> {
            guard("test");
            change(device, Some(&devmode(t)), CDS_TEST)
        }

        fn apply(&mut self, device: &str, t: &Target) -> Result<(), String> {
            guard("apply");
            change(device, Some(&devmode(t)), 0)
        }

        fn persist(&mut self, device: &str, t: &Target) -> Result<(), String> {
            guard("persist");
            change(device, Some(&devmode(t)), CDS_UPDATEREGISTRY | CDS_NORESET)
        }

        fn restore_saved(&mut self, device: &str) -> Result<(), String> {
            guard("restore");
            change(device, None, 0)
        }
    }

    /// Tests never reach a real display change.
    fn guard(what: &str) {
        if cfg!(test) {
            panic!("tests must never {what} a real display mode");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(w: u32, h: u32, hz: u32) -> Mode {
        Mode { width: w, height: h, hz, bpp: 32 }
    }

    fn list() -> Vec<Mode> {
        vec![
            m(1920, 1080, 60),
            m(1920, 1080, 240),
            m(1920, 1080, 500),
            m(1440, 1080, 500),
            m(1280, 960, 360),
            m(1280, 960, 500),
            m(1024, 768, 240),
            m(1680, 1050, 144),
        ]
    }

    #[test]
    fn aspects_and_lists() {
        assert_eq!(aspect((1920, 1080)), "16:9");
        assert_eq!(aspect((1440, 1080)), "4:3");
        assert_eq!(aspect((1680, 1050)), "16:10");
        assert_eq!(aspect((3440, 1440)), "21:9");
        assert_eq!(aspect((2560, 1080)), "21:9");
        assert_eq!(aspect((1280, 1024)), "5:4");
        assert_eq!(aspect((1366, 768)), "16:9");
        assert_eq!(resolutions(&list())[0], (1920, 1080));
        assert_eq!(resolutions(&list()).len(), 5);
        assert_eq!(rates(&list(), (1920, 1080)), vec![500, 240, 60], "only listed rates, highest first");
        assert!(rates(&list(), (800, 600)).is_empty());
    }

    #[test]
    fn presets_come_only_from_listed_modes() {
        let p = presets(&list(), Some((1920, 1080)));
        let names: Vec<&str> = p.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names[0], "Native 16:9 (1920 × 1080 @ 500 Hz)");
        assert!(names.contains(&"4:3 stretched 1440 × 1080 @ 500 Hz"));
        assert!(names.contains(&"4:3 black bars 1280 × 960 @ 500 Hz"));
        assert!(names.contains(&"4:3 stretched 1024 × 768 @ 240 Hz"));
        assert!(!names.iter().any(|n| n.starts_with("16:9 1920")), "native already 1080p");
        assert_eq!(p.iter().filter(|p| p.target.scaling == Scaling::Stretch).count(), 3);
        // A 1440p monitor without 4:3 modes: native plus Full HD only.
        let q = presets(&[m(2560, 1440, 165), m(1920, 1080, 144)], Some((2560, 1440)));
        assert_eq!(q.len(), 2);
        assert_eq!(q[1].target.mode, m(1920, 1080, 144));
        assert!(presets(&[], None).is_empty());
    }

    #[derive(Default)]
    struct Fake {
        modes: Vec<Mode>,
        current: Option<Current>,
        path: Option<String>,
        fail_test: bool,
        fail_apply_of: Option<Mode>,
        fail_persist: bool,
        fail_restore: bool,
        calls: Vec<String>,
    }

    impl DisplayIo for Fake {
        fn modes(&self, _: &str) -> Result<Vec<Mode>, String> {
            Ok(self.modes.clone())
        }
        fn current(&self, _: &str) -> Result<Current, String> {
            self.current.ok_or_else(|| "no current".into())
        }
        fn monitor_path(&self, _: &str) -> Option<String> {
            self.path.clone()
        }
        fn test(&mut self, d: &str, t: &Target) -> Result<(), String> {
            self.calls.push(format!("test {d} {}", t.describe()));
            if self.fail_test {
                Err("the mode is not supported".into())
            } else {
                Ok(())
            }
        }
        fn apply(&mut self, d: &str, t: &Target) -> Result<(), String> {
            self.calls.push(format!("apply {d} {}", t.describe()));
            if self.fail_apply_of == Some(t.mode) {
                return Err("the display driver refused the mode".into());
            }
            self.current = Some(Current { mode: t.mode, scaling: Some(t.scaling), orientation: 0, position: (0, 0) });
            Ok(())
        }
        fn persist(&mut self, d: &str, t: &Target) -> Result<(), String> {
            self.calls.push(format!("persist {d} {}", t.describe()));
            if self.fail_persist {
                Err("Windows couldn't save the setting".into())
            } else {
                Ok(())
            }
        }
        fn restore_saved(&mut self, d: &str) -> Result<(), String> {
            self.calls.push(format!("restore_saved {d}"));
            if self.fail_restore {
                return Err("the display driver refused it".into());
            }
            Ok(())
        }
    }

    #[derive(Default)]
    struct Mem {
        log: Vec<bool>,
    }

    impl Marker for Mem {
        fn set(&mut self, p: Option<&Pending>) {
            self.log.push(p.is_some());
        }
    }

    fn fake() -> Fake {
        Fake {
            modes: list(),
            current: Some(Current { mode: m(1920, 1080, 500), scaling: None, orientation: 0, position: (0, 0) }),
            path: Some("\\\\?\\DISPLAY#AW2524#1".into()),
            ..Default::default()
        }
    }

    const DEV: &str = "\\\\.\\DISPLAY1";
    const PATH: Option<&str> = Some("\\\\?\\DISPLAY#AW2524#1");

    fn t(mode: Mode, scaling: Scaling) -> Target {
        Target { mode, scaling }
    }

    #[test]
    fn apply_then_keep_saves_only_on_request() {
        let (mut io, mut mk) = (fake(), Mem::default());
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW2524HF", t(m(1440, 1080, 500), Scaling::Stretch), 7).unwrap();
        assert_eq!(p.previous, t(m(1920, 1080, 500), Scaling::Keep));
        assert_eq!(io.calls.len(), 2);
        assert!(io.calls[0].starts_with("test") && io.calls[1].starts_with("apply"), "{:?}", io.calls);
        assert_eq!(mk.log, vec![true], "marker written before the change");
        assert_eq!(confirm(&mut io, &mut mk, &p, false), None);
        assert!(!io.calls.iter().any(|c| c.starts_with("persist")), "until restart: nothing saved");
        assert_eq!(mk.log, vec![true, false]);
        assert_eq!(confirm(&mut io, &mut mk, &p, true), None);
        assert!(io.calls.last().unwrap().starts_with("persist"));
        io.fail_persist = true;
        assert!(confirm(&mut io, &mut mk, &p, true).unwrap().contains("until restart"));
    }

    #[test]
    fn revert_puts_the_old_mode_back_or_falls_back_to_the_saved_one() {
        let (mut io, mut mk) = (fake(), Mem::default());
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW2524HF", t(m(1280, 960, 360), Scaling::Center), 1).unwrap();
        assert_eq!(revert(&mut io, &mut mk, &p), Ok(()));
        assert_eq!(io.current.unwrap().mode, m(1920, 1080, 500));
        assert_eq!(mk.log.last(), Some(&false));
        // Putting the old mode back fails: the device returns to its saved mode.
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW2524HF", t(m(1280, 960, 360), Scaling::Keep), 2).unwrap();
        io.fail_apply_of = Some(m(1920, 1080, 500));
        assert_eq!(revert(&mut io, &mut mk, &p), Ok(()));
        assert_eq!(io.calls.last().unwrap(), &format!("restore_saved {DEV}"));
    }

    #[test]
    fn the_marker_stays_only_when_going_back_failed() {
        let (mut io, mut mk) = (fake(), Mem::default());
        let target = t(m(1280, 960, 360), Scaling::Keep);
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW2524HF", target, 1).unwrap();
        io.fail_apply_of = Some(m(1920, 1080, 500));
        io.fail_restore = true;
        assert!(revert(&mut io, &mut mk, &p).is_err());
        assert_eq!(mk.log, vec![true], "still offered");
        io.fail_apply_of = None;
        assert_eq!(revert(&mut io, &mut mk, &p), Ok(()));
        assert_eq!(mk.log, vec![true, false]);
    }

    #[test]
    fn a_monitor_swapped_during_the_countdown_is_left_alone() {
        let (mut io, mut mk) = (fake(), Mem::default());
        let target = t(m(1280, 960, 360), Scaling::Keep);
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW2524HF", target, 1).unwrap();
        let before = io.calls.len();
        io.path = Some("\\\\?\\OTHER".into());
        assert!(revert(&mut io, &mut mk, &p).unwrap_err().contains("monitors changed"));
        assert_eq!(mk.log, vec![true], "still offered");
        assert!(confirm(&mut io, &mut mk, &p, true).unwrap().contains("monitors changed"));
        assert_eq!(io.calls.len(), before, "nothing sent to the other monitor: {:?}", io.calls);
        // No monitor listed (off after a mode it can't show): the old mode is still tried.
        io.path = None;
        assert_eq!(revert(&mut io, &mut mk, &p), Ok(()));
        assert_eq!(io.current.unwrap().mode, m(1920, 1080, 500));
    }

    #[test]
    fn refuses_unlisted_untested_same_or_wrong_monitor() {
        let mut mk = Mem::default();
        let mut io = fake();
        let e = begin(&mut io, &mut mk, DEV, PATH, "AW", t(m(800, 600, 60), Scaling::Keep), 1).unwrap_err();
        assert!(e.contains("isn't a mode Windows lists"));
        let e = begin(&mut io, &mut mk, DEV, PATH, "AW", t(m(1920, 1080, 500), Scaling::Keep), 1).unwrap_err();
        assert!(e.contains("already at"));
        let e = begin(&mut io, &mut mk, DEV, Some("\\\\?\\OTHER"), "AW", t(m(1440, 1080, 500), Scaling::Keep), 1)
            .unwrap_err();
        assert!(e.contains("display list changed"), "never another monitor");
        io.fail_test = true;
        let e = begin(&mut io, &mut mk, DEV, PATH, "AW", t(m(1440, 1080, 500), Scaling::Keep), 1).unwrap_err();
        assert!(e.contains("can't be used"));
        assert!(!io.calls.iter().any(|c| c.starts_with("apply")), "nothing applied: {:?}", io.calls);
        assert!(mk.log.is_empty(), "no marker for refused changes");
    }

    #[test]
    fn failed_apply_is_put_back() {
        let (mut io, mut mk) = (fake(), Mem::default());
        io.fail_apply_of = Some(m(1440, 1080, 500));
        let e = begin(&mut io, &mut mk, DEV, PATH, "AW", t(m(1440, 1080, 500), Scaling::Keep), 1).unwrap_err();
        assert!(e.contains("as it was"), "{e}");
        assert_eq!(mk.log, vec![true, false]);
        assert!(io.calls.last().unwrap().contains("1920 × 1080 @ 500 Hz"));
    }

    #[test]
    fn scaling_change_alone_is_allowed_and_kept_in_previous() {
        let (mut io, mut mk) = (fake(), Mem::default());
        io.current = Some(Current {
            mode: m(1440, 1080, 500),
            scaling: Some(Scaling::Center),
            orientation: 0,
            position: (0, 0),
        });
        let p = begin(&mut io, &mut mk, DEV, PATH, "AW", t(m(1440, 1080, 500), Scaling::Stretch), 1).unwrap();
        assert_eq!(p.previous.scaling, Scaling::Center, "revert restores black bars");
    }

    #[test]
    fn session_reverts_unless_kept() {
        let run = |d: Decision| {
            let (mut io, mut mk) = (fake(), Mem::default());
            let mut seen = Vec::new();
            session(
                &mut io,
                &mut mk,
                DEV,
                PATH,
                "AW",
                t(m(1280, 960, 360), Scaling::Stretch),
                1,
                || d,
                |s| seen.push(s),
            );
            (io, seen)
        };
        let (io, seen) = run(Decision::TimedOut);
        assert!(matches!(seen[0], Status::Waiting(_)));
        assert!(matches!(&seen[1], Status::Reverted(_, Decision::TimedOut, Ok(()))));
        assert_eq!(io.current.unwrap().mode, m(1920, 1080, 500), "old mode back after the countdown");
        let (io, seen) = run(Decision::KeepUntilRestart);
        assert!(matches!(&seen[1], Status::Kept(_, false, None)));
        assert!(!io.calls.iter().any(|c| c.starts_with("persist")));
        let (io, seen) = run(Decision::Keep);
        assert!(matches!(&seen[1], Status::Kept(_, true, None)));
        assert!(io.calls.last().unwrap().starts_with("persist"));
        let (mut io, mut mk) = (fake(), Mem::default());
        let mut seen = Vec::new();
        let mut asked = false;
        session(
            &mut io,
            &mut mk,
            DEV,
            PATH,
            "AW",
            t(m(800, 600, 60), Scaling::Keep),
            1,
            || {
                asked = true;
                Decision::Keep
            },
            |s| seen.push(s),
        );
        assert!(matches!(seen[..], [Status::Failed(_)]) && !asked, "refused changes never wait");
    }

    #[test]
    fn profiles_match_their_monitor() {
        let p = |name: &str, path: Option<&str>, mon: &str| Profile {
            name: name.into(),
            monitor_path: path.map(Into::into),
            monitor: mon.into(),
            target: t(m(1280, 960, 360), Scaling::Stretch),
        };
        let all = vec![p("CS2", Some("A"), "AW"), p("Old", None, "AW"), p("Other", Some("B"), "AW")];
        let a: Connected = (Some("A".into()), "AW".into());
        let mine: Vec<&str> =
            profiles_for(&all, &a, std::slice::from_ref(&a)).iter().map(|p| p.name.as_str()).collect();
        assert_eq!(mine, vec!["CS2", "Old"]);
        let json = serde_json::to_string(&all[0]).unwrap();
        assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), all[0]);
    }

    #[test]
    fn profiles_follow_a_monitor_to_another_port() {
        let on = |model: &str, port: u32, name: &str| -> Connected {
            (Some(format!(r"\\?\DISPLAY#{model}#7&2691&0&UID{port}#{{e6f07b5f}}")), name.into())
        };
        let (saved, moved) = (on("DELA238", 256, "AW"), on("DELA238", 260, "AW"));
        let all = vec![Profile { monitor_path: saved.0.clone(), ..preset("CS2") }];
        let found = |m: &Connected, connected: &[Connected]| profiles_for(&all, m, connected).len();
        let side = on("GSM5B7F", 257, "Side");
        assert_eq!(found(&moved, &[moved.clone(), side.clone()]), 1);
        assert_eq!(found(&side, &[moved.clone(), side.clone()]), 0);
        // Its own monitor is connected, or two could be meant: not guessed.
        assert_eq!(found(&moved, &[saved.clone(), moved.clone()]), 0);
        let twin = on("DELA238", 261, "AW");
        assert_eq!(found(&moved, &[moved.clone(), twin]), 0);
        // The same model under another name isn't enough.
        assert_eq!(found(&on("DELA238", 260, "Other"), &[on("DELA238", 260, "Other")]), 0);
        // It may be an identical monitor that is off: saving here leaves its modes alone.
        let new = Profile { monitor_path: moved.0.clone(), ..preset("CS2") };
        let list = with_profile(all.clone(), new.clone());
        assert_eq!(list, [all[0].clone(), new.clone()]);
        assert_eq!(with_profile(list.clone(), new), list, "its own is replaced");
    }

    #[test]
    fn a_leftover_is_done_once_the_old_mode_is_back() {
        let pending = |previous: Target, new: Target| Pending {
            device: DEV.into(),
            monitor_path: PATH.map(Into::into),
            monitor: "AW".into(),
            previous,
            new,
            applied_at: 1,
        };
        let now = |mode: Mode, scaling| Current { mode, scaling, orientation: 0, position: (0, 0) };
        let (a, b) = (m(1920, 1080, 500), m(1280, 960, 360));
        let p = pending(t(a, Scaling::Keep), t(b, Scaling::Stretch));
        assert!(already_back(&p, &now(a, None)));
        assert!(!already_back(&p, &now(b, None)));
        assert!(!already_back(&p, &now(m(1920, 1080, 60), None)), "another rate");
        // Only the scaling was changed.
        let p = pending(t(b, Scaling::Center), t(b, Scaling::Stretch));
        assert!(!already_back(&p, &now(b, Some(Scaling::Stretch))));
        assert!(already_back(&p, &now(b, Some(Scaling::Center))));
    }

    #[test]
    fn disp_change_codes_read_naturally() {
        assert!(win::disp_change_text(-2).contains("not supported"));
        assert!(win::disp_change_text(1).contains("restart"));
    }

    #[test]
    #[should_panic(expected = "tests must never")]
    fn the_real_display_is_never_changed_in_tests() {
        let _ = WinDisplay.apply(DEV, &t(m(1920, 1080, 60), Scaling::Keep));
    }

    #[test]
    fn reads_this_pcs_modes() {
        // Read-only: lists modes and the current mode of each active display.
        for mon in crate::display::collect().monitors {
            let modes = WinDisplay.modes(&mon.device_name).unwrap_or_default();
            println!(
                "{} {:?}: current {:?}; {} modes; resolutions {:?}",
                mon.device_name,
                mon.friendly_name,
                WinDisplay.current(&mon.device_name).map(|c| c.mode.label()),
                modes.len(),
                resolutions(&modes).iter().take(12).collect::<Vec<_>>()
            );
            println!("  rates at current: {:?}", mon.resolution.map(|r| rates(&modes, r)));
            for p in presets(&modes, mon.native_resolution) {
                println!("  preset: {}", p.name);
            }
        }
    }

    fn lock(p: &std::path::Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(0).open(p).unwrap()
    }

    fn corrupt_copies(dir: &std::path::Path) -> Vec<Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("display-profiles.corrupt-"))
            .map(|e| std::fs::read(e.path()).unwrap())
            .collect()
    }

    fn preset(name: &str) -> Profile {
        Profile {
            name: name.into(),
            monitor_path: Some("A".into()),
            monitor: "AW".into(),
            target: t(m(1280, 960, 360), Scaling::Stretch),
        }
    }

    /// A damaged saved-modes file is copied aside, byte for byte, before the
    /// next save replaces it (before, it was replaced with no copy).
    #[test]
    fn damaged_saved_modes_are_kept_before_they_are_replaced() {
        let d = crate::util::scratch_data_dir("dm-profiles-damaged");
        std::fs::create_dir_all(&d.0).unwrap();
        let p = d.0.join(PROFILES_FILE);
        let damaged: [&[u8]; 4] = [b"[{\"name\":\"CS2\",", b"{\"name\":\"CS2\"}", b"[1,2]", &[0xFF, 0xFE, b'[', 0]];
        for bytes in damaged {
            std::fs::write(&p, bytes).unwrap();
            assert_eq!(load_profiles().unwrap(), vec![], "a damaged file loads as none");
            save_profiles(&[preset("New")]).unwrap();
            assert_eq!(load_profiles().unwrap(), vec![preset("New")]);
        }
        let kept = corrupt_copies(&d.0);
        assert_eq!(kept.len(), damaged.len(), "one copy of each");
        for b in damaged {
            assert!(kept.iter().any(|k| k == b), "{b:?} kept exactly");
        }
        // A good file, a byte-order mark and a missing file are not damage.
        std::fs::write(&p, format!("\u{FEFF}{}", serde_json::to_string(&[preset("Bom")]).unwrap())).unwrap();
        assert_eq!(load_profiles().unwrap(), vec![preset("Bom")]);
        save_profiles(&[preset("Bom"), preset("Two")]).unwrap();
        std::fs::remove_file(&p).unwrap();
        assert_eq!(load_profiles().unwrap(), vec![]);
        save_profiles(&[preset("First")]).unwrap();
        assert_eq!(corrupt_copies(&d.0).len(), damaged.len());
    }

    /// Saved modes that exist but can't be read (locked by another program,
    /// too large) are never replaced: the load says so and saves are
    /// refused, so the modes Warden never saw are never lost.
    #[test]
    fn unreadable_saved_modes_are_never_replaced() {
        let d = crate::util::scratch_data_dir("dm-profiles-unreadable");
        std::fs::create_dir_all(&d.0).unwrap();
        let p = d.0.join(PROFILES_FILE);
        save_profiles(&[preset("CS2")]).unwrap();
        let before = std::fs::read(&p).unwrap();

        let held = lock(&p);
        let e = load_profiles().unwrap_err();
        assert!(e.contains("couldn't read") && e.contains("left as it is"), "{e}");
        let e = save_profiles(&[preset("New")]).unwrap_err();
        assert!(e.contains("couldn't read"), "{e}");
        drop(held);
        assert_eq!(std::fs::read(&p).unwrap(), before, "untouched");
        assert_eq!(load_profiles().unwrap(), vec![preset("CS2")], "nothing was lost");

        let f = std::fs::File::create(&p).unwrap();
        f.set_len(crate::safe_fs::MAX_DATA_FILE_BYTES + 1).unwrap();
        drop(f);
        assert!(load_profiles().is_err());
        assert!(save_profiles(&[preset("New")]).is_err());
        assert_eq!(std::fs::metadata(&p).unwrap().len(), crate::safe_fs::MAX_DATA_FILE_BYTES + 1, "untouched");
        assert!(corrupt_copies(&d.0).is_empty(), "unreadable isn't damaged");
    }
}
