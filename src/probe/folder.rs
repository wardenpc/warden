//! Folder storage assessment (v0.6, phase 4; research item R13): which drive
//! a folder the user picked lives on, and what that means for games kept
//! there.
//!
//! Boundaries (maintainer decision 2026-12-13): only a folder the user picks
//! themselves. Nothing inside it is listed, opened or read; Warden doesn't
//! look for games or launchers. The path is kept in memory for display only,
//! never saved.
//!
//! Mapping: a handle to the folder itself (no read access, directory
//! semantics) gives its final path on the volume (`GetFinalPathNameByHandleW`
//! with VOLUME_NAME_GUID), which resolves subst drives, junctions, symbolic
//! links and folders mounted from another volume. The volume then gives its
//! physical drive number (IOCTL_STORAGE_GET_DEVICE_NUMBER), file system and
//! free space. Network locations are recognised before anything is opened.

use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq)]
pub enum Location {
    /// A local volume on one physical drive.
    Local { disk: u32 },
    /// A local volume Windows doesn't map to a single drive (spanned, Storage
    /// Spaces, a virtual disk or RAM disk).
    Virtual,
    /// A network share or mapped network drive.
    Network,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FolderPlace {
    /// What the user picked.
    pub path: PathBuf,
    /// `\\?\Volume{...}\` of the volume it's really on (local only).
    pub volume: Option<String>,
    /// A drive letter of that volume, if it has one ("D:").
    pub letter: Option<String>,
    pub location: Location,
    pub removable: bool,
    pub file_system: Option<String>,
    pub free_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    /// The folder is on another volume than its path's drive letter suggests
    /// (subst drive, junction, link or mounted folder).
    pub redirected: bool,
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn from_wide(buf: &[u16]) -> String {
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n])
}

