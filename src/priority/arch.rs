//! Executable architecture check (maintainer decision on the 32-bit limit):
//! priority management is enabled only for verified 64-bit x86 (x64)
//! executables. Warden reads the PE header bytes of the file the user chose;
//! it never runs or loads it.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExeArch {
    X64,
    X86,
    Arm64,
    Other(u16),
}

impl ExeArch {
    pub fn label(self) -> String {
        match self {
            ExeArch::X64 => "64-bit (x64)".into(),
            ExeArch::X86 => "32-bit (x86)".into(),
            ExeArch::Arm64 => "ARM64".into(),
            ExeArch::Other(m) => format!("unknown machine type 0x{m:04X}"),
        }
    }

    /// Only x64 is verified (Windows priority probe); everything else is
    /// refused until it has its own verification.
    pub fn supported(self) -> bool {
        self == ExeArch::X64
    }
}

const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;
/// Highest plausible offset of the PE header (real files: well under 4 KB).
const MAX_PE_OFFSET: u32 = 16 * 1024 * 1024;

fn machine_to_arch(m: u16) -> ExeArch {
    match m {
        IMAGE_FILE_MACHINE_AMD64 => ExeArch::X64,
        IMAGE_FILE_MACHINE_I386 => ExeArch::X86,
        IMAGE_FILE_MACHINE_ARM64 => ExeArch::Arm64,
        other => ExeArch::Other(other),
    }
}

/// `e_lfanew` from the 64-byte DOS header (pure, tested).
pub fn pe_offset(dos: &[u8]) -> Result<u32, String> {
    if dos.len() < 64 || &dos[..2] != b"MZ" {
        return Err("not a Windows program (no MZ header)".into());
    }
    let off = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]);
    if !(64..=MAX_PE_OFFSET).contains(&off) {
        return Err("damaged program header".into());
    }
    Ok(off)
}

/// Machine type from the 6 bytes at `e_lfanew` (pure, tested).
pub fn pe_arch(nt: &[u8]) -> Result<ExeArch, String> {
    if nt.len() < 6 || &nt[..4] != b"PE\0\0" {
        return Err("not a Windows program (no PE header)".into());
    }
    Ok(machine_to_arch(u16::from_le_bytes([nt[4], nt[5]])))
}

/// The PC's own (native) architecture. Only a native x64 PC is verified: on
/// Windows on ARM, x64 programs run emulated, which hasn't been tested
/// (review W4). None if Windows doesn't say.
pub fn native_machine() -> Option<ExeArch> {
    use windows_sys::Win32::Foundation::{BOOL, HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // Looked up at run time (Windows 10 1709+): a static import would stop
    // Warden from starting at all on older Windows (review X3). Missing means
    // "unknown", which turns the feature off.
    type IsWow64Process2Fn = unsafe extern "system" fn(HANDLE, *mut u16, *mut u16) -> BOOL;
    let kernel32: Vec<u16> = "kernel32.dll\0".encode_utf16().collect();
    // SAFETY: kernel32 is always loaded; the name is NUL-terminated; the
    // transmuted pointer has IsWow64Process2's documented signature.
    unsafe {
        let module = GetModuleHandleW(kernel32.as_ptr());
        if module.is_null() {
            return None;
        }
        let f = GetProcAddress(module, c"IsWow64Process2".as_ptr().cast())?;
        let f: IsWow64Process2Fn = std::mem::transmute(f);
        let (mut process, mut native) = (0u16, 0u16);
        (f(GetCurrentProcess(), &mut process, &mut native) != 0).then(|| machine_to_arch(native))
    }
}

/// Why this PC can't use priority management, if it can't.
pub fn host_problem() -> Option<String> {
    host_problem_for(native_machine())
}

fn host_problem_for(native: Option<ExeArch>) -> Option<String> {
    match native {
        Some(ExeArch::X64) => None,
        Some(a) => Some(format!(
            "This PC is {} Windows. Per-game CPU priority has only been verified on 64-bit (x64) PCs, so it is off \
             here.",
            a.label()
        )),
        None => Some("Warden couldn't determine this PC's processor type, so per-game CPU priority is off.".into()),
    }
}

/// Read only the headers of `path` (read access; never executed).
pub fn exe_architecture(path: &Path) -> Result<ExeArch, String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("couldn't open the file to check it: {e}"))?;
    let mut dos = [0u8; 64];
    f.read_exact(&mut dos).map_err(|_| "not a Windows program (file too short)".to_string())?;
    let off = pe_offset(&dos)?;
    f.seek(SeekFrom::Start(off as u64)).map_err(|e| format!("couldn't read the file: {e}"))?;
    let mut nt = [0u8; 6];
    f.read_exact(&mut nt).map_err(|_| "damaged program header".to_string())?;
    pe_arch(&nt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(machine: u16, off: u32) -> Vec<u8> {
        let mut v = vec![0u8; off as usize + 6];
        v[..2].copy_from_slice(b"MZ");
        v[0x3C..0x40].copy_from_slice(&off.to_le_bytes());
        v[off as usize..off as usize + 4].copy_from_slice(b"PE\0\0");
        v[off as usize + 4..].copy_from_slice(&machine.to_le_bytes());
        v
    }

    fn arch_of(bytes: &[u8]) -> Result<ExeArch, String> {
        let off = pe_offset(&bytes[..64.min(bytes.len())])?;
        pe_arch(bytes.get(off as usize..).unwrap_or(&[]))
    }

    #[test]
    fn machine_types() {
        assert_eq!(arch_of(&image(0x8664, 0x80)), Ok(ExeArch::X64));
        assert_eq!(arch_of(&image(0x014C, 0x80)), Ok(ExeArch::X86));
        assert_eq!(arch_of(&image(0xAA64, 0xF8)), Ok(ExeArch::Arm64));
        assert_eq!(arch_of(&image(0xA641, 0x80)), Ok(ExeArch::Other(0xA641)), "ARM64EC is not x64");
        assert!(ExeArch::X64.supported());
        for a in [ExeArch::X86, ExeArch::Arm64, ExeArch::Other(0)] {
            assert!(!a.supported(), "{a:?}");
        }
    }

    #[test]
    fn damaged_or_foreign_files_are_errors() {
        assert!(arch_of(b"").is_err());
        assert!(arch_of(&[0u8; 64]).is_err(), "no MZ");
        let mut bad_off = image(0x8664, 0x80);
        bad_off[0x3C..0x40].copy_from_slice(&8u32.to_le_bytes());
        assert!(arch_of(&bad_off).is_err(), "PE offset inside the DOS header");
        let mut no_pe = image(0x8664, 0x80);
        no_pe[0x80] = b'X';
        assert!(arch_of(&no_pe).is_err());
        let mut far = vec![0u8; 64];
        far[..2].copy_from_slice(b"MZ");
        far[0x3C..0x40].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(pe_offset(&far).is_err());
    }

    #[test]
    fn native_machine_is_found_on_this_pc() {
        assert_eq!(native_machine(), Some(ExeArch::X64));
    }

    #[test]
    fn only_native_x64_pcs_are_supported() {
        assert!(host_problem_for(Some(ExeArch::X64)).is_none());
        assert!(host_problem_for(Some(ExeArch::Arm64)).is_some());
        assert!(host_problem_for(None).is_some());
    }

    #[test]
    fn this_test_binary_is_x64() {
        // Real file read through exe_architecture (Warden is built for x64).
        let me = std::env::current_exe().unwrap();
        assert_eq!(exe_architecture(&me), Ok(ExeArch::X64));
    }
}
