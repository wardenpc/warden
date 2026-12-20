//! Hardware snapshot (v0.6, phase 2): the readings the hardware checks use,
//! gathered once with the rest of the hardware read (never polled). Each
//! reading is its own result, so one failure never hides the others.

use crate::hw::{CpuVendor, HwFacts};
use crate::probe::{cpu, edid, pcie, power, storage};

#[derive(Clone, Debug)]
pub struct Platform {
    pub topology: Result<cpu::Topology, String>,
    pub power: Result<power::CpuPower, String>,
    pub microcode: Result<u32, String>,
    pub trim: Result<bool, String>,
    pub volumes: Vec<storage::Volume>,
    pub pcie: Result<Vec<pcie::PcieLink>, String>,
    pub monitors: Vec<MonitorCaps>,
    pub write_caches: Vec<storage::WriteCache>,
    /// System event log history (phase 3).
    pub events: Result<Vec<crate::probe::events::Event>, String>,
    /// Network links (phase 3).
    pub net: Result<Vec<crate::probe::net::NetLink>, String>,
    /// Page file configuration and commit (phase 4).
    pub pagefile: Result<crate::probe::pagefile::Pagefile, String>,
    /// Windows health readings (phase 5). None until read.
    pub winhealth: Option<crate::probe::winhealth::WinHealth>,
    /// Gaming setup readings (0.8 diagnostics). None until read.
    pub gaming: Option<crate::probe::gaming::GamingReadings>,
}

/// One active monitor: what Windows offers and what the monitor advertises.
#[derive(Clone, Debug)]
pub struct MonitorCaps {
    pub label: String,
    /// The graphics adapter driving it.
    pub adapter: Option<String>,
    pub connection: Option<String>,
    pub resolution: Option<(u32, u32)>,
    pub native: Option<(u32, u32)>,
    /// The refresh rate it runs at now.
    pub refresh_hz: Option<f64>,
    /// Refresh rates Windows offers at the current resolution.
    pub offered: Vec<f64>,
    pub bits_per_color: Option<u32>,
    pub edid: Result<edid::Edid, String>,
}

pub(crate) fn monitors() -> Vec<MonitorCaps> {
    crate::display::collect()
        .monitors
        .iter()
        .map(|m| MonitorCaps {
            label: crate::display::monitor_label(m),
            adapter: m.adapter.clone(),
            connection: m.connection.clone(),
            resolution: m.resolution,
            native: m.native_resolution,
            refresh_hz: m.refresh_hz,
            offered: m.refresh_rates.clone(),
            bits_per_color: m.bits_per_color,
            edid: match (&m.device_path, m.edid_ids) {
                (Some(p), Some(ids)) => edid::read(p, ids),
                _ => Err("Windows didn't report the monitor's identity".into()),
            },
        })
        .collect()
}

impl Default for Platform {
    fn default() -> Self {
        fn not_read<T>() -> Result<T, String> {
            Err("not read".to_string())
        }
        Platform {
            topology: not_read(),
            power: not_read(),
            microcode: not_read(),
            trim: not_read(),
            volumes: Vec::new(),
            pcie: not_read(),
            monitors: Vec::new(),
            write_caches: Vec::new(),
            events: not_read(),
            net: not_read(),
            pagefile: not_read(),
            winhealth: None,
            gaming: None,
        }
    }
}

/// Read everything: registry, Win32 and in-process WMI reads. No PowerShell is
/// started (the gaming readings used to start one; 0.9 reads them in process).
pub fn collect() -> Platform {
    Platform {
        topology: cpu::read(),
        power: power::read(),
        microcode: cpu::microcode_revision(),
        trim: storage::trim_enabled(),
        volumes: storage::volumes(),
        pcie: pcie::read(),
        monitors: monitors(),
        write_caches: storage::write_caches(),
        events: crate::probe::events::read(),
        net: crate::probe::net::read(),
        pagefile: crate::probe::pagefile::read(),
        winhealth: Some(crate::probe::winhealth::WinHealth::read()),
        gaming: Some(crate::probe::gaming::read()),
    }
}

/// Replace guesses made from the CPU name with what Windows reports:
/// CCD count from L3 domains (AMD), hybrid from efficiency classes.
pub fn refine_facts(facts: &mut HwFacts, p: &Platform) {
    let (Some(cpu), Ok(t)) = (facts.cpu.as_mut(), p.topology.as_ref()) else { return };
    cpu.cores = Some(t.cores.len() as u32);
    cpu.threads = Some(t.threads() as u32);
    cpu.hybrid = Some(t.hybrid());
    if cpu.vendor == CpuVendor::Amd && !t.l3.is_empty() {
        cpu.ccds = Some(t.l3.len() as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::probe::cpu::fixtures;

    #[test]
    fn topology_replaces_name_based_guesses() {
        let mut facts =
            HwFacts { cpu: Some(crate::hw::cpu_facts("AMD Ryzen 9 9950X3D", None, None)), ..Default::default() };
        let p = Platform { topology: cpu::parse(&fixtures::dual_ccd(96, 32)), ..Default::default() };
        refine_facts(&mut facts, &p);
        let c = facts.cpu.unwrap();
        assert_eq!((c.cores, c.threads, c.ccds, c.hybrid), (Some(16), Some(32), Some(2), Some(false)));
        assert!(c.dual_ccd_x3d());
    }

    #[test]
    fn an_unreadable_topology_keeps_the_existing_facts() {
        let mut facts =
            HwFacts { cpu: Some(crate::hw::cpu_facts("AMD Ryzen 7 9800X3D", Some(8), Some(16))), ..Default::default() };
        let before = facts.cpu.clone().unwrap();
        refine_facts(&mut facts, &Platform::default());
        let after = facts.cpu.unwrap();
        assert_eq!((before.cores, before.ccds), (after.cores, after.ccds));
    }
}
