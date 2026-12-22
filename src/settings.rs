//! User preferences (appearance, motion, tray, acknowledged readiness checks,
//! readiness expectations), stored as JSON in `%LOCALAPPDATA%\Warden\settings.json`.
//!
//! Compatibility rules:
//! - Missing or invalid files fall back to defaults; unknown values are
//!   sanitised on load. v0.3 files (no `version`) load unchanged.
//! - Fields added in v0.4 are read leniently: a bad value for one of them falls
//!   back to that field's default instead of resetting every setting.
//! - A file written by a *newer* Warden is loaded read-only and never
//!   overwritten (`read_only`), so downgrading can't destroy newer settings.
//! - A file that exists but can't be read (locked, access denied, too large)
//!   is never replaced either: defaults are used in memory, read-only
//!   (`unreadable`). Only a missing or empty file is a first run.
//! - Writes are atomic (tmp + rename).

use std::path::PathBuf;
use std::sync::Mutex;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};

use crate::ui::theme::{self, ThemeId};

/// Current settings file format. v0.3 files have no version (read as 0);
/// 1 is v0.4 to v0.7; 2 is v0.8 (tour_seen, performance_mode,
/// catalogue_updates, the graphite and paper themes), so a v0.7 build opens a
/// v0.8 file read-only instead of saving over the fields it doesn't know.
pub const SETTINGS_VERSION: u32 = 2;

/// Deserialize a field, falling back to its default on any type mismatch.
fn lenient<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned + Default,
{
    let v = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(v).unwrap_or_default())
}

/// Like [`lenient`] for a flag that defaults to on.
fn lenient_on<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    Ok(v.as_bool().unwrap_or(true))
}

fn on() -> bool {
    true
}

/// Interface motion preference (switch thumbs, page transitions, pulses).
#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Motion {
    /// Use Windows' "Animation effects" setting (default).
    #[default]
    FollowWindows,
    /// Always animate.
    On,
    /// Never animate; state changes are instant.
    Reduced,
}

impl Motion {
    pub const ALL: [Motion; 3] = [Motion::FollowWindows, Motion::On, Motion::Reduced];

    pub fn label(self) -> &'static str {
        match self {
            Motion::FollowWindows => "Follow Windows",
            Motion::On => "On",
            Motion::Reduced => "Reduced",
        }
    }

    /// Resolve against Windows' animation setting (`windows_animations`).
    pub fn animate(self, windows_animations: bool) -> bool {
        match self {
            Motion::FollowWindows => windows_animations,
            Motion::On => true,
            Motion::Reduced => false,
        }
    }
}

/// What the user expects one monitor to run at (see [`DisplayExpectation::is_for`]).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct DisplayExpectation {
    /// e.g. `\\.\DISPLAY1` when it was saved. Windows can number the monitors
    /// differently later.
    pub device_name: String,
    /// e.g. "AW2524HF" (shown to the user).
    pub friendly_name: Option<String>,
    /// The monitor itself (0.9.1; missing in older files).
    pub device_path: Option<String>,
    pub resolution: Option<(u32, u32)>,
    pub refresh_hz: Option<f64>,
}

impl DisplayExpectation {
    /// Whether this was saved for monitor `m`: the same device path or, saved
    /// before 0.9.1, the same device name with still the same monitor on it.
    fn is_for(&self, m: &crate::display::Monitor) -> bool {
        match &self.device_path {
            Some(p) => m.device_path.as_ref().is_some_and(|q| q.eq_ignore_ascii_case(p)),
            None => {
                m.device_name.eq_ignore_ascii_case(&self.device_name)
                    && self.friendly_name == Some(crate::display::monitor_label(m))
            }
        }
    }
}

/// Pure: which saved expectation belongs to monitor `m` of the `connected` ones:
/// the one saved for it, or else one it had on another port.
pub fn expectation_for(
    saved: &[DisplayExpectation],
    m: &crate::display::Monitor,
    connected: &[crate::display::Monitor],
) -> Option<usize> {
    let id = |m: &crate::display::Monitor| (m.device_path.clone(), crate::display::monitor_label(m));
    saved.iter().position(|d| d.is_for(m)).or_else(|| {
        let all: Vec<_> = connected.iter().map(id).collect();
        saved.iter().position(|d| {
            let (Some(path), Some(name)) = (&d.device_path, &d.friendly_name) else { return false };
            crate::display_modes::moved_here(path, name, &id(m), &all)
        })
    })
}

