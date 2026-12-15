//! Storage readings (v0.6, phase 2): free space on fixed drives and whether
//! Windows sends TRIM to SSDs. Read-only; no admin rights needed.

/// One fixed drive letter.
#[derive(Clone, Debug, PartialEq)]
pub struct Volume {
    /// "C:".
    pub letter: String,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub system: bool,
    /// Physical drive number (\\.\PhysicalDriveN) behind it, when readable.
    pub disk: Option<u32>,
}

impl Volume {
    pub fn free_pct(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            self.free_bytes as f64 * 100.0 / self.total_bytes as f64
        }
    }
}

/// Fixed drives with their free space. Removable, network and optical drives are skipped.
pub fn volumes() -> Vec<Volume> {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives};
    const DRIVE_FIXED: u32 = 3;
    let system = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into()).to_ascii_uppercase();
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = format!("{}:", (b'A' + i as u8) as char);
        let root: Vec<u16> = format!("{letter}\\").encode_utf16().chain([0]).collect();
        // SAFETY: `root` is a NUL-terminated path.
        if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
            continue;
        }
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        // SAFETY: valid path and out pointers.
        if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) } == 0 || total == 0 {
            continue;
        }
        out.push(Volume {
            system: letter == system,
            disk: volume_disk(&letter),
            letter,
            total_bytes: total,
            free_bytes: free,
        });
    }
    out
}

/// Whether Windows sends TRIM (delete notifications) for NTFS volumes.
/// `HKLM\SYSTEM\CurrentControlSet\Control\FileSystem` "DisableDeleteNotification":
/// 0 or missing means TRIM is on (the default), 1 means off.
pub fn trim_enabled() -> Result<bool, String> {
    let k = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(r"SYSTEM\CurrentControlSet\Control\FileSystem", winreg::enums::KEY_READ)
        .map_err(|e| format!("file system key: {e}"))?;
    Ok(trim_from(k.get_value::<u32, _>("DisableDeleteNotification").ok()))
}

/// Pure: TRIM state from the registry value (missing = Windows' default, on).
pub fn trim_from(disable: Option<u32>) -> bool {
    disable.unwrap_or(0) == 0
}

/// A physical drive's write cache, as the storage driver reports it.
#[derive(Clone, Debug, PartialEq)]
pub struct WriteCache {
    pub drive: u32,
    pub model: Option<String>,
    pub enabled: bool,
    /// The setting can be changed (Device Manager > Policies).
    pub changeable: bool,
    /// USB or removable: Windows turns caching off on purpose (quick removal).
    pub removable: bool,
}

