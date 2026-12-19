//! One read of the whole PC (hardware intelligence phase 1): hardware facts,
//! the inventory, the platform details and the driver report, taken together
//! so every page judges the same reading. Read once after start-up and again
//! on Refresh; no polling. The hardware identification is saved, and the
//! first read of each start says what changed since the last one
//! (`hw_profile`).

use crate::drivers::{self, Assessment, DriverReport};
use crate::hw::HwFacts;
use crate::platform::Platform;
use crate::sysinfo::SystemInfo;

pub struct SystemSnapshot {
    /// Canonical facts, refined from the platform details (CPU layout).
    pub facts: HwFacts,
    pub inventory: SystemInfo,
    /// Firmware, topology and device details for the hardware checks.
    pub platform: Platform,
    pub drivers: DriverReport,
    /// How Windows booted and whether Secure Boot is on (for the BIOS guide).
    pub firmware: Option<crate::firmware::FirmwareType>,
    pub secure_boot: Result<Option<bool>, String>,
    /// Important driver findings that are new since the last check.
    pub new_findings: Vec<Assessment>,
    /// Hardware identification and what changed since the last start.
    pub hardware: crate::hw_profile::HardwareReading,
    /// When this read finished.
    pub read_at: std::time::Instant,
}

/// Read everything (blocking: run it on a worker thread).
pub fn collect() -> SystemSnapshot {
    if let Some(path) = crate::util::test_hardware() {
        return collect_simulated(&path);
    }
    let (mut facts, inventory) = crate::hw::collect_all();
    let platform = crate::platform::collect();
    crate::platform::refine_facts(&mut facts, &platform);
    let drivers = drivers::collect(&facts, &inventory);
    let new_findings = drivers::take_new_findings(&drivers.items);
    let profile = crate::hw_profile::HardwareProfile::identify(&inventory, &facts);
    let changes = crate::hw_profile::startup_check(&profile);
    SystemSnapshot {
        facts,
        inventory,
        platform,
        drivers,
        firmware: crate::firmware::firmware_type(),
        secure_boot: crate::firmware::secure_boot(),
        new_findings,
        hardware: crate::hw_profile::HardwareReading { profile, changes },
        read_at: std::time::Instant::now(),
    }
}

/// Test builds only (`util::test_hardware`): the hardware comes from a
/// simulated profile file instead of this PC. Platform readings (topology,
/// PCIe links, monitors, events) belong to the real PC, so they are left
/// unread rather than mixed with simulated hardware, unless the file stages
/// them (`"stage"`, test-instance builds: see `crate::stage`). A file that can't be
/// loaded gives an empty reading with the error, never this PC's hardware.
fn collect_simulated(path: &std::path::Path) -> SystemSnapshot {
    #[allow(unused_mut)]
    let (mut facts, inventory, firmware, secure_boot, name, stage) = match crate::hw_profile::load_simulated(path) {
        Ok(s) => (s.facts, s.info, s.firmware, s.secure_boot, s.name, s.stage),
        Err(e) => {
            let msg = format!("Simulated hardware profile couldn't be loaded: {e}");
            let info = SystemInfo { errors: vec![msg.clone()], ..Default::default() };
            let facts = HwFacts { errors: vec![msg], ..Default::default() };
            (facts, info, None, None, path.display().to_string(), None)
        }
    };
    // Staged readings (test-instance builds): this PC's platform details,
    // read-only, with the staged ones replaced; the staged PC reports no
    // device problems. Without a stage: nothing from this PC.
    #[cfg(feature = "test-instance")]
    let (platform, staged) = match &stage {
        Some(stage) => {
            let mut p = crate::platform::collect();
            facts.errors.extend(crate::stage::apply(&mut p, stage));
            (p, true)
        }
        None => (Platform::default(), false),
    };
    #[cfg(not(feature = "test-instance"))]
    let (platform, staged) = {
        let _ = &stage;
        (Platform::default(), false)
    };
    let items = drivers::assess(&facts, &inventory, &[], staged, drivers::ADVISORIES);
    let drivers = DriverReport { items, problems_read: staged, errors: facts.errors.clone() };
    let mut profile = crate::hw_profile::HardwareProfile::identify(&inventory, &facts);
    profile.simulated = Some(name);
    let changes = crate::hw_profile::startup_check(&profile);
    SystemSnapshot {
        facts,
        inventory,
        platform,
        drivers,
        firmware,
        secure_boot: Ok(secure_boot),
        new_findings: Vec::new(),
        hardware: crate::hw_profile::HardwareReading { profile, changes },
        read_at: std::time::Instant::now(),
    }
}