/// Optional user expectations for the readiness checklist. Unset (`None` /
/// empty) means "no expectation": it is never counted for or against.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Expectations {
    pub displays: Vec<DisplayExpectation>,
    /// Power plan GUID (lowercase) the user expects to be active.
    pub power_plan: Option<String>,
    pub game_mode: Option<bool>,
    /// Game Bar background recording ("Record what happened",
    /// HistoricalCaptureEnabled): the setting `game_dvr_off` changes.
    pub background_recording: Option<bool>,
    /// Saved up to 0.8.0 as "Game DVR", which those versions judged by Game
    /// Bar capture as a whole (GameDVR_Enabled / AppCaptureEnabled). Read
    /// once and moved on load (see `Settings::sanitize`), never written.
    #[serde(rename = "game_dvr", skip_serializing)]
    pub legacy_game_dvr: Option<bool>,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Settings {
    /// File format version (0 = written by v0.3 or earlier).
    #[serde(default, deserialize_with = "lenient")]
    pub version: u32,
    /// Theme id (see `ThemeId::as_str`).
    #[serde(default)]
    pub theme: String,
    /// Accent override as "#RRGGBB"; `None` = theme default.
    #[serde(default)]
    pub accent: Option<String>,
    /// Readiness checks the user chose to acknowledge (ids).
    #[serde(default)]
    pub acknowledged_checks: Vec<String>,
    /// Motion preference (v0.4).
    #[serde(default, deserialize_with = "lenient")]
    pub motion: Motion,
    /// Close button hides Warden to the notification area (v0.4). Off by default.
    #[serde(default, deserialize_with = "lenient")]
    pub minimize_to_tray: bool,
    /// Readiness expectations (v0.4).
    #[serde(default, deserialize_with = "lenient")]
    pub expectations: Expectations,
    /// Notify about important new driver-health findings (v0.5). Off by default.
    #[serde(default, deserialize_with = "lenient")]
    pub driver_notifications: bool,
    /// The first-launch welcome has been shown (v0.5). Reopened from Settings.
    #[serde(default, deserialize_with = "lenient")]
    pub onboarding_done: bool,
    /// The tour version last offered (v0.8): people who saw an older tour
    /// get "What's new" once. 0 = a file from before 0.8.
    #[serde(default, deserialize_with = "lenient")]
    pub tour_seen: u32,
    /// The Warden version whose "What's new" was last shown (0.9.1). Empty in
    /// older files, so people upgrading see the current one once.
    #[serde(default, deserialize_with = "lenient")]
    pub whats_new_seen: String,
    /// Glass effects: translucent, layered surfaces (v0.5). On by default; off
    /// gives fully opaque surfaces with the same layout.
    #[serde(default = "on", deserialize_with = "lenient_on")]
    pub glass: bool,
    /// Performance Mode (v0.8): no glass, shadows, gradients or animation and
    /// fewer repaints, for lower-end hardware. Off by default; independent of
    /// the theme, and `glass` / `motion` keep their own values underneath.
    #[serde(default, deserialize_with = "lenient")]
    pub performance_mode: bool,
    /// Sidebar categories the user has open (v0.6), by `Group::id`.
    #[serde(default, deserialize_with = "lenient")]
    pub nav_expanded: Vec<String>,
    /// Check online for a newer hardware knowledge catalogue (v0.8), at most
    /// once a day. On by default; does nothing while the build has no
    /// catalogue address (`knowledge::update::BASE_URL`).
    #[serde(default = "on", deserialize_with = "lenient_on")]
    pub catalogue_updates: bool,
    /// Live ping on Overview and DNS and latency (0.9.0). Off by default: Warden
    /// sends no ping until the user presses Start, and the choice is kept
    /// between launches. Saved as `live_ping_started`: the 0.9.0 source
    /// release also wrote `live_ping` when a ping target was only chosen, so
    /// that older key is ignored and never means "started".
    #[serde(default, rename = "live_ping_started", deserialize_with = "lenient")]
    pub live_ping: bool,
    /// Saves are refused and the file on disk is never saved over: it came
    /// from a newer Warden, or it couldn't be read (`unreadable`).
    #[serde(skip)]
    pub read_only: bool,
    /// The file exists but couldn't be read (locked by another program,
    /// access denied, larger than any settings file Warden writes). Defaults
    /// are used in memory and `read_only` is set, so the file is left as it is.
    #[serde(skip)]
    pub unreadable: bool,
    /// The file was damaged and a copy of it was kept: these are defaults.
    #[serde(skip)]
    pub restarted: bool,
}

