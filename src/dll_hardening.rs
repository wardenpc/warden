//! DLL search-order hardening, called first thing in `main()` of warden.exe
//! (every mode: window, administrator helper, installer command-line steps)
//! and of the setup window (setup/src/main.rs includes this file).
//!
//! Why: the setup exe is usually started from the Downloads folder, the
//! classic place for DLL planting (a malicious `opengl32.dll` or similar saved
//! next to the exe gets loaded by it; the bug class of Inno Setup
//! CVE-2025-15595). warden.exe itself runs from Program Files, but the same
//! code also runs from a portable folder, and its administrator helper should
//! never pick a DLL up from anywhere but System32.
//!
//! What it does, in order:
//! 1. `SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32)`: every later
//!    `LoadLibrary` by bare name (opengl32, the GPU's ICD dependencies, winit's
//!    and accesskit's optional system DLLs, ...) searches System32 only, never
//!    the exe's folder or the current directory. opengl32 loads the GPU's
//!    OpenGL driver by full path from the DriverStore, so the window still
//!    gets its hardware driver (checked with an AMD driver, 2026-12-19).
//! 2. `SetDllDirectoryW("")`: belt and braces for any loader path that still
//!    falls back to the standard search order (`LOAD_WITH_ALTERED_SEARCH_PATH`):
//!    removes the current directory from it.
//! 3. `SetProcessMitigationPolicy(ProcessImageLoadPolicy)` with
//!    NoRemoteImages (no DLLs from network shares), NoLowMandatoryLabelImages
//!    (no DLLs written by low-integrity processes such as a browser sandbox) and
//!    PreferSystem32Images (System32 wins over the exe's folder even for
//!    loader-resolved imports of DLLs loaded later).
//!
//! DLLs the exe imports statically are resolved by the Windows loader before
//! `main()` runs, so the calls above can't protect those. KnownDLLs (kernel32,
//! user32, gdi32, advapi32, ole32, shell32, ...) are never looked up in the
//! exe's folder anyway, but both exes also import opengl32, dwmapi and uxtheme
//! (through eframe/winit), which are not KnownDLLs. For those the exe carries
//! a load configuration directory (`_load_config_used` below) whose
//! DependentLoadFlags is LOAD_LIBRARY_SEARCH_SYSTEM32: Windows 10 1607 and
//! later resolve the exe's own static imports from System32 only (MSVC's
//! /DEPENDENTLOADFLAG:0x800; GNU ld fills the directory from this symbol).
//! Older Windows ignores the field. See tests/sandbox/dll-planting.ps1.
//!
//! Every call's failure is ignored: these are defence in depth, and Windows 10
//! 1607 (the minimum) must still start even if one of them is refused. None of
//! them can be undone later in the process, so they run before any other code.

/// PROCESS_MITIGATION_IMAGE_LOAD_POLICY is a union of one DWORD of flags; the
/// bit positions are fixed by the Windows SDK (winnt.h). A plain u32 avoids
/// pulling in a windows-sys feature for a one-field struct.
const NO_REMOTE_IMAGES: u32 = 1 << 0;
const NO_LOW_MANDATORY_LABEL_IMAGES: u32 = 1 << 1;
const PREFER_SYSTEM32_IMAGES: u32 = 1 << 2;

/// The exe's load configuration directory. GNU ld (recent binutils, as in
/// MSYS2's and WinLibs' MinGW-w64) points the PE header's Load Config entry at
/// this symbol; the MinGW runtime defines none of its own. Only
/// DependentLoadFlags is set: everything else zero means no CFG, no SafeSEH
/// (x64 has none), no security cookie, i.e. exactly what the exe had without
/// a directory. installer\build-setup.ps1 checks both built exes carry it.
///
/// Raw bytes rather than windows-sys's IMAGE_LOAD_CONFIG_DIRECTORY64: that
/// type lives in the Win32_System_Diagnostics_Debug feature, which the
/// anti-cheat boundary bans (tests/anti_cheat_boundary.rs). Layout (winnt.h,
/// PE32+): Size is the u32 at 0x00, DependentLoadFlags the u16 at 0x4E; 0x140
/// is the current SDK's full size. ld wants the symbol 8-byte aligned.
/// `harden()` references it so the linker's section GC keeps it.
#[repr(C, align(8))]
pub struct LoadConfig([u8; LOAD_CONFIG_SIZE]);

const LOAD_CONFIG_SIZE: usize = 0x140;
const DEPENDENT_LOAD_FLAGS_OFFSET: usize = 0x4E;