/// Pure: a UNC path (`\\server\share`), not a local device path (`\\?\C:`, `\\.\`).
pub fn is_unc(p: &str) -> bool {
    let p = p.replace('/', "\\");
    if let Some(rest) = p.strip_prefix(r"\\?\UNC\") {
        return !rest.is_empty();
    }
    p.starts_with(r"\\") && !p.starts_with(r"\\?\") && !p.starts_with(r"\\.\")
}

/// Pure: split `\\?\Volume{guid}\rest` into the volume root (with its
/// trailing backslash) and the rest.
pub fn split_volume_path(p: &str) -> Option<(String, String)> {
    let rest = p.strip_prefix(r"\\?\Volume{")?;
    let close = rest.find('}')?;
    let root = format!(r"\\?\Volume{{{}}}\", &rest[..close]);
    let tail = rest[close + 1..].trim_start_matches('\\').to_string();
    Some((root, tail))
}

/// Pure: the drive letter at the start of a path ("D:"), if any.
pub fn letter_of(p: &str) -> Option<String> {
    let b = p.as_bytes();
    (b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':')
        .then(|| format!("{}:", (b[0] as char).to_ascii_uppercase()))
}

/// The volume path of a drive letter ("C:" -> `\\?\Volume{...}\`).
fn volume_of_letter(letter: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    let root = wide(&format!(r"{letter}\"));
    let mut buf = [0u16; 64];
    // SAFETY: valid strings; buffer length as documented (50 chars needed).
    let ok = unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
    (ok != 0).then(|| from_wide(&buf))
}

/// The first drive letter that shows `volume` (`\\?\Volume{...}\`).
fn letter_of_volume(volume: &str) -> Option<String> {
    use windows_sys::Win32::Storage::FileSystem::GetLogicalDrives;
    // SAFETY: no arguments.
    let mask = unsafe { GetLogicalDrives() };
    (0..26u8)
        .filter(|i| mask & (1 << i) != 0)
        .map(|i| format!("{}:", (b'A' + i) as char))
        .find(|l| volume_of_letter(l).is_some_and(|v| v.eq_ignore_ascii_case(volume)))
}

/// Final path of the folder itself, on its real volume. Opens the folder
/// with no read access (attributes only); its contents aren't touched.
fn final_volume_path(path: &Path) -> Result<String, String> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, GetFinalPathNameByHandleW, FILE_FLAG_BACKUP_SEMANTICS, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, VOLUME_NAME_GUID,
    };
    let w = wide(&path.to_string_lossy());
    // SAFETY: valid path; the handle is closed below.
    let h = unsafe {
        CreateFileW(
            w.as_ptr(),
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error().to_string());
    }
    let mut buf = vec![0u16; 32_768];
    // SAFETY: valid handle and buffer.
    let n = unsafe { GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, VOLUME_NAME_GUID) };
    let err = std::io::Error::last_os_error();
    // SAFETY: handle from CreateFileW.
    unsafe { CloseHandle(h) };
    if n == 0 || n as usize >= buf.len() {
        return Err(err.to_string());
    }
    Ok(from_wide(&buf))
}

/// Physical drive number of a volume (`\\?\Volume{...}\`), or None if it
/// spans several drives or isn't a physical one.
fn disk_of_volume(volume: &str) -> Option<u32> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING};
    use windows_sys::Win32::System::Ioctl::{IOCTL_STORAGE_GET_DEVICE_NUMBER, STORAGE_DEVICE_NUMBER};
    use windows_sys::Win32::System::IO::DeviceIoControl;
    // The device itself: no trailing backslash.
    let dev = wide(volume.trim_end_matches('\\'));
    // SAFETY: valid path; access 0 = query only.
    let h = unsafe {
        CreateFileW(
            dev.as_ptr(),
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

fn drive_type(root: &str) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let w = wide(root);
    // SAFETY: valid string.
    unsafe { GetDriveTypeW(w.as_ptr()) }
}

fn volume_info(root: &str) -> (Option<String>, Option<u64>, Option<u64>) {
    use windows_sys::Win32::Storage::FileSystem::{GetDiskFreeSpaceExW, GetVolumeInformationW};
    let w = wide(root);
    let mut fs = [0u16; 64];
    // SAFETY: valid buffers; unused outputs are null.
    let ok = unsafe {
        GetVolumeInformationW(
            w.as_ptr(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            fs.as_mut_ptr(),
            fs.len() as u32,
        )
    } != 0;
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: valid pointers.
    let space = unsafe { GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) } != 0;
    (ok.then(|| from_wide(&fs)), space.then_some(free), space.then_some(total))
}

/// Where a folder the user picked really lives. Opens only the folder itself.
pub fn locate(path: &Path) -> Result<FolderPlace, String> {
    // GetDriveTypeW results.
    const DRIVE_REMOVABLE: u32 = 2;
    const DRIVE_REMOTE: u32 = 4;
    let shown = path.to_string_lossy().to_string();
    let base = FolderPlace {
        path: path.to_path_buf(),
        volume: None,
        letter: letter_of(&shown),
        location: Location::Network,
        removable: false,
        file_system: None,
        free_bytes: None,
        total_bytes: None,
        redirected: false,
    };
    // Network: recognised from the path, before opening anything.
    if is_unc(&shown) || base.letter.as_ref().is_some_and(|l| drive_type(&format!(r"{l}\")) == DRIVE_REMOTE) {
        let (fs, free, total) = volume_info(&format!("{}\\", shown.trim_end_matches('\\')));
        return Ok(FolderPlace { file_system: fs, free_bytes: free, total_bytes: total, ..base });
    }
    let fin = final_volume_path(path).map_err(|e| format!("Windows couldn't open that folder ({e})"))?;
    let (volume, _) = split_volume_path(&fin).ok_or_else(|| format!("Unexpected location {fin}"))?;
    let letter = letter_of_volume(&volume);
    let redirected = match (&base.letter, volume_of_letter(base.letter.as_deref().unwrap_or(""))) {
        (Some(_), Some(v)) => !v.eq_ignore_ascii_case(&volume),
        // A letter with no volume of its own: a subst drive.
        (Some(_), None) => true,
        _ => false,
    };
    let (fs, free, total) = volume_info(&volume);
    let location = match disk_of_volume(&volume) {
        Some(disk) => Location::Local { disk },
        None => Location::Virtual,
    };
    Ok(FolderPlace {
        removable: drive_type(&volume) == DRIVE_REMOVABLE,
        volume: Some(volume),
        letter,
        location,
        file_system: fs,
        free_bytes: free,
        total_bytes: total,
        redirected,
        ..base
    })
}

// ---------------------------------------------------------------------------
// What it means for games
// ---------------------------------------------------------------------------

/// What Warden knows about a physical drive (from the hardware read).
#[derive(Clone, Debug, PartialEq)]
pub struct DriveKind {
    pub model: Option<String>,
    /// "NVMe SSD", "SSD", "HDD", or None when Windows didn't say.
    pub media: Option<String>,
    /// Bus, e.g. "NVMe", "SATA", "USB".
    pub bus: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Assessment {
    /// One line naming the drive and its type.
    pub drive: String,
    /// Plain notes about games on this drive, most important first.
    pub notes: Vec<String>,
    /// Where to move games instead, when that would help.
    pub relocate: Option<String>,
}

fn is_hdd(k: &DriveKind) -> bool {
    k.media.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("HDD"))
}

fn is_ssd(k: &DriveKind) -> bool {
    k.media.as_deref().is_some_and(|m| m.to_ascii_uppercase().contains("SSD"))
}

fn gb(b: u64) -> String {
    format!("{:.0} GB", b as f64 / (1u64 << 30) as f64)
}

/// Pure: the assessment for a located folder. `drive` is the drive it's on
/// (None for network or virtual volumes, or when unknown); `others` lists
/// other local volumes as (letter, kind, free bytes) for relocation advice.
pub fn assess(p: &FolderPlace, drive: Option<&DriveKind>, others: &[(String, DriveKind, u64)]) -> Assessment {
    let mut notes = Vec::new();
    let usb = p.removable || drive.and_then(|d| d.bus.as_deref()).is_some_and(|b| b.eq_ignore_ascii_case("USB"));
    let drive_line = match (&p.location, drive) {
        (Location::Network, _) => "A network location".to_string(),
        (Location::Virtual, _) => {
            "A volume Windows doesn't map to a single drive (spanned, Storage Spaces or virtual)".to_string()
        }
        (Location::Local { disk }, d) => {
            let model = d.and_then(|d| d.model.clone()).unwrap_or_else(|| format!("Drive {disk}"));
            let kind = match d.and_then(|d| d.media.clone()) {
                Some(m) => m,
                None => "type not reported".into(),
            };
            let via = if usb { ", connected over USB" } else { "" };
            format!("{model} ({kind}{via})")
        }
    };

    match (&p.location, drive) {
        (Location::Network, _) => notes.push(
            "Games run from a network location load at network speed, and many launchers and anti-cheat systems \
             don't support it. Keep games on a local drive."
                .into(),
        ),
        (Location::Local { .. }, Some(d)) if is_hdd(d) => notes.push(
            "A hard disk answers each request in milliseconds rather than microseconds. Games load more slowly, and \
             open-world games that stream data while you play can stutter. Some recent games list an SSD in their \
             minimum requirements."
                .into(),
        ),
        (Location::Local { .. }, Some(d)) if is_ssd(d) && usb => notes.push(
            "An SSD over USB works for most games; its speed depends on the USB port and cable (USB 3 or newer). \
             Loading is usually a little slower than an internal SSD."
                .into(),
        ),
        (Location::Local { .. }, Some(d)) if is_ssd(d) => notes
            .push("An SSD is fast enough for current games, including ones that stream data while you play.".into()),
        _ if usb => notes.push(
            "An external drive: its speed depends on the drive inside and the USB link. A hard disk or a USB 2 port \
             makes games load slowly."
                .into(),
        ),
        _ => notes
            .push("Windows doesn't report what kind of drive this is, so Warden can't say how it suits games.".into()),
    }
    if let Some(fs) = &p.file_system {
        if fs.eq_ignore_ascii_case("FAT32") || fs.eq_ignore_ascii_case("exFAT") {
            notes.push(format!(
                "The drive uses {fs}, which keeps no journal (a power cut can damage files) and lacks NTFS \
                 permissions. Some game stores, including the Xbox app, only install to NTFS drives."
            ));
        }
    }
    if let (Some(free), Some(total)) = (p.free_bytes, p.total_bytes) {
        if total > 0 && (free as f64) < total as f64 * 0.10 {
            notes.push(format!(
                "Only {} of {} is free. Game updates often need room for a full copy of the files they replace.",
                gb(free),
                gb(total)
            ));
        }
    }
    if p.redirected {
        notes.push(
            "This folder is really on another volume than its drive letter suggests (a subst drive, link, junction or \
             mounted folder). Warden assessed the drive it's actually on."
                .into(),
        );
    }

    // Relocation: only from a hard disk, a network location or USB, and only
    // to an internal SSD with room.
    let slow =
        matches!(p.location, Location::Network) || drive.is_some_and(is_hdd) || (usb && !drive.is_some_and(is_ssd));
    let relocate = slow
        .then(|| {
            let mut fast: Vec<&(String, DriveKind, u64)> = others
                .iter()
                .filter(|(l, k, _)| {
                    is_ssd(k)
                        && !k.bus.as_deref().is_some_and(|b| b.eq_ignore_ascii_case("USB"))
                        && Some(l) != p.letter.as_ref()
                })
                .collect();
            fast.sort_by_key(|(_, _, free)| std::cmp::Reverse(*free));
            fast.first().map(|(l, k, free)| {
                format!(
                    "{l} ({}, {} free) is an internal SSD. Move the games you play most there with the launcher's own \
                     move or install-location option, so it keeps track of them; copying the files by hand usually \
                     makes the launcher download them again.",
                    k.model.clone().unwrap_or_else(|| "SSD".into()),
                    gb(*free)
                )
            })
        })
        .flatten();
    Assessment { drive: drive_line, notes, relocate }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kind(model: &str, media: &str, bus: &str) -> DriveKind {
        DriveKind { model: Some(model.into()), media: Some(media.into()), bus: Some(bus.into()) }
    }

    fn place(location: Location) -> FolderPlace {
        FolderPlace {
            path: r"E:\Games".into(),
            volume: None,
            letter: Some("E:".into()),
            location,
            removable: false,
            file_system: Some("NTFS".into()),
            free_bytes: Some(400 << 30),
            total_bytes: Some(1000 << 30),
            redirected: false,
        }
    }

    #[test]
    fn path_shapes() {
        assert!(is_unc(r"\\nas\games"));
        assert!(is_unc(r"\\?\UNC\nas\games"));
        assert!(!is_unc(r"\\?\C:\Games"));
        assert!(!is_unc(r"\\.\PhysicalDrive0"));
        assert!(!is_unc(r"C:\Games"));
        assert_eq!(letter_of(r"d:\x"), Some("D:".into()));
        assert_eq!(letter_of(r"\\nas\x"), None);
        let (root, tail) = split_volume_path(r"\\?\Volume{1b2c3d4e-0000-0000-0000-100000000000}\Games\Steam").unwrap();
        assert_eq!(root, r"\\?\Volume{1b2c3d4e-0000-0000-0000-100000000000}\");
        assert_eq!(tail, r"Games\Steam");
        assert!(split_volume_path(r"C:\Games").is_none());
    }

    #[test]
    fn hdd_gets_the_slow_storage_note_and_a_relocation_target() {
        let others = vec![
            ("C:".to_string(), kind("PNY CS2140 500GB SSD", "NVMe SSD", "NVMe"), 150u64 << 30),
            ("F:".to_string(), kind("Samsung T7", "SSD", "USB"), 900u64 << 30),
        ];
        let a = assess(&place(Location::Local { disk: 2 }), Some(&kind("WD Blue", "HDD", "SATA")), &others);
        assert_eq!(a.drive, "WD Blue (HDD)");
        assert!(a.notes[0].contains("milliseconds"));
        let r = a.relocate.unwrap();
        assert!(r.starts_with("C:"), "internal SSD only, not the USB one: {r}");
        assert!(r.contains("launcher's own"));
    }

    #[test]
    fn ssd_is_fine_and_gets_no_relocation() {
        let a = assess(&place(Location::Local { disk: 1 }), Some(&kind("Timetec MS10", "SSD", "SATA")), &[]);
        assert!(a.notes[0].contains("fast enough"));
        assert!(a.relocate.is_none());
    }

    #[test]
    fn network_usb_virtual_and_unknown() {
        let n = assess(&place(Location::Network), None, &[("C:".into(), kind("X", "NVMe SSD", "NVMe"), 100 << 30)]);
        assert_eq!(n.drive, "A network location");
        assert!(n.notes[0].contains("network"));
        assert!(n.relocate.is_some());
        let mut usb = place(Location::Local { disk: 3 });
        usb.removable = true;
        let u = assess(&usb, Some(&kind("Samsung T7", "SSD", "USB")), &[]);
        assert!(u.drive.contains("over USB") && u.notes[0].contains("USB 3"));
        let v = assess(&place(Location::Virtual), None, &[]);
        assert!(v.drive.contains("Storage Spaces"));
        let unknown = DriveKind { model: Some("Generic".into()), media: None, bus: None };
        assert!(assess(&place(Location::Local { disk: 0 }), Some(&unknown), &[]).notes[0].contains("doesn't report"));
    }

    #[test]
    fn file_system_space_and_redirection_notes() {
        let mut p = place(Location::Local { disk: 1 });
        p.file_system = Some("exFAT".into());
        p.free_bytes = Some(50 << 30);
        p.redirected = true;
        let a = assess(&p, Some(&kind("SSD", "SSD", "SATA")), &[]);
        assert!(a.notes.iter().any(|n| n.contains("Xbox app")));
        assert!(a.notes.iter().any(|n| n.contains("Only 50 GB of 1000 GB")));
        assert!(a.notes.iter().any(|n| n.contains("another volume")));
    }

    #[test]
    fn locates_local_folders_and_resolves_junctions() {
        // A local folder: the temp folder's drive.
        let tmp = std::env::temp_dir();
        let p = locate(&tmp).unwrap();
        println!("{p:#?}");
        assert!(matches!(p.location, Location::Local { .. }));
        assert_eq!(p.letter, letter_of(&tmp.to_string_lossy()));
        assert!(!p.redirected);
        // A junction to the system drive's Windows folder, made in a scratch folder of our own.
        let dir = tmp.join(format!("warden-folder-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("link");
        let target = PathBuf::from(std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()));
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .is_ok_and(|o| o.status.success());
        if made {
            let j = locate(&link).unwrap();
            let t = locate(&target).unwrap();
            assert_eq!(j.volume, t.volume, "the junction resolves to its target's volume");
        }
        // Removing the junction removes the link only, never the target.
        let _ = std::fs::remove_dir(&link);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(target.exists());
    }

    #[test]
    fn never_lists_or_reads_folder_contents() {
        // Structural guard: the assessment code has no directory listing or file reading calls.
        let src = include_str!("folder.rs");
        let code = &src[..src.find("#[cfg(test)]").unwrap()];
        for banned in ["read_dir", "FindFirstFile", "FindNextFile", "File::open", "fs::read", "ReadFile"] {
            assert!(!code.contains(banned), "{banned} found in the folder assessment");
        }
    }
}