/// Said at start when some of Warden's own files (`names`) were damaged and
/// new ones are started.
pub fn restarted_message(names: &[&str]) -> String {
    let (files, was, copies) = match names {
        [one] => (format!("{one} file"), "was", "a new one. A copy of the damaged one was"),
        _ => (format!("{} files", names.join(" and ")), "were", "new ones. Copies of the damaged ones were"),
    };
    format!(
        "Warden's {files} {was} damaged, so Warden started {copies} kept in its data folder (Settings > Open folder)."
    )
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: SETTINGS_VERSION,
            theme: ThemeId::default().as_str().to_string(),
            accent: None,
            acknowledged_checks: Vec::new(),
            motion: Motion::default(),
            minimize_to_tray: false,
            expectations: Expectations::default(),
            driver_notifications: false,
            onboarding_done: false,
            tour_seen: 0,
            whats_new_seen: String::new(),
            glass: true,
            performance_mode: false,
            nav_expanded: Vec::new(),
            catalogue_updates: true,
            live_ping: false,
            read_only: false,
            unreadable: false,
            restarted: false,
        }
    }
}

/// Why changes aren't saved when the settings file couldn't be read.
pub const UNREADABLE_MESSAGE: &str =
    "Warden couldn't read its settings file, so changes made now won't be saved. Your file was left as it is.";

/// Why changes aren't saved when the settings file is from a newer Warden.
pub const NEWER_MESSAGE: &str =
    "Settings were saved by a newer version of Warden, so this version won't overwrite them.";

/// Serialises concurrent saves (they may run on worker threads).
static SAVE_LOCK: Mutex<()> = Mutex::new(());

impl Settings {
    pub fn path() -> PathBuf {
        crate::util::data_dir().join("settings.json")
    }

    /// Load from disk; never fails (defaults on any problem).
    pub fn load() -> Settings {
        Self::load_from(&Self::path())
    }

    /// [`Settings::load`] from `path`. A file that can't be parsed is kept
    /// as `settings.corrupt-*.json` before defaults are used (the next save
    /// replaces it), a leading byte-order mark is accepted, and a file from a
    /// newer Warden is never saved over, even when this version can't parse it.
    /// A file that exists but can't be read (locked, access denied, too
    /// large) gives defaults that are never saved, so it is left as it is;
    /// only a missing file is a first run.
    pub(crate) fn load_from(path: &std::path::Path) -> Settings {
        let bytes = match crate::safe_fs::read_data_file(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Settings::default(),
            Err(_) => return Settings { read_only: true, unreadable: true, ..Settings::default() },
        };
        // Replaced only once a copy was kept.
        let damaged = || {
            let kept = crate::backup::preserve_damaged_once(path, &bytes);
            Settings { restarted: kept, read_only: !kept, unreadable: !kept, ..Settings::default() }
        };
        let Ok(text) = String::from_utf8(bytes.clone()) else {
            return damaged();
        };
        let text = crate::backup::strip_bom(text);
        if text.trim().is_empty() {
            return Settings::default();
        }
        let newer = crate::backup::file_version(&text).is_some_and(|v| v > SETTINGS_VERSION as u64);
        if serde_json::from_str::<Settings>(&text).is_err() {
            if newer {
                return Settings { read_only: true, ..Settings::default() };
            }
            return damaged();
        }
        Self::from_json(&text)
    }