#[allow(non_upper_case_globals)]
#[no_mangle]
#[used]
pub static _load_config_used: LoadConfig = {
    let mut b = [0u8; LOAD_CONFIG_SIZE];
    let size = (LOAD_CONFIG_SIZE as u32).to_le_bytes();
    b[0] = size[0];
    b[1] = size[1];
    b[2] = size[2];
    b[3] = size[3];
    let flags = (windows_sys::Win32::System::LibraryLoader::LOAD_LIBRARY_SEARCH_SYSTEM32 as u16).to_le_bytes();
    b[DEPENDENT_LOAD_FLAGS_OFFSET] = flags[0];
    b[DEPENDENT_LOAD_FLAGS_OFFSET + 1] = flags[1];
    LoadConfig(b)
};

/// What the three calls returned (true = Windows accepted it). Only used by
/// the test; callers ignore it.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Copy)]
pub struct Applied {
    pub default_dirs: bool,
    pub dll_directory: bool,
    pub image_load_policy: bool,
}

/// Restricts where this process loads DLLs from. Never fails; see the module
/// note. Safe to call more than once.
pub fn harden() -> Applied {
    std::hint::black_box(&_load_config_used);
    use windows_sys::Win32::System::LibraryLoader::{
        SetDefaultDllDirectories, SetDllDirectoryW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    use windows_sys::Win32::System::Threading::{ProcessImageLoadPolicy, SetProcessMitigationPolicy};

    // SAFETY: plain Win32 calls with constant arguments; the empty string is
    // NUL-terminated and outlives the call; the policy buffer is a local u32
    // with its exact size passed.
    unsafe {
        let default_dirs = SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) != 0;
        let empty: [u16; 1] = [0];
        let dll_directory = SetDllDirectoryW(empty.as_ptr()) != 0;
        let flags: u32 = NO_REMOTE_IMAGES | NO_LOW_MANDATORY_LABEL_IMAGES | PREFER_SYSTEM32_IMAGES;
        let image_load_policy = SetProcessMitigationPolicy(
            ProcessImageLoadPolicy,
            (&flags as *const u32).cast(),
            std::mem::size_of::<u32>(),
        ) != 0;
        Applied { default_dirs, dll_directory, image_load_policy }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The linker filled in the Load Config directory from `_load_config_used`
    /// (read from this test exe's own mapped PE header, linked the same way as
    /// the shipped exes): present, and DependentLoadFlags = System32 only.
    #[test]
    fn exe_carries_dependent_load_flags() {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        // SAFETY: the main module's image stays mapped for the process
        // lifetime; offsets are the PE32+ layout (DOS e_lfanew at 0x3C, the
        // optional header after the 4-byte signature and 20-byte file header,
        // data directory 10 at optional-header offset 112 + 10 * 8).
        unsafe {
            let base = GetModuleHandleW(std::ptr::null()) as *const u8;
            assert!(!base.is_null());
            let nt = base.add(std::ptr::read_unaligned(base.add(0x3C) as *const u32) as usize);
            let opt = nt.add(24);
            assert_eq!(std::ptr::read_unaligned(opt as *const u16), 0x20B, "PE32+");
            let dir = opt.add(112 + 10 * 8);
            let rva = std::ptr::read_unaligned(dir as *const u32) as usize;
            let size = std::ptr::read_unaligned(dir.add(4) as *const u32);
            assert!(rva != 0 && size >= 0x50, "no load config directory (rva {rva:#x}, size {size:#x})");
            assert_eq!(base.add(rva) as usize, std::ptr::addr_of!(_load_config_used) as usize);
            let flags = std::ptr::read_unaligned(base.add(rva + 0x4E) as *const u16);
            assert_eq!(flags, 0x800, "DependentLoadFlags");
        }
    }

    /// On the supported Windows versions all three calls are accepted, and a
    /// System32 DLL still loads by bare name afterwards.
    #[test]
    fn harden_is_accepted_and_system_dlls_still_load() {
        let a = harden();
        assert!(a.default_dirs && a.dll_directory && a.image_load_policy, "{a:?}");
        // Calling it again (e.g. a test that runs main's path twice) is harmless.
        let _ = harden();
        use windows_sys::Win32::Foundation::FreeLibrary;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;
        let name: Vec<u16> = "version.dll\0".encode_utf16().collect();
        // SAFETY: NUL-terminated name; the handle is freed right away.
        unsafe {
            let h = LoadLibraryW(name.as_ptr());
            assert!(!h.is_null(), "version.dll should load from System32");
            FreeLibrary(h);
        }
    }
}
