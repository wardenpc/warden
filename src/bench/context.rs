//! The PC's setup when a run was imported (v0.6, benchmark context).
//!
//! Windows settings that change frame rates without touching the game: the
//! power plan, Windows build, Game Mode, GPU scheduling, Game Bar capture,
//! memory integrity and the graphics driver. Recorded when a run is imported
//! (Warden can't know the setup at capture time), so a comparison can say
//! "these runs were recorded under different power plans". Only reads.

use serde::{Deserialize, Serialize};

/// Older than this after the capture, the snapshot may not describe the run.
pub const STALE_AFTER_SECS: u64 = 2 * 3600;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunContext {
    /// Unix seconds when this was read (the import).
    pub recorded_at: u64,
    pub windows_build: Option<String>,
    pub power_plan: Option<String>,
    pub game_mode: Option<String>,
    pub gpu_scheduling: Option<String>,
    pub game_capture: Option<String>,
    pub memory_integrity: Option<String>,
    /// "AMD Radeon RX 9070 XT: 32.0.31035.1003" (from Warden's last driver read).
    pub graphics_drivers: Vec<String>,
    /// Each active display's mode ("AW2524HF 1920 × 1080 @ 500 Hz"), primary first.
    pub displays: Vec<String>,
    /// "Plugged in" or "Battery": laptops run slower on battery.
    pub power_source: Option<String>,
}

/// One setting that differs between two groups of runs.
#[derive(Clone, Debug, PartialEq)]
pub struct SetupDiff {
    pub setting: &'static str,
    pub baseline: String,
    pub compared: String,
}