    /// Why changes aren't being saved, if they aren't (shown to the user).
    pub fn not_saved_reason(&self) -> Option<&'static str> {
        if self.unreadable {
            Some(UNREADABLE_MESSAGE)
        } else if self.read_only {
            Some(NEWER_MESSAGE)
        } else {
            None
        }
    }

    /// Parse + sanitise. Garbage → defaults; unknown theme → OLED; bad hex → no accent.
    pub fn from_json(s: &str) -> Settings {
        let mut st: Settings = serde_json::from_str(s).unwrap_or_default();
        st.sanitize();
        st
    }

    fn sanitize(&mut self) {
        if self.version > SETTINGS_VERSION {
            // Written by a newer Warden: use what we understand, never write back.
            self.read_only = true;
        } else {
            self.version = SETTINGS_VERSION;
        }
        self.theme = ThemeId::from_str(&self.theme).unwrap_or_default().as_str().to_string();
        self.accent = self.accent.as_deref().and_then(theme::parse_hex).map(theme::to_hex);
        self.migrate_game_dvr_expectation();
        self.acknowledged_checks.retain(|c| !c.trim().is_empty());
        self.acknowledged_checks.dedup();
        let e = &mut self.expectations;
        e.displays.retain(|d| !d.device_name.trim().is_empty());
        for d in e.displays.iter_mut() {
            if matches!(d.resolution, Some((w, h)) if w == 0 || h == 0 || w > 16_384 || h > 16_384) {
                d.resolution = None;
            }
            if matches!(d.refresh_hz, Some(hz) if !hz.is_finite() || hz <= 0.0 || hz > 1_000.0) {
                d.refresh_hz = None;
            }
        }
        e.power_plan = e.power_plan.take().map(|g| g.trim().to_ascii_lowercase()).filter(|g| is_guid(g));
    }

    /// The "Game DVR" expectation from 0.8.0 or earlier meant Game Bar capture
    /// as a whole; it now means background recording, which is part of it.
    /// - "off" (no Game Bar capture) includes no background recording: kept
    ///   as background recording off.
    /// - "on" said the user uses Game Bar capture, not necessarily background
    ///   recording (off by default). Carrying it over as "on" would flag the
    ///   Windows default, so it isn't carried over: the readiness check is
    ///   acknowledged instead ("You use background recording intentionally"),
    ///   so recording that is on is never flagged and off counts as fine.
    ///
    /// An expectation already set the new way wins. The old field is never
    /// written back, so this runs once per settings file.
    fn migrate_game_dvr_expectation(&mut self) {
        let e = &mut self.expectations;
        match e.legacy_game_dvr.take() {
            Some(_) if e.background_recording.is_some() => {}
            Some(false) => e.background_recording = Some(false),
            Some(true) if !self.acknowledged_checks.iter().any(|c| c == "game_dvr") => {
                self.acknowledged_checks.push("game_dvr".into());
            }
            Some(true) | None => {}
        }
    }

    pub fn theme_id(&self) -> ThemeId {
        ThemeId::from_str(&self.theme).unwrap_or_default()
    }

    pub fn accent_color(&self) -> Option<eframe::egui::Color32> {
        self.accent.as_deref().and_then(theme::parse_hex)
    }

    /// Atomic write: settings.json.tmp then rename over settings.json.
    /// Refused (with a message) for a file written by a newer Warden or one
    /// that couldn't be read.
    pub fn save(&self) -> Result<(), String> {
        if let Some(reason) = self.not_saved_reason() {
            return Err(reason.into());
        }
        let _guard = match SAVE_LOCK.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        let path = Self::path();
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        crate::safe_fs::replace_file(&path, json.as_bytes()).map_err(|e| format!("Could not save settings: {e}"))
    }
}

