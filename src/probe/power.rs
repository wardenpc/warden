//! Processor settings of the active power plan (v0.6, phase 2), read through
//! the documented power API (`PowerGetActiveScheme`, `PowerReadACValueIndex`).
//! Read-only and locale-independent, unlike parsing `powercfg` output. Hidden
//! settings are read the same way; Warden changes none of them here.
//!
//! Values are for "plugged in" (AC). Laptops on battery use separate values,
//! which Warden doesn't judge: battery behaviour is meant to save power.

use windows_sys::core::GUID;

/// The active plan's processor settings. `None`: Windows didn't return it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CpuPower {
    /// Maximum processor state, percent.
    pub max_state: Option<u32>,
    /// Minimum processor state, percent.
    pub min_state: Option<u32>,
    /// Processor performance boost mode (0 = disabled, 1 = enabled, 2 = aggressive, ...).
    pub boost_mode: Option<u32>,
    /// Energy performance preference, 0 (performance) to 100 (efficiency).
    pub epp: Option<u32>,
    /// PCI Express link state power management (0 = off, 1 = moderate, 2 = maximum).
    pub aspm: Option<u32>,
    /// Windows' default boost mode and EPP for plans like the active one
    /// (what a correction would restore).
    pub boost_default: Option<u32>,
    pub epp_default: Option<u32>,
    /// The same two settings for the performance cores of a hybrid processor,
    /// where the ones above apply to the efficiency cores. None on others.
    pub fast_max_state: Option<u32>,
    pub fast_epp: Option<u32>,
}

impl CpuPower {
    /// The limit that matters in games: the performance cores' own on a hybrid
    /// processor.
    pub fn game_max_state(&self) -> Option<u32> {
        self.fast_max_state.or(self.max_state)
    }
}

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> GUID {
    GUID { data1: d1, data2: d2, data3: d3, data4: d4 }
}

/// SUB_PROCESSOR.
const SUB_PROCESSOR: GUID = guid(0x54533251, 0x82be, 0x4824, [0x96, 0xc1, 0x47, 0xb6, 0x0b, 0x74, 0x0d, 0x00]);
/// PROCTHROTTLEMAX.
const MAX_STATE: GUID = guid(0xbc5038f7, 0x23e0, 0x4960, [0x96, 0xda, 0x33, 0xab, 0xaf, 0x59, 0x35, 0xec]);
/// PROCTHROTTLEMAX1: as above for efficiency class 1, the faster cores of a hybrid processor.
const FAST_MAX_STATE: GUID = guid(0xbc5038f7, 0x23e0, 0x4960, [0x96, 0xda, 0x33, 0xab, 0xaf, 0x59, 0x35, 0xed]);
/// PROCTHROTTLEMIN.
const MIN_STATE: GUID = guid(0x893dee8e, 0x2bef, 0x41e0, [0x89, 0xc6, 0xb5, 0x5d, 0x09, 0x29, 0x96, 0x4c]);
/// PERFBOOSTMODE.
const BOOST_MODE: GUID = guid(0xbe337238, 0x0d82, 0x4146, [0xa9, 0x60, 0x4f, 0x37, 0x49, 0xd4, 0x70, 0xc7]);
/// PERFEPP.
const EPP: GUID = guid(0x36687f9e, 0xe3a5, 0x4dbf, [0xb1, 0xdc, 0x15, 0xeb, 0x38, 0x1c, 0x68, 0x63]);
/// PERFEPP1.
const FAST_EPP: GUID = guid(0x36687f9e, 0xe3a5, 0x4dbf, [0xb1, 0xdc, 0x15, 0xeb, 0x38, 0x1c, 0x68, 0x64]);
/// SUB_PCIEXPRESS.
const SUB_PCIEXPRESS: GUID = guid(0x501a4d13, 0x42af, 0x4429, [0x9f, 0xd1, 0xa8, 0x21, 0x8c, 0x26, 0x8e, 0x20]);
/// ASPM.
const ASPM: GUID = guid(0xee12f906, 0xd277, 0x404b, [0xb6, 0xda, 0xe5, 0xfa, 0x1a, 0x57, 0x6d, 0xf5]);

/// Read the active plan's processor settings. Fast, no admin rights needed.
/// `hybrid`: also read the performance cores' own values.
pub fn read(hybrid: bool) -> Result<CpuPower, String> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::System::Power::{PowerGetActiveScheme, PowerReadACValueIndex};
    let mut scheme: *mut GUID = std::ptr::null_mut();
    // SAFETY: Windows allocates the GUID; it's freed with LocalFree below.
    let r = unsafe { PowerGetActiveScheme(std::ptr::null_mut(), &mut scheme) };
    if r != 0 || scheme.is_null() {
        return Err(format!("Couldn't read the active power plan (error {r})"));
    }
    let value = |sub: &GUID, setting: &GUID| -> Option<u32> {
        let mut v = 0u32;
        // SAFETY: all pointers are valid for the call.
        let r = unsafe { PowerReadACValueIndex(std::ptr::null_mut(), scheme, sub, setting, &mut v) };
        (r == 0).then_some(v)
    };
    let out = CpuPower {
        max_state: value(&SUB_PROCESSOR, &MAX_STATE),
        min_state: value(&SUB_PROCESSOR, &MIN_STATE),
        boost_mode: value(&SUB_PROCESSOR, &BOOST_MODE),
        epp: value(&SUB_PROCESSOR, &EPP),
        aspm: value(&SUB_PCIEXPRESS, &ASPM),
        boost_default: crate::corrections::default_for_active(crate::corrections::BOOST),
        epp_default: crate::corrections::default_for_active(crate::corrections::EPP),
        fast_max_state: hybrid.then(|| value(&SUB_PROCESSOR, &FAST_MAX_STATE)).flatten(),
        fast_epp: hybrid.then(|| value(&SUB_PROCESSOR, &FAST_EPP)).flatten(),
    };
    // SAFETY: allocated by PowerGetActiveScheme.
    unsafe { LocalFree(scheme as _) };
    Ok(out)
}

/// Readable name of a boost mode value (documented values only).
pub fn boost_label(v: u32) -> &'static str {
    match v {
        0 => "Disabled",
        1 => "Enabled",
        2 => "Aggressive",
        3 => "Efficient enabled",
        4 => "Efficient aggressive",
        5 => "Aggressive at guaranteed",
        6 => "Efficient aggressive at guaranteed",
        _ => "Unknown value",
    }
}

pub fn aspm_label(v: u32) -> &'static str {
    match v {
        0 => "Off",
        1 => "Moderate power savings",
        2 => "Maximum power savings",
        _ => "Unknown value",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_this_pc_without_changing_anything() {
        // Read-only: the active plan's values. Every plan has a max state.
        let p = read(true).expect("power settings");
        println!("{p:?}");
        assert!(p.max_state.is_some_and(|v| v <= 100), "{p:?}");
        assert!(p.fast_max_state.is_none_or(|v| v <= 100), "{p:?}");
    }

    #[test]
    fn labels_cover_documented_values() {
        assert_eq!(boost_label(0), "Disabled");
        assert_eq!(boost_label(2), "Aggressive");
        assert_eq!(boost_label(42), "Unknown value");
        assert_eq!(aspm_label(2), "Maximum power savings");
        let mut p = CpuPower { max_state: Some(99), ..Default::default() };
        assert_eq!(p.game_max_state(), Some(99));
        p.fast_max_state = Some(100);
        assert_eq!(p.game_max_state(), Some(100), "hybrid: the performance cores'");
    }
}