impl RunContext {
    fn fields(&self) -> [(&'static str, Option<String>); 9] {
        let drivers = (!self.graphics_drivers.is_empty()).then(|| self.graphics_drivers.join("; "));
        let displays = (!self.displays.is_empty()).then(|| self.displays.join("; "));
        [
            ("Power plan", self.power_plan.clone()),
            ("Graphics driver", drivers),
            ("Windows build", self.windows_build.clone()),
            ("Game Mode", self.game_mode.clone()),
            ("Hardware-accelerated GPU scheduling", self.gpu_scheduling.clone()),
            ("Game Bar background recording", self.game_capture.clone()),
            ("Memory integrity", self.memory_integrity.clone()),
            ("Display mode", displays),
            ("Power source", self.power_source.clone()),
        ]
    }

    /// Recorded long after the capture, so it may not describe the run.
    pub fn stale_for(&self, captured_at: Option<u64>) -> bool {
        captured_at.is_some_and(|c| self.recorded_at.saturating_sub(c) > STALE_AFTER_SECS)
    }
}

/// Pure: settings whose values differ between two groups. A group's value is
/// the set of values its runs had ("A / B" when its own runs differ). Runs
/// without a snapshot are left out; a setting unknown on either side isn't
/// compared.
pub fn differences(baseline: &[&RunContext], compared: &[&RunContext]) -> Vec<SetupDiff> {
    let values = |group: &[&RunContext], i: usize| -> Vec<String> {
        let mut v: Vec<String> = group.iter().filter_map(|c| c.fields()[i].1.clone()).collect();
        v.sort();
        v.dedup();
        v
    };
    let names = RunContext::default().fields().map(|(n, _)| n);
    let mut out = Vec::new();
    for (i, setting) in names.into_iter().enumerate() {
        let (b, c) = (values(baseline, i), values(compared, i));
        if !b.is_empty() && !c.is_empty() && b != c {
            out.push(SetupDiff { setting, baseline: b.join(" / "), compared: c.join(" / ") });
        }
    }
    out
}

fn on_off(v: Option<u32>, on: u32, off: u32) -> Option<String> {
    match v {
        Some(x) if x == on => Some("On".into()),
        Some(x) if x == off => Some("Off".into()),
        Some(x) => Some(format!("value {x}")),
        None => Some("Windows default".into()),
    }
}

/// Read the current setup (blocking: runs `powercfg /list`; worker thread).
pub fn capture() -> RunContext {
    let a = crate::audit::read();
    let hvci = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Control\DeviceGuard\Scenarios\HypervisorEnforcedCodeIntegrity",
            winreg::enums::KEY_READ,
        )
        .ok()
        .map(|k| k.get_value::<u32, _>("Enabled").ok());
    let build = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion", winreg::enums::KEY_READ)
        .ok()
        .and_then(|k| {
            let b: String = k.get_value("CurrentBuild").ok()?;
            let ubr: Option<u32> = k.get_value("UBR").ok();
            Some(match ubr {
                Some(u) => format!("{b}.{u}"),
                None => b,
            })
        });
    let h = crate::driver_history::load();
    let now = crate::util::now();
    RunContext {
        recorded_at: now,
        windows_build: build,
        power_plan: a.active_plan().map(|p| p.label()),
        game_mode: a.game_mode.as_ref().ok().and_then(|g| on_off(g.auto_game_mode, 1, 0)),
        gpu_scheduling: a.hags.as_ref().ok().and_then(|v| on_off(*v, 2, 1)),
        // Background recording, the same value the tweak and readiness judge.
        game_capture: a.background_recording.as_ref().ok().and_then(|v| on_off(*v, 1, 0)),
        memory_integrity: match hvci {
            Some(v) => on_off(v, 1, 0),
            // No key: never configured on this PC.
            None => Some("Not configured".into()),
        },
        graphics_drivers: crate::driver_history::latest(&h, "Gpu"),
        power_source: crate::hw::on_ac_now().map(|ac| if ac { "Plugged in" } else { "Battery" }.into()),
        displays: crate::display::collect()
            .monitors
            .iter()
            .map(|m| {
                let res = m.resolution.map(crate::display::fmt_res).unwrap_or_else(|| "unknown resolution".into());
                let hz = m.refresh_hz.map(|h| format!(" @ {h:.0} Hz")).unwrap_or_default();
                format!("{} {res}{hz}", crate::display::monitor_label(m))
            })
            .collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx(plan: &str, driver: &str) -> RunContext {
        RunContext {
            recorded_at: 1_000,
            power_plan: Some(plan.into()),
            graphics_drivers: vec![format!("GPU: {driver}")],
            game_mode: Some("On".into()),
            ..Default::default()
        }
    }

    #[test]
    fn differences_between_groups() {
        let a = ctx("Balanced", "1.0");
        let b = ctx("High performance", "1.0");
        let c = ctx("Balanced", "2.0");
        let d = differences(&[&a], &[&b]);
        assert_eq!(
            d,
            vec![SetupDiff { setting: "Power plan", baseline: "Balanced".into(), compared: "High performance".into() }]
        );
        // Before on battery, after with the charger: not the change's doing.
        let on = |s: &str| RunContext { power_source: Some(s.into()), ..a.clone() };
        assert_eq!(differences(&[&on("Battery")], &[&on("Plugged in")])[0].setting, "Power source");
        // Mixed group: both values listed.
        let d = differences(&[&a, &b], &[&c]);
        assert_eq!(d[0].baseline, "Balanced / High performance");
        assert_eq!(d[1].setting, "Graphics driver");
        // Identical: nothing. Unknown on one side: not compared.
        assert!(differences(&[&a], &[&a.clone()]).is_empty());
        let unknown = RunContext { recorded_at: 5, ..Default::default() };
        assert!(differences(&[&a], &[&unknown]).is_empty());
        assert!(differences(&[], &[&a]).is_empty());
    }

    #[test]
    fn staleness_is_relative_to_capture() {
        let c = RunContext { recorded_at: 10_000, ..Default::default() };
        assert!(!c.stale_for(None), "no capture time: nothing to compare");
        assert!(!c.stale_for(Some(10_000 - STALE_AFTER_SECS)));
        assert!(c.stale_for(Some(10_000 - STALE_AFTER_SECS - 1)));
    }

    #[test]
    fn old_files_without_a_context_still_load() {
        let c: RunContext = serde_json::from_str("{}").unwrap();
        assert_eq!(c, RunContext::default());
    }

    #[test]
    fn reads_this_pc() {
        // Read-only.
        println!("{:#?}", capture());
    }
}