/// `xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx` (hex, any version).
fn is_guid(s: &str) -> bool {
    s.len() == 36
        && s.char_indices().all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_hexdigit() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_falls_back_to_defaults() {
        for s in ["", "not json", "[]", "{\"theme\": 5}", "null"] {
            assert_eq!(Settings::from_json(s), Settings::default(), "{s:?}");
        }
        assert_eq!(Settings::default().theme_id(), ThemeId::Oled);
        assert_eq!(Settings::default().accent, None);
    }

    #[test]
    fn unknown_theme_becomes_oled() {
        let s = Settings::from_json(r##"{"theme":"vaporwave","accent":"#6495FF"}"##);
        assert_eq!(s.theme, "oled");
        assert_eq!(s.theme_id(), ThemeId::Oled);
        assert_eq!(s.accent.as_deref(), Some("#6495FF"));
    }

    #[test]
    fn invalid_accent_is_ignored() {
        let s = Settings::from_json(r##"{"theme":"ember","accent":"#12345Z"}"##);
        assert_eq!(s.theme_id(), ThemeId::Ember);
        assert_eq!(s.accent, None);
        assert_eq!(s.accent_color(), None);
    }

    /// A settings file from 0.9.0 has no device path: read as before.
    #[test]
    fn display_expectations_from_before_the_device_path_still_load() {
        let s = Settings::from_json(
            r#"{"expectations":{"displays":[{"device_name":"\\\\.\\DISPLAY1","friendly_name":"AW","resolution":null,"refresh_hz":360.0}]}}"#,
        );
        let d = &s.expectations.displays[0];
        assert_eq!((d.device_name.as_str(), d.device_path.as_deref()), (r"\\.\DISPLAY1", None));
        assert_eq!(d.refresh_hz, Some(360.0));
        let mut m = crate::display::Monitor {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: Some("AW".into()),
            device_path: Some("A".into()),
            ..Default::default()
        };
        assert!(d.is_for(&m));
        m.friendly_name = Some("Side".into());
        assert!(!d.is_for(&m), "another monitor has that number now");
    }

    #[test]
    fn an_expectation_follows_its_monitor_to_another_port() {
        let on = |port: u32| crate::display::Monitor {
            friendly_name: Some("AW".into()),
            device_path: Some(format!(r"\\?\DISPLAY#DELA238#7&2691&0&UID{port}#{{e6f07b5f}}")),
            ..Default::default()
        };
        let saved = |port: u32| DisplayExpectation {
            friendly_name: Some("AW".into()),
            device_path: on(port).device_path,
            ..Default::default()
        };
        let (a, b) = (on(256), on(260));
        assert_eq!(expectation_for(&[saved(256)], &b, std::slice::from_ref(&b)), Some(0));
        // Its own entry comes first, and two identical monitors aren't guessed at.
        assert_eq!(expectation_for(&[saved(256), saved(260)], &b, std::slice::from_ref(&b)), Some(1));
        assert_eq!(expectation_for(&[saved(256)], &b, &[a, b.clone()]), None);
        assert_eq!(expectation_for(&[saved(256)], &b, &[b.clone(), on(261)]), None);
    }

    #[test]
    fn valid_settings_round_trip() {
        let s = Settings {
            theme: "light".into(),
            accent: Some("#35D6A0".into()),
            acknowledged_checks: vec!["hags".into()],
            motion: Motion::Reduced,
            minimize_to_tray: true,
            expectations: Expectations {
                displays: vec![DisplayExpectation {
                    device_name: r"\\.\DISPLAY1".into(),
                    friendly_name: Some("AW2524HF".into()),
                    device_path: Some(r"\\?\DISPLAY#DELA238#1#{e6f0}".into()),
                    resolution: Some((1920, 1080)),
                    refresh_hz: Some(360.0),
                }],
                power_plan: Some("e9a42b02-d5df-448d-aa00-03f14749eb61".into()),
                game_mode: Some(true),
                background_recording: Some(false),
                legacy_game_dvr: None,
            },
            ..Settings::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(Settings::from_json(&json), s);
        // Missing fields use defaults; hex is normalised.
        let s = Settings::from_json(r#"{"theme":"Midnight","accent":"35d6a0"}"#);
        assert_eq!(s.theme, "midnight");
        assert_eq!(s.accent.as_deref(), Some("#35D6A0"));
        assert!(s.acknowledged_checks.is_empty());
    }

    /// 0.8.0 and earlier saved "game_dvr", judged by Game Bar capture as a
    /// whole. It moves to background recording on load (see
    /// `migrate_game_dvr_expectation`) and is never written back.
    #[test]
    fn a_game_dvr_expectation_from_080_moves_to_background_recording() {
        let off = Settings::from_json(r#"{"version":2,"expectations":{"game_mode":true,"game_dvr":false}}"#);
        assert_eq!(off.expectations.background_recording, Some(false), "off includes recording off");
        assert_eq!(off.expectations.legacy_game_dvr, None);
        assert!(off.acknowledged_checks.is_empty());
        let saved = serde_json::to_value(&off).unwrap();
        assert!(saved["expectations"].get("game_dvr").is_none(), "never written back");
        assert_eq!(saved["expectations"]["background_recording"], false);
        assert_eq!(Settings::from_json(&saved.to_string()), off, "loads the same again");

        // "On" meant "I use Game Bar capture": no expectation, and the check
        // is acknowledged, so it never nags either way.
        let on =
            Settings::from_json(r#"{"version":1,"acknowledged_checks":["hags"],"expectations":{"game_dvr":true}}"#);
        assert_eq!(on.expectations.background_recording, None);
        assert_eq!(on.acknowledged_checks, vec!["hags".to_string(), "game_dvr".to_string()]);
        let again = Settings::from_json(&serde_json::to_string(&on).unwrap());
        assert_eq!(again.acknowledged_checks, on.acknowledged_checks, "added once");

        // An expectation already set the new way wins.
        let both = Settings::from_json(r#"{"expectations":{"background_recording":true,"game_dvr":false}}"#);
        assert_eq!(both.expectations.background_recording, Some(true));
        assert!(both.acknowledged_checks.is_empty());
    }

    #[test]
    fn v03_file_loads_unchanged_with_new_defaults() {
        // Exact shape written by v0.3.0.
        let v03 = r##"{
  "theme": "oled",
  "accent": null,
  "acknowledged_checks": ["hags"]
}"##;
        let s = Settings::from_json(v03);
        assert_eq!(s.theme, "oled");
        assert_eq!(s.acknowledged_checks, vec!["hags".to_string()]);
        assert_eq!(s.motion, Motion::FollowWindows);
        assert!(!s.minimize_to_tray, "tray is off by default");
        assert!(!s.onboarding_done, "older files show the welcome once");
        assert_eq!(s.expectations, Expectations::default());
        assert_eq!(s.version, SETTINGS_VERSION, "upgraded in memory");
        assert!(!s.read_only);
    }

    #[test]
    fn bad_new_field_does_not_reset_other_settings() {
        let s = Settings::from_json(
            r##"{"theme":"ember","accent":"#35D6A0","motion":"sideways","minimize_to_tray":"yes","expectations":7,"version":"x"}"##,
        );
        assert_eq!(s.theme_id(), ThemeId::Ember);
        assert_eq!(s.accent.as_deref(), Some("#35D6A0"));
        assert_eq!(s.motion, Motion::FollowWindows);
        assert!(!s.minimize_to_tray);
        assert_eq!(s.expectations, Expectations::default());
        assert!(!s.read_only);
    }

    /// Review L9: a v0.7 file (version 1) loads writable and is saved as
    /// version 2, which a v0.7 build (SETTINGS_VERSION 1) opens read-only.
    #[test]
    fn v07_files_upgrade_and_v08_files_are_newer_for_v07() {
        assert_eq!(SETTINGS_VERSION, 2);
        let s = Settings::from_json(r#"{"version":1,"theme":"forest","onboarding_done":true}"#);
        assert!(!s.read_only);
        assert_eq!(s.version, 2);
        let saved: serde_json::Value = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(saved["version"], 2);
        assert!(saved["version"].as_u64().unwrap() > 1, "a v0.7 build treats it as newer");
    }

    #[test]
    fn newer_file_is_read_only() {
        let s = Settings::from_json(r#"{"version":99,"theme":"light","future_field":true}"#);
        assert!(s.read_only);
        assert_eq!(s.version, 99, "version kept so it is never downgraded");
        assert_eq!(s.theme_id(), ThemeId::Light);
        assert!(s.save().is_err(), "never overwrites a newer file");
    }

    #[test]
    fn tour_seen_round_trips_and_older_files_read_as_zero() {
        // A 0.7 file: the welcome was seen, the 0.8 tour was not.
        let old = Settings::from_json(r#"{"theme": "oled", "onboarding_done": true}"#);
        assert!(old.onboarding_done);
        assert_eq!(old.tour_seen, 0);
        let s = Settings { onboarding_done: true, tour_seen: 2, ..Default::default() };
        let back = Settings::from_json(&serde_json::to_string(&s).unwrap());
        assert_eq!(back.tour_seen, 2);
        let bad = Settings::from_json(r#"{"tour_seen": "two"}"#);
        assert_eq!(bad.tour_seen, 0);
    }

    #[test]
    fn whats_new_seen_round_trips_and_older_files_read_as_empty() {
        // A 0.9.0 file: no record of which "What's new" was shown.
        let old = Settings::from_json(r#"{"onboarding_done": true, "tour_seen": 2}"#);
        assert_eq!(old.whats_new_seen, "");
        let s = Settings { whats_new_seen: "0.9.1".into(), ..Default::default() };
        let back = Settings::from_json(&serde_json::to_string(&s).unwrap());
        assert_eq!(back.whats_new_seen, "0.9.1");
        assert_eq!(Settings::from_json(r#"{"whats_new_seen": 5}"#).whats_new_seen, "", "a bad value reads as empty");
    }

    #[test]
    fn onboarding_flag_round_trips_and_tolerates_bad_values() {
        let s = Settings { onboarding_done: true, ..Default::default() };
        let back = Settings::from_json(&serde_json::to_string(&s).unwrap());
        assert!(back.onboarding_done);
        let bad = Settings::from_json(r#"{"theme": "forest", "onboarding_done": "yes"}"#);
        assert!(!bad.onboarding_done);
        assert_eq!(bad.theme, "forest", "a bad flag never resets other settings");
    }

    #[test]
    fn glass_defaults_on_and_round_trips() {
        assert!(Settings::default().glass);
        assert!(Settings::from_json(r#"{"theme": "forest"}"#).glass, "older files get glass");
        assert!(Settings::from_json(r#"{"glass": "maybe"}"#).glass, "a bad value means the default");
        let off = Settings { glass: false, ..Default::default() };
        assert!(!Settings::from_json(&serde_json::to_string(&off).unwrap()).glass);
    }

    #[test]
    fn live_ping_is_opt_in_and_round_trips() {
        assert!(!Settings::default().live_ping);
        assert!(!Settings::from_json(r#"{"theme": "forest"}"#).live_ping, "older files: off until started");
        assert!(!Settings::from_json(r#"{"live_ping_started": 3}"#).live_ping, "a bad value means off");
        assert!(
            !Settings::from_json(r#"{"live_ping": true}"#).live_ping,
            "the 0.9.0 key could mean only a chosen target: ignored, so ping stays off"
        );
        assert!(Settings::from_json(r#"{"live_ping_started": true}"#).live_ping);
        let on = Settings { live_ping: true, ..Default::default() };
        assert!(Settings::from_json(&serde_json::to_string(&on).unwrap()).live_ping);
    }

    #[test]
    fn catalogue_updates_default_on_and_round_trip() {
        assert!(Settings::default().catalogue_updates);
        assert!(Settings::from_json(r#"{"theme": "forest"}"#).catalogue_updates, "older files get it on");
        assert!(Settings::from_json(r#"{"catalogue_updates": 3}"#).catalogue_updates, "a bad value means on");
        let off = Settings { catalogue_updates: false, ..Default::default() };
        assert!(!Settings::from_json(&serde_json::to_string(&off).unwrap()).catalogue_updates);
    }

    #[test]
    fn performance_mode_defaults_off_and_keeps_glass_and_motion() {
        assert!(!Settings::default().performance_mode);
        let old = Settings::from_json(r#"{"theme": "ember", "glass": false, "motion": "on"}"#);
        assert!(!old.performance_mode, "0.7 files load with Performance Mode off");
        assert!(!Settings::from_json(r#"{"performance_mode": "fast"}"#).performance_mode);
        let on = Settings { performance_mode: true, glass: true, motion: Motion::On, ..Default::default() };
        let back = Settings::from_json(&serde_json::to_string(&on).unwrap());
        assert!(back.performance_mode);
        assert!(back.glass && back.motion == Motion::On, "the choices underneath survive");
    }

    #[test]
    fn every_07_theme_id_survives_the_upgrade() {
        // Exactly the ids 0.7.0 could save.
        for id in ["oled", "midnight", "forest", "amethyst", "ember", "light"] {
            let s = Settings::from_json(&format!(r##"{{"version":1,"theme":"{id}","accent":"#B58AFF"}}"##));
            assert_eq!(s.theme, id);
            assert_eq!(s.theme_id().as_str(), id);
            assert_eq!(s.accent.as_deref(), Some("#B58AFF"));
        }
        for id in ["graphite", "paper"] {
            assert_eq!(Settings::from_json(&format!(r#"{{"theme":"{id}"}}"#)).theme, id);
        }
    }

    #[test]
    fn motion_resolution() {
        assert!(Motion::FollowWindows.animate(true));
        assert!(!Motion::FollowWindows.animate(false));
        assert!(Motion::On.animate(false));
        assert!(!Motion::Reduced.animate(true));
        for m in Motion::ALL {
            let j = serde_json::to_string(&m).unwrap();
            assert_eq!(serde_json::from_str::<Motion>(&j).unwrap(), m);
        }
        assert_eq!(serde_json::to_string(&Motion::FollowWindows).unwrap(), "\"follow_windows\"");
    }

    #[test]
    fn expectations_are_sanitized() {
        let s = Settings::from_json(
            r#"{"expectations":{"displays":[
                {"device_name":"","resolution":[1920,1080]},
                {"device_name":"\\\\.\\DISPLAY2","resolution":[0,1080],"refresh_hz":-5}
              ],"power_plan":"  E9A42B02-D5DF-448D-AA00-03F14749EB61 ","game_mode":true}}"#,
        );
        let e = &s.expectations;
        assert_eq!(e.displays.len(), 1);
        assert_eq!(e.displays[0].resolution, None);
        assert_eq!(e.displays[0].refresh_hz, None);
        assert_eq!(e.power_plan.as_deref(), Some("e9a42b02-d5df-448d-aa00-03f14749eb61"));
        assert_eq!(e.game_mode, Some(true));
        let s = Settings::from_json(r#"{"expectations":{"power_plan":"balanced"}}"#);
        assert_eq!(s.expectations.power_plan, None);
    }
}

/// Property tests (security review before 1.0): any settings text loads
/// without panicking, loading is stable (what is saved loads back the same),
/// and the file on disk is never changed by loading.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    /// A JSON value of any shape, a few levels deep.
    fn json() -> impl Strategy<Value = serde_json::Value> {
        let leaf = prop_oneof![
            Just(serde_json::Value::Null),
            any::<bool>().prop_map(serde_json::Value::from),
            any::<i64>().prop_map(serde_json::Value::from),
            any::<f64>().prop_map(serde_json::Value::from),
            "(?s).{0,12}".prop_map(serde_json::Value::from),
        ];
        leaf.prop_recursive(3, 16, 4, |inner| {
            prop_oneof![
                proptest::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::from),
                proptest::collection::btree_map("[a-z_]{0,8}", inner, 0..4)
                    .prop_map(|m| serde_json::Value::Object(m.into_iter().collect())),
            ]
        })
    }

    /// A settings object: known field names with values of any shape.
    fn settings_text() -> impl Strategy<Value = String> {
        let field = prop_oneof![
            Just("version"),
            Just("theme"),
            Just("accent"),
            Just("acknowledged_checks"),
            Just("motion"),
            Just("expectations"),
            Just("glass"),
            Just("nav_expanded"),
            Just("tour_seen"),
            Just("catalogue_updates"),
            Just("unknown_field"),
        ];
        proptest::collection::vec((field, json()), 0..6).prop_map(|fields| {
            let m: serde_json::Map<String, serde_json::Value> =
                fields.into_iter().map(|(k, v)| (k.to_string(), v)).collect();
            serde_json::Value::Object(m).to_string()
        })
    }

    fn display() -> impl Strategy<Value = DisplayExpectation> {
        (
            "(?s).{0,16}",
            proptest::option::of("(?s).{0,16}"),
            proptest::option::of("(?s).{0,16}"),
            proptest::option::of(any::<(u32, u32)>()),
            // Refresh rates as Windows reports them (millihertz steps), plus NaN and
            // infinities. serde_json reads some extreme floats (e.g. 1e-236) back one
            // bit off without its float_roundtrip feature; no refresh rate is one.
            proptest::option::of(prop_oneof![
                (-1_000_000i64..2_000_000).prop_map(|m| m as f64 / 1000.0),
                Just(f64::NAN),
                Just(f64::INFINITY),
                Just(f64::NEG_INFINITY),
            ]),
        )
            .prop_map(|(device_name, friendly_name, device_path, resolution, refresh_hz)| DisplayExpectation {
                device_name,
                friendly_name,
                device_path,
                resolution,
                refresh_hz,
            })
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        /// Loading what was saved gives the same settings (sanitising is stable).
        #[test]
        fn any_settings_text_loads_stably(text in prop_oneof![settings_text(), "(?s).{0,200}"]) {
            let s = Settings::from_json(&text);
            let again = Settings::from_json(&serde_json::to_string(&s).unwrap());
            prop_assert_eq!(again, s);
        }

        /// Generated settings, expectations included, load back as sanitised.
        #[test]
        fn generated_settings_round_trip(
            theme in "(?s).{0,12}",
            accent in proptest::option::of("#?[0-9a-fA-F]{0,7}"),
            checks in proptest::collection::vec("(?s).{0,8}", 0..4),
            displays in proptest::collection::vec(display(), 0..3),
            plan in proptest::option::of("(?s).{0,40}"),
            flags in any::<(bool, bool, bool)>(),
        ) {
            let s = Settings {
                theme,
                accent,
                acknowledged_checks: checks,
                minimize_to_tray: flags.0,
                glass: flags.1,
                live_ping: flags.2,
                expectations: Expectations { displays, power_plan: plan, ..Expectations::default() },
                ..Settings::default()
            };
            let once = Settings::from_json(&serde_json::to_string(&s).unwrap());
            prop_assert_eq!(Settings::from_json(&serde_json::to_string(&once).unwrap()), once.clone());
            prop_assert_eq!((once.minimize_to_tray, once.glass, once.live_ping), flags, "plain fields kept");
        }

        /// Any bytes on disk: loading never panics and never changes the file.
        #[test]
        fn loading_never_changes_the_file(bytes in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..256),
            settings_text().prop_map(String::into_bytes),
        ]) {
            let dir = crate::util::proptest_dir("settings");
            let p = dir.0.join("settings.json");
            std::fs::write(&p, &bytes).unwrap();
            let _ = Settings::load_from(&p);
            prop_assert_eq!(std::fs::read(&p).unwrap(), bytes);
        }
    }
}