/// Write cache state of physical drives 0–15 through IOCTL_STORAGE_QUERY_PROPERTY
/// (StorageDeviceWriteCacheProperty), on handles opened with no access rights,
/// which this query allows without admin. Drives that don't answer are skipped.
pub fn write_caches() -> Vec<WriteCache> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        BusTypeMmc, BusTypeSd, BusTypeUsb, CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Ioctl::{
        PropertyStandardQuery, StorageDeviceProperty, StorageDeviceWriteCacheProperty, WriteCacheChangeable,
        WriteCacheEnabled, IOCTL_STORAGE_QUERY_PROPERTY, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY,
        STORAGE_WRITE_CACHE_PROPERTY,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    fn query(h: windows_sys::Win32::Foundation::HANDLE, id: i32, out: &mut [u8]) -> bool {
        let q = STORAGE_PROPERTY_QUERY { PropertyId: id, QueryType: PropertyStandardQuery, AdditionalParameters: [0] };
        let mut got = 0u32;
        // SAFETY: valid handle, input struct and output buffer with their sizes.
        unsafe {
            DeviceIoControl(
                h,
                IOCTL_STORAGE_QUERY_PROPERTY,
                &q as *const _ as *const _,
                std::mem::size_of::<STORAGE_PROPERTY_QUERY>() as u32,
                out.as_mut_ptr() as *mut _,
                out.len() as u32,
                &mut got,
                std::ptr::null_mut(),
            ) != 0
        }
    }

    let mut out = Vec::new();
    for n in 0..16u32 {
        let path: Vec<u16> = format!(r"\\.\PhysicalDrive{n}").encode_utf16().chain([0]).collect();
        // SAFETY: valid path; access 0 = query only.
        let h = unsafe {
            CreateFileW(
                path.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            continue;
        }
        let mut buf = vec![0u8; std::mem::size_of::<STORAGE_WRITE_CACHE_PROPERTY>()];
        let wc = query(h, StorageDeviceWriteCacheProperty, &mut buf).then(|| {
            // SAFETY: the buffer is exactly one STORAGE_WRITE_CACHE_PROPERTY; read unaligned.
            unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const STORAGE_WRITE_CACHE_PROPERTY) }
        });
        let mut desc = vec![0u8; 1024];
        let mut removable = true; // unknown bus: treated as removable, so never judged
        let model = query(h, StorageDeviceProperty, &mut desc).then(|| {
            // SAFETY: the descriptor header sits at the start of the buffer.
            let d = unsafe { std::ptr::read_unaligned(desc.as_ptr() as *const STORAGE_DEVICE_DESCRIPTOR) };
            removable =
                d.RemovableMedia != 0 || d.BusType == BusTypeUsb || d.BusType == BusTypeSd || d.BusType == BusTypeMmc;
            let off = d.ProductIdOffset as usize;
            (off > 0 && off < desc.len())
                .then(|| {
                    let end = desc[off..].iter().position(|b| *b == 0).map_or(desc.len(), |p| off + p);
                    String::from_utf8_lossy(&desc[off..end]).trim().to_string()
                })
                .filter(|s| !s.is_empty())
        });
        // SAFETY: the handle came from CreateFileW.
        unsafe { CloseHandle(h) };
        if let Some(w) = wc.filter(|w| w.Version as usize >= std::mem::size_of::<STORAGE_WRITE_CACHE_PROPERTY>()) {
            out.push(WriteCache {
                drive: n,
                model: model.flatten(),
                enabled: w.WriteCacheEnabled == WriteCacheEnabled,
                changeable: w.WriteCacheChangeable == WriteCacheChangeable,
                removable,
            });
        }
    }
    out
}

/// Physical drive number behind a volume ("C:"), through
/// IOCTL_STORAGE_GET_DEVICE_NUMBER on a no-access handle (no admin).
pub fn volume_disk(letter: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let path: Vec<u16> = format!(r"\\.\{}", letter.trim_end_matches('\\')).encode_utf16().chain([0]).collect();
    // SAFETY: valid path; access 0 = query only.
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut n: STORAGE_DEVICE_NUMBER = unsafe { std::mem::zeroed() };
    let mut got = 0u32;
    // SAFETY: valid handle and output struct.
    let ok = unsafe {
        DeviceIoControl(
            h,
            IOCTL_STORAGE_GET_DEVICE_NUMBER,
            std::ptr::null(),
            0,
            &mut n as *mut _ as *mut _,
            std::mem::size_of::<STORAGE_DEVICE_NUMBER>() as u32,
            &mut got,
            std::ptr::null_mut(),
        )
    } != 0;
    // SAFETY: handle from CreateFileW.
    unsafe { CloseHandle(h) };
    ok.then_some(n.DeviceNumber)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_defaults_to_on() {
        assert!(trim_from(None));
        assert!(trim_from(Some(0)));
        assert!(!trim_from(Some(1)));
    }

    #[test]
    fn reads_this_pc() {
        let v = volumes();
        println!("{v:?} trim {:?}", trim_enabled());
        assert!(v.iter().any(|v| v.system), "the system drive is fixed");
        assert!(trim_enabled().is_ok());
    }

    #[test]
    fn volumes_map_to_drives() {
        println!("C: -> {:?}", volume_disk("C:"));
        assert!(volume_disk("C:").is_some());
    }

    #[test]
    fn reads_write_caches_on_this_pc() {
        let w = write_caches();
        println!("{w:#?}");
        assert!(!w.is_empty());
    }

    #[test]
    fn free_percentage() {
        let v = Volume { letter: "C:".into(), total_bytes: 1000, free_bytes: 50, system: true, disk: None };
        assert!((v.free_pct() - 5.0).abs() < 1e-9);
    }
}
