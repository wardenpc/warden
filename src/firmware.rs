//! Firmware facts for the BIOS guide, read without administrator rights and
//! without changing anything: whether Windows started from UEFI or legacy BIOS,
//! and whether Secure Boot is on. Warden never writes firmware settings.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirmwareType {
    Uefi,
    /// Legacy BIOS or CSM boot: there is no firmware setup restart from Windows.
    Bios,
}

/// How Windows booted (`GetFirmwareType`). None when Windows can't say.
pub fn firmware_type() -> Option<FirmwareType> {
    use windows_sys::Win32::System::SystemInformation::{FirmwareTypeBios, FirmwareTypeUefi, GetFirmwareType};
    let mut t = 0;
    // SAFETY: writes one i32 to a valid pointer.
    if unsafe { GetFirmwareType(&mut t) } == 0 {
        return None;
    }
    if t == FirmwareTypeUefi {
        Some(FirmwareType::Uefi)
    } else if t == FirmwareTypeBios {
        Some(FirmwareType::Bios)
    } else {
        None
    }
}

const SECURE_BOOT_STATE: &str = r"SYSTEM\CurrentControlSet\Control\SecureBoot\State";

/// Secure Boot as Windows recorded it at boot (`UEFISecureBootEnabled`, readable
/// by every user). `Ok(None)`: Windows recorded nothing, as on legacy BIOS.
pub fn secure_boot() -> Result<Option<bool>, String> {
    let key = match winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(SECURE_BOOT_STATE) {
        Ok(k) => k,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("couldn't read the Secure Boot state ({e})")),
    };
    match key.get_value::<u32, _>("UEFISecureBootEnabled") {
        Ok(v) => Ok(Some(v != 0)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("couldn't read the Secure Boot state ({e})")),
    }
}
