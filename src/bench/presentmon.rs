//! Finding a PresentMon the user installed or downloaded, and deciding whether
//! Warden may use it (0.9.0 auto-benchmarking).
//!
//! Warden never ships or downloads PresentMon (owner decision 2026-12-17). It
//! looks for Intel's PresentMon console app in Intel's own install folder, or
//! checks a file the user chose in a file dialog. A file is accepted only if
//! all of these hold, checked in this order ([`judge`]):
//!
//! 1. its Authenticode signature is valid (unchanged since signing),
//! 2. the signer is exactly "Intel Corporation",
//! 3. it is not a copy bundled inside another vendor's software (AMD
//!    Adrenalin, NVIDIA FrameView, CapFrameX, OCAT),
//! 4. its SHA-256 is on [`TESTED_BUILDS`], the exact builds that passed
//!    Warden's checks and the hands-on anti-cheat test (owner decision
//!    2026-12-17: "exact-build SHA-256 allowlist, 2.3.1 minimum").
//!
//! Only a listed build is usable. The version in Intel's file name
//! (`PresentMon-2.6.1-x64.exe`) is display text only: the console exe carries
//! no version resource and a file name can be changed, so it never enables
//! anything. It only chooses between two refusals (an old build with Intel's
//! security advisory, or a build Warden hasn't tested).
//!
//! What the window decides here is advisory. Before anything runs, the
//! elevated helper copies the file into a protected folder and checks the
//! copy again ([`crate::helper::pmtrust`]); that is the only place PresentMon
//! is ever started. There is no override: no setting, flag, environment
//! variable or "run anyway" (unit tests alone can swap the list, through a
//! `#[cfg(test)]` function).
//!
//! Nothing here runs PresentMon, opens a trace session, lists processes or
//! touches a game: the only reads are two folder listings and the file itself
//! (its bytes and its signature). Signature checks use the local certificate
//! cache only (no network, no revocation download).
//!
//! Hidden: compiled only into tests and `test-instance` builds, and shown on
//! the Benchmarks page only with `WARDEN_DEV_DEMO=autobench`.

#![cfg_attr(not(feature = "test-instance"), allow(dead_code))]

use std::path::{Path, PathBuf};

/// Intel's official PresentMon page (offers Intel's installer).
pub const INTEL_PAGE: &str = "https://game.intel.com/us/intel-presentmon/";

/// The certificate subject name Intel signs PresentMon with (checked on
/// PresentMon-2.6.1-x64.exe from Intel's GitHub release: "Intel Corporation",
/// issued by Sectigo Public Code Signing CA R36).
pub const INTEL_SIGNER: &str = "Intel Corporation";

/// Oldest build that may ever be put on [`TESTED_BUILDS`]: Intel security
/// advisory SA-01392 says to update to 2.3.1 or later. Enforced by a unit test
/// on the list, not at run time (the list is the gate).
pub const MIN_VERSION: Version = Version { major: 2, minor: 3, patch: 1 };

/// Largest file Warden reads as a PresentMon candidate. Intel's console exe is
/// about 1 MB; anything this big isn't it.
pub const MAX_EXE_BYTES: u64 = 32 * 1024 * 1024;

/// One exact PresentMon build that passed Warden's checks and the hands-on
/// anti-cheat test.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestedBuild {
    pub version: Version,
    /// SHA-256 of Intel's `PresentMon-<version>-x64.exe`, 64 hex characters
    /// (cross-checked against GitHub's published `digest` for the asset).
    pub sha256: &'static str,
    /// The day the anti-cheat test finished (YYYY-MM-DD).
    pub tested: &'static str,
    /// Where the test is written up (docs/research or the test log).
    pub test_ref: &'static str,
}

/// The builds Warden accepts. The only thing that can enable benchmarking.
///
/// EMPTY ON PURPOSE: no build has finished the hands-on anti-cheat test yet,
/// so benchmarking stays off in every build. Adding an entry needs the
/// owner's approval and the 14-day anti-cheat test (review 2026-12-17, "Final
/// trust design", step 5): download Intel's release, check Intel's signature
/// and GitHub's `digest`, run the test, then add the entry with its test date
/// and reference and record the source in docs/research. Newer releases stay
/// unsupported until then.
///
/// Candidate, pending the anti-cheat test (NOT live; tests use it as a
/// fixture, see `CANDIDATE_2_6_1`):
///   2.6.1  809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A
///   (owner's download from Intel's GitHub release; equals GitHub's digest)
pub const TESTED_BUILDS: &[TestedBuild] = &[];

/// 2.6.1 as a test fixture only. Never part of [`TESTED_BUILDS`] until the
/// owner approves it after the anti-cheat test.
#[cfg(test)]
pub const CANDIDATE_2_6_1: TestedBuild = TestedBuild {
    version: Version { major: 2, minor: 6, patch: 1 },
    sha256: "809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A",
    tested: "fixture",
    test_ref: "unit-test fixture only; pending the anti-cheat test",
};

#[cfg(test)]
thread_local! {
    static TEST_LIST: std::cell::RefCell<Option<Vec<TestedBuild>>> = const { std::cell::RefCell::new(None) };
}

/// Tests only: use `list` instead of [`TESTED_BUILDS`] on this thread.
#[cfg(test)]
pub fn set_test_allowlist(list: Option<Vec<TestedBuild>>) {
    TEST_LIST.with(|l| *l.borrow_mut() = list);
}

/// The list in force: [`TESTED_BUILDS`] (unit tests may swap it per thread).
pub fn allowlist() -> Vec<TestedBuild> {
    #[cfg(test)]
    if let Some(l) = TEST_LIST.with(|l| l.borrow().clone()) {
        return l;
    }
    TESTED_BUILDS.to_vec()
}

/// The listed build with this fingerprint, if any.
pub fn lookup(list: &[TestedBuild], sha256: &[u8; 32]) -> Option<TestedBuild> {
    let hex = crate::ident::hex(sha256);
    list.iter().find(|b| b.sha256.eq_ignore_ascii_case(&hex)).copied()
}

/// Intel's installer puts the console app in
/// `Intel\PresentMon\PresentMonConsoleApplication` (PMInstaller/PresentMon.wxs).
/// The parent folder is listed too. Neither is searched below its own level.
pub fn standard_dirs(program_files: &Path) -> Vec<PathBuf> {
    let root = program_files.join("Intel").join("PresentMon");
    vec![root.join("PresentMonConsoleApplication"), root]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The version in Intel's console file name, `PresentMon-<a.b.c>-x64.exe`
/// (any letter case). Anything else, including renamed copies, is None.
/// Display text only: it never makes a file usable.
pub fn version_from_file_name(name: &str) -> Option<Version> {
    let lower = name.to_ascii_lowercase();
    let mid = lower.strip_prefix("presentmon-")?.strip_suffix("-x64.exe")?;
    let parts: Vec<&str> = mid.split('.').collect();
    if parts.len() != 3 {
        return None;
    }
    let num = |s: &str| -> Option<u32> {
        if s.is_empty() || s.len() > 4 || !s.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        s.parse().ok()
    };
    Some(Version { major: num(parts[0])?, minor: num(parts[1])?, patch: num(parts[2])? })
}

/// Whether a file name looks like a PresentMon console exe worth checking
/// when listing Intel's folder (the version may still fail to parse).
pub fn looks_like_console(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("presentmon-") && lower.ends_with(".exe")
}

/// Whether a signer name is Intel's (exact name; surrounding spaces ignored).
pub fn is_intel_signer(name: &str) -> bool {
    name.trim() == INTEL_SIGNER
}

/// The software a path belongs to if it sits inside another vendor's folder:
/// those copies are the vendor's own build, not the user's install, even when
/// Intel signed them.
pub fn vendor_bundle(path: &Path) -> Option<&'static str> {
    const VENDORS: &[(&str, &str)] = &[
        ("amd", "AMD Software (Adrenalin)"),
        ("ati technologies", "AMD Software (Adrenalin)"),
        ("nvidia corporation", "NVIDIA software"),
        ("nvidia", "NVIDIA software"),
        ("frameview", "NVIDIA FrameView"),
        ("capframex", "CapFrameX"),
        ("ocat", "OCAT"),
    ];
    path.parent()?.components().find_map(|c| {
        let s = c.as_os_str().to_string_lossy().to_ascii_lowercase();
        VENDORS.iter().find(|(name, _)| s == *name).map(|(_, label)| *label)
    })
}

/// The Authenticode check of one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signature {
    /// Valid and trusted; the signer certificate's name.
    Valid { signer: String },
    /// No signature at all.
    Unsigned,
    /// Signed, but Windows doesn't trust it (WinVerifyTrust error code), for
    /// example because the file changed after signing.
    Untrusted(i32),
}

/// What Warden makes of one file. Only [`Verdict::Tested`] is usable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Intel's signed build, on [`TESTED_BUILDS`]; the version is the list's.
    Tested(Version),
    /// Intel's, but not on the list; the file name says it is older than
    /// [`MIN_VERSION`] (Intel's security advisory SA-01392).
    OldVersion(Version),
    /// Intel's, but not on the list (newer, older-but-safe, renamed, or not
    /// Intel's console exe). The name-derived version, if any, for display.
    Untested(Option<Version>),
    /// Validly signed by someone other than Intel.
    NotIntel(String),
    /// No signature.
    Unsigned,
    /// Signed, but changed after signing or otherwise not trusted.
    Untrusted(i32),
    /// Intel-signed, but bundled in another vendor's software.
    VendorCopy(&'static str),
    /// Nothing found, or not a file Warden can check.
    NotFound,
}

/// Shown when the protected copy no longer matches between the check and the
/// start (review table, "File changes between check and launch").
pub const CHANGED: &str = "The PresentMon file changed after Warden checked it. Nothing was run.";

impl Verdict {
    /// True only for a build on the list. Nothing else can enable benchmarking.
    pub fn usable(&self) -> bool {
        matches!(self, Verdict::Tested(_))
    }

    /// Plain-English reason, for the UI (review 2026-12-17, the table in
    /// "Final trust design").
    pub fn text(&self) -> String {
        const NOT_ORIGINAL: &str = "This file isn't Intel's original: it isn't signed, or it was changed after \
                                    signing. Warden won't run it.";
        match self {
            Verdict::Tested(v) => format!("PresentMon {v} (tested with Warden)."),
            Verdict::OldVersion(v) => format!(
                "This looks like PresentMon {v}, which has a security issue Intel fixed in {MIN_VERSION} (SA-01392). \
                 Get the current version from Intel."
            ),
            Verdict::Untested(_) => "This PresentMon build hasn't been tested with Warden yet, so benchmarking stays \
                                     off. A Warden update adds new versions after testing."
                .into(),
            Verdict::NotIntel(s) if s.trim().is_empty() => {
                "This PresentMon isn't signed by Intel. Warden only runs Intel's own PresentMon.".into()
            }
            Verdict::NotIntel(s) => {
                format!("This PresentMon comes with \"{}\". Warden only runs Intel's own PresentMon.", s.trim())
            }
            Verdict::Unsigned | Verdict::Untrusted(_) => NOT_ORIGINAL.into(),
            Verdict::VendorCopy(v) => {
                format!("This PresentMon comes with {v}. Warden only runs Intel's own PresentMon.")
            }
            Verdict::NotFound => "Warden couldn't find PresentMon. Get it from Intel's page.".into(),
        }
    }
}

/// Judge a file against the list in force ([`allowlist`]). Pure apart from
/// reading that list.
pub fn judge(path: &Path, sig: &Signature, sha256: Option<&[u8; 32]>) -> Verdict {
    judge_with(path, sig, sha256, &allowlist())
}

/// Judge a file (pure). Order: signature, publisher, vendor bundle, allowlist.
/// `sha256` is None when the file couldn't be read whole (too large).
pub fn judge_with(path: &Path, sig: &Signature, sha256: Option<&[u8; 32]>, list: &[TestedBuild]) -> Verdict {
    match sig {
        Signature::Unsigned => return Verdict::Unsigned,
        Signature::Untrusted(code) => return Verdict::Untrusted(*code),
        Signature::Valid { signer } if !is_intel_signer(signer) => return Verdict::NotIntel(signer.clone()),
        Signature::Valid { .. } => {}
    }
    if let Some(v) = vendor_bundle(path) {
        return Verdict::VendorCopy(v);
    }
    if let Some(build) = sha256.and_then(|h| lookup(list, h)) {
        return Verdict::Tested(build.version);
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    match version_from_file_name(&name) {
        Some(v) if v < MIN_VERSION => Verdict::OldVersion(v),
        named => Verdict::Untested(named),
    }
}

/// Of several checked files, the one to show: the newest tested one, else the
/// first rejected one (its reason explains the greyed-out button).
pub fn best(found: Vec<Found>) -> Option<Found> {
    let usable = found
        .iter()
        .filter_map(|f| match f.verdict {
            Verdict::Tested(v) => Some((v, f)),
            _ => None,
        })
        .max_by_key(|(v, _)| *v)
        .map(|(_, f)| f.clone());
    usable.or_else(|| found.into_iter().next())
}

/// One checked file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    pub path: PathBuf,
    pub verdict: Verdict,
    /// The file's SHA-256 (lowercase hex), for support. None if not read.
    pub sha256: Option<String>,
}

/// Check one file: signature, signer, vendor folder and fingerprint. Reads
/// the file once through one handle (bytes and signature); never runs it.
/// Advisory: the helper checks again on its own handle before anything runs.
pub fn check_file(path: &Path) -> Found {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};
    let not_found = || Found { path: path.to_path_buf(), verdict: Verdict::NotFound, sha256: None };
    let is_file = std::fs::symlink_metadata(path).map(|m| m.is_file()).unwrap_or(false);
    if !is_file {
        return not_found();
    }
    let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    else {
        return not_found();
    };
    match read_and_verify(&file, path, MAX_EXE_BYTES) {
        Ok(r) => Found {
            path: path.to_path_buf(),
            verdict: judge(path, &r.signature, Some(&r.sha256)),
            sha256: Some(crate::ident::hex(&r.sha256)),
        },
        // Too large or unreadable: still judged on its signature, never usable.
        Err(_) => Found { path: path.to_path_buf(), verdict: judge(path, &verify_signature(path), None), sha256: None },
    }
}

/// Look in Intel's install folder only (two non-recursive listings). None if
/// no PresentMon console file is there.
pub fn detect_installed() -> Option<Found> {
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
    let pf = crate::util::known_folder(&FOLDERID_ProgramFiles)?;
    let mut found = Vec::new();
    for dir in standard_dirs(&pf) {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten().take(256) {
            let name = e.file_name().to_string_lossy().into_owned();
            if looks_like_console(&name) {
                found.push(check_file(&e.path()));
            }
        }
    }
    best(found)
}

/// What one read of an open file gave: its bytes, their SHA-256, and the
/// Authenticode check made through the same handle.
pub struct FileRead {
    pub bytes: Vec<u8>,
    pub sha256: [u8; 32],
    pub signature: Signature,
}

/// Read an open file whole (at most `cap` bytes), hash those bytes, and check
/// its signature through the same handle. The caller opened it without write
/// or delete sharing, so the bytes hashed, the bytes signed and the file on
/// disk are one and the same while the handle is held.
pub fn read_and_verify(file: &std::fs::File, path: &Path, cap: u64) -> Result<FileRead, String> {
    use std::io::{Read as _, Seek, SeekFrom};
    use std::os::windows::io::AsRawHandle;
    let len = file.metadata().map_err(|e| format!("couldn't read {}: {e}", path.display()))?.len();
    if len > cap {
        return Err(format!("{} is too large to be Intel's PresentMon", path.display()));
    }
    let mut f = file;
    f.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    let mut bytes = Vec::with_capacity(len as usize);
    f.take(cap + 1).read_to_end(&mut bytes).map_err(|e| format!("couldn't read {}: {e}", path.display()))?;
    if bytes.len() as u64 > cap {
        return Err(format!("{} is too large to be Intel's PresentMon", path.display()));
    }
    let sha256 = crate::ident::Sha256::digest(&bytes)?;
    let signature = verify_signature_of(path, file.as_raw_handle() as _);
    Ok(FileRead { bytes, sha256, signature })
}

/// Authenticode check of the file at `path` (opened by WinVerifyTrust).
pub fn verify_signature(path: &Path) -> Signature {
    verify_signature_of(path, std::ptr::null_mut())
}

/// Authenticode check with WinVerifyTrust: no UI, no revocation check, and
/// certificates from the local cache only (nothing is downloaded). With a
/// handle, the file read is that open file, not whatever the path names now.
/// On success, the leaf signer certificate's simple display name.
pub fn verify_signature_of(path: &Path, handle: windows_sys::Win32::Foundation::HANDLE) -> Signature {
    use windows_sys::Win32::Security::Cryptography::{CertGetNameStringW, CERT_NAME_SIMPLE_DISPLAY_TYPE};
    use windows_sys::Win32::Security::WinTrust::{
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
        WINTRUST_ACTION_GENERIC_VERIFY_V2, WINTRUST_DATA, WINTRUST_DATA_0, WINTRUST_FILE_INFO,
        WTD_CACHE_ONLY_URL_RETRIEVAL, WTD_CHOICE_FILE, WTD_REVOKE_NONE, WTD_STATEACTION_CLOSE, WTD_STATEACTION_VERIFY,
        WTD_UI_NONE,
    };
    let wpath = crate::util::wide(&path.to_string_lossy());
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: std::mem::size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: wpath.as_ptr(),
        hFile: handle,
        pgKnownSubject: std::ptr::null_mut(),
    };
    // SAFETY: WINTRUST_DATA is plain data; zeroed is a valid start and every
    // field WinVerifyTrust reads is set below. `file`, `wpath` and the
    // caller's handle outlive both calls. The state opened by VERIFY is always
    // released by CLOSE, and the provider data and certificate pointers are
    // only read before that.
    unsafe {
        let mut data: WINTRUST_DATA = std::mem::zeroed();
        data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
        data.dwUIChoice = WTD_UI_NONE;
        data.fdwRevocationChecks = WTD_REVOKE_NONE;
        data.dwUnionChoice = WTD_CHOICE_FILE;
        data.Anonymous = WINTRUST_DATA_0 { pFile: &mut file };
        data.dwStateAction = WTD_STATEACTION_VERIFY;
        data.dwProvFlags = WTD_CACHE_ONLY_URL_RETRIEVAL;
        let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let status = WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut _);
        let mut signer = None;
        if status == 0 {
            let prov = WTHelperProvDataFromStateData(data.hWVTStateData);
            if !prov.is_null() {
                let sgnr = WTHelperGetProvSignerFromChain(prov, 0, 0, 0);
                if !sgnr.is_null() && (*sgnr).csCertChain > 0 && !(*sgnr).pasCertChain.is_null() {
                    let cert = (*(*sgnr).pasCertChain).pCert;
                    if !cert.is_null() {
                        let mut buf = [0u16; 256];
                        let n = CertGetNameStringW(
                            cert,
                            CERT_NAME_SIMPLE_DISPLAY_TYPE,
                            0,
                            std::ptr::null(),
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                        ) as usize;
                        if n > 1 {
                            signer = Some(String::from_utf16_lossy(&buf[..n - 1]));
                        }
                    }
                }
            }
        }
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(std::ptr::null_mut(), &mut action, &mut data as *mut _ as *mut _);
        signature_from_status(status, signer)
    }
}

/// WinVerifyTrust's result and the signer name read on success, as a
/// [`Signature`] (pure). A file with no embedded signature, or one that isn't
/// a signable file at all, counts as unsigned.
pub fn signature_from_status(status: i32, signer: Option<String>) -> Signature {
    const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100_u32 as i32;
    const TRUST_E_SUBJECT_FORM_UNKNOWN: i32 = 0x800B_0003_u32 as i32;
    const TRUST_E_PROVIDER_UNKNOWN: i32 = 0x800B_0001_u32 as i32;
    match (status, signer) {
        (0, Some(signer)) => Signature::Valid { signer },
        // Trusted but no readable signer name: treated as not Intel's.
        (0, None) => Signature::Valid { signer: String::new() },
        (TRUST_E_NOSIGNATURE | TRUST_E_SUBJECT_FORM_UNKNOWN | TRUST_E_PROVIDER_UNKNOWN, _) => Signature::Unsigned,
        (code, _) => Signature::Untrusted(code),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(a: u32, b: u32, c: u32) -> Version {
        Version { major: a, minor: b, patch: c }
    }

    fn intel() -> Signature {
        Signature::Valid { signer: "Intel Corporation".into() }
    }

    fn hash_of(hex: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
        }
        out
    }

    fn is_hex64(s: &str) -> bool {
        s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
    }

    /// The candidate's fingerprint, the owner's download and GitHub's digest.
    const SHA_2_6_1: &str = "809C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A";

    #[test]
    fn versions_from_intel_file_names() {
        assert_eq!(version_from_file_name("PresentMon-2.6.1-x64.exe"), Some(v(2, 6, 1)));
        assert_eq!(version_from_file_name("presentmon-2.3.1-X64.EXE"), Some(v(2, 3, 1)));
        assert_eq!(version_from_file_name("PresentMon-10.0.12-x64.exe"), Some(v(10, 0, 12)));
        for bad in [
            "PresentMon.exe",
            "PresentMon-x64.exe",
            "PresentMon-2.6-x64.exe",
            "PresentMon-2.6.1.4-x64.exe",
            "PresentMon-2.6.1-x64 (1).exe",
            "PresentMon-2.6.1-arm64.exe",
            "PresentMon-2.6.1.msi",
            "PresentMon-v2.6.1-x64.exe",
            "PresentMon-2.6.-x64.exe",
            "PresentMon-2.+6.1-x64.exe",
            "PresentMon-99999.0.0-x64.exe",
            "PresentMon64-1.9.0.exe",
            "MyPresentMon-2.6.1-x64.exe",
        ] {
            assert_eq!(version_from_file_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_order_numerically() {
        assert!(v(2, 10, 0) > v(2, 9, 9));
        assert!(v(2, 3, 0) < MIN_VERSION);
        assert!(v(2, 3, 1) >= MIN_VERSION);
        assert_eq!(v(2, 6, 1).to_string(), "2.6.1");
    }

    #[test]
    fn signer_must_be_exactly_intel() {
        assert!(is_intel_signer("Intel Corporation"));
        assert!(is_intel_signer(" Intel Corporation "));
        for bad in
            ["Advanced Micro Devices", "NVIDIA Corporation", "Intel", "intel corporation", "Intel Corporation Ltd", ""]
        {
            assert!(!is_intel_signer(bad), "{bad}");
        }
    }

    #[test]
    fn vendor_copies_are_recognised() {
        let amd = Path::new(r"C:\Program Files\AMD\CNext\CNext\PresentMon-x64.exe");
        assert_eq!(vendor_bundle(amd), Some("AMD Software (Adrenalin)"));
        let fv = Path::new(r"C:\Program Files\NVIDIA Corporation\FrameView\PresentMon-2.6.1-x64.exe");
        assert_eq!(vendor_bundle(fv), Some("NVIDIA software"));
        let fv2 = Path::new(r"D:\Tools\FrameView\PresentMon-2.6.1-x64.exe");
        assert_eq!(vendor_bundle(fv2), Some("NVIDIA FrameView"));
        assert_eq!(vendor_bundle(Path::new(r"C:\Program Files\CapFrameX\PresentMon-2.6.1-x64.exe")), Some("CapFrameX"));
        // Intel's own folder, a user folder, Warden's protected copy, and names
        // that merely contain a vendor word.
        assert_eq!(
            vendor_bundle(Path::new(
                r"C:\Program Files\Intel\PresentMon\PresentMonConsoleApplication\PresentMon-2.6.1-x64.exe"
            )),
            None
        );
        assert_eq!(vendor_bundle(Path::new(r"C:\Program Files\Warden\presentmon\PresentMon-x64.exe")), None);
        assert_eq!(vendor_bundle(Path::new(r"C:\Users\amdfan\Tools\PresentMon-2.6.1-x64.exe")), None);
        assert_eq!(vendor_bundle(Path::new(r"C:\Tools\AMD.exe")), None, "only folders count");
    }

    #[test]
    fn standard_dirs_are_intels_folders() {
        let d = standard_dirs(Path::new(r"C:\Program Files"));
        assert_eq!(d[0], PathBuf::from(r"C:\Program Files\Intel\PresentMon\PresentMonConsoleApplication"));
        assert_eq!(d[1], PathBuf::from(r"C:\Program Files\Intel\PresentMon"));
        assert!(looks_like_console("PresentMon-2.6.1-x64.exe"));
        assert!(!looks_like_console("PresentMon.exe"), "the capture app with the overlay is not the console app");
        assert!(!looks_like_console("PresentMonService.exe"));
    }

    /// Every live entry is at least 2.3.1 (SA-01392), a 64-character hex
    /// SHA-256, unique by fingerprint and by version, and dated.
    #[test]
    fn allowlist_entries_are_well_formed() {
        fn check(list: &[TestedBuild]) -> Result<(), String> {
            let mut seen = std::collections::HashSet::new();
            let mut versions = std::collections::HashSet::new();
            for b in list {
                if b.version < MIN_VERSION {
                    return Err(format!("{} is below the minimum {MIN_VERSION} (SA-01392)", b.version));
                }
                if !is_hex64(b.sha256) {
                    return Err(format!("{}: the SHA-256 must be 64 hex characters", b.version));
                }
                if !seen.insert(b.sha256.to_ascii_uppercase()) {
                    return Err(format!("{}: duplicate fingerprint", b.version));
                }
                if !versions.insert(b.version) {
                    return Err(format!("{}: listed twice", b.version));
                }
                if b.tested.trim().is_empty() || b.test_ref.trim().is_empty() {
                    return Err(format!("{}: needs its test date and test reference", b.version));
                }
            }
            Ok(())
        }
        check(TESTED_BUILDS).unwrap();
        // The checker itself catches each mistake.
        let ok = CANDIDATE_2_6_1;
        check(&[ok]).unwrap();
        assert!(check(&[TestedBuild { version: v(2, 3, 0), ..ok }]).unwrap_err().contains("minimum"));
        assert!(check(&[TestedBuild { sha256: "809C", ..ok }]).unwrap_err().contains("64 hex"));
        let bad_hex = "Z09C339627136CB618B1C702A330045614D90BED42A9A4C74F0D817D8142845A";
        assert!(check(&[TestedBuild { sha256: bad_hex, ..ok }]).unwrap_err().contains("64 hex"));
        let lower = "809c339627136cb618b1c702a330045614d90bed42a9a4c74f0d817d8142845a";
        let dup = TestedBuild { version: v(2, 6, 2), sha256: lower, ..ok };
        assert!(check(&[ok, dup]).unwrap_err().contains("duplicate"));
        assert!(check(&[TestedBuild { tested: "", ..ok }]).unwrap_err().contains("test date"));
    }

    /// The shipped list stays empty until the owner approves a build.
    #[test]
    fn shipped_allowlist_is_empty_until_approved() {
        assert!(
            TESTED_BUILDS.is_empty(),
            "TESTED_BUILDS is not empty. Adding a PresentMon build needs the owner's explicit approval AND a \
             passed 14-day hands-on anti-cheat test (review 2026-12-17, 'Final trust design', step 5). If both \
             are done, update this test together with the entry and cite the approval."
        );
        // The candidate is a fixture, never the live list.
        assert!(TESTED_BUILDS.iter().all(|b| !b.sha256.eq_ignore_ascii_case(SHA_2_6_1)));
        // With the shipped list, the genuine 2.6.1 is not usable.
        set_test_allowlist(None);
        let p = Path::new(r"C:\Tools\PresentMon-2.6.1-x64.exe");
        assert_eq!(judge(p, &intel(), Some(&hash_of(SHA_2_6_1))), Verdict::Untested(Some(v(2, 6, 1))));
    }

    #[test]
    fn the_test_allowlist_is_per_thread() {
        set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
        assert_eq!(allowlist(), vec![CANDIDATE_2_6_1]);
        std::thread::spawn(|| assert!(allowlist().is_empty())).join().unwrap();
        set_test_allowlist(None);
        assert_eq!(allowlist(), TESTED_BUILDS.to_vec());
    }

    /// Every verdict of the judge table (review "Final trust design").
    #[test]
    fn judge_table() {
        let list = [CANDIDATE_2_6_1];
        let good = hash_of(SHA_2_6_1);
        let other = [7u8; 32];
        let j = |path: &str, sig: &Signature, h: Option<&[u8; 32]>| judge_with(Path::new(path), sig, h, &list);
        let dl = r"C:\Users\Sam\Downloads\PresentMon-2.6.1-x64.exe";

        // On the list: usable anywhere (the helper copies it), any name.
        assert_eq!(j(dl, &intel(), Some(&good)), Verdict::Tested(v(2, 6, 1)));
        assert_eq!(j(r"D:\x\renamed.exe", &intel(), Some(&good)), Verdict::Tested(v(2, 6, 1)));
        assert!(j(dl, &intel(), Some(&good)).usable());
        // The list's version, not the name's.
        assert_eq!(j(r"C:\x\PresentMon-9.9.9-x64.exe", &intel(), Some(&good)), Verdict::Tested(v(2, 6, 1)));

        // Intel, not on the list: old name -> SA-01392; otherwise untested.
        assert_eq!(j(r"C:\x\PresentMon-2.3.0-x64.exe", &intel(), Some(&other)), Verdict::OldVersion(v(2, 3, 0)));
        assert_eq!(j(r"C:\x\PresentMon-1.9.0-x64.exe", &intel(), None), Verdict::OldVersion(v(1, 9, 0)));
        assert_eq!(j(r"C:\x\PresentMon-2.3.1-x64.exe", &intel(), Some(&other)), Verdict::Untested(Some(v(2, 3, 1))));
        assert_eq!(j(r"C:\x\PresentMon-2.7.0-x64.exe", &intel(), Some(&other)), Verdict::Untested(Some(v(2, 7, 0))));
        assert_eq!(j(r"C:\x\pm.exe", &intel(), Some(&other)), Verdict::Untested(None));
        assert_eq!(j(dl, &intel(), None), Verdict::Untested(Some(v(2, 6, 1))), "unread file: never usable");
        // A renamed old build gets the honest "untested", never "usable".
        assert_eq!(j(dl, &intel(), Some(&other)), Verdict::Untested(Some(v(2, 6, 1))));

        // Signature first: a listed hash never rescues a bad signature.
        assert_eq!(j(dl, &Signature::Unsigned, Some(&good)), Verdict::Unsigned);
        let bad_digest = 0x8009_6010_u32 as i32;
        assert_eq!(j(dl, &Signature::Untrusted(bad_digest), Some(&good)), Verdict::Untrusted(bad_digest));
        // Publisher second.
        let amd = Signature::Valid { signer: "Advanced Micro Devices".into() };
        assert_eq!(j(dl, &amd, Some(&good)), Verdict::NotIntel("Advanced Micro Devices".into()));
        assert_eq!(j(dl, &Signature::Valid { signer: String::new() }, None), Verdict::NotIntel(String::new()));
        // Vendor bundle third: refused even when Intel signed it and it is listed.
        let bundled = r"C:\Program Files\AMD\CNext\CNext\PresentMon-2.6.1-x64.exe";
        assert_eq!(j(bundled, &intel(), Some(&good)), Verdict::VendorCopy("AMD Software (Adrenalin)"));
        // ... but an unsigned file in a vendor folder is reported as unsigned (signature comes first).
        assert_eq!(j(bundled, &Signature::Unsigned, Some(&good)), Verdict::Unsigned);

        // With the shipped (empty) list nothing is usable.
        assert!(!judge_with(Path::new(dl), &intel(), Some(&good), &[]).usable());

        // Texts.
        let all = [
            Verdict::Tested(v(2, 6, 1)),
            Verdict::OldVersion(v(2, 0, 0)),
            Verdict::Untested(None),
            Verdict::NotIntel("X".into()),
            Verdict::NotIntel(String::new()),
            Verdict::Unsigned,
            Verdict::Untrusted(bad_digest),
            Verdict::VendorCopy("CapFrameX"),
            Verdict::NotFound,
        ];
        for verdict in &all {
            assert!(!verdict.text().is_empty());
            assert_eq!(verdict.usable(), matches!(verdict, Verdict::Tested(_)), "{verdict:?}");
        }
        assert_eq!(Verdict::Tested(v(2, 6, 1)).text(), "PresentMon 2.6.1 (tested with Warden).");
        assert_eq!(
            Verdict::OldVersion(v(2, 0, 0)).text(),
            "This looks like PresentMon 2.0.0, which has a security issue Intel fixed in 2.3.1 (SA-01392). Get the \
             current version from Intel."
        );
        assert_eq!(
            Verdict::Untested(Some(v(2, 7, 0))).text(),
            "This PresentMon build hasn't been tested with Warden yet, so benchmarking stays off. A Warden update \
             adds new versions after testing."
        );
        let not_original = "This file isn't Intel's original: it isn't signed, or it was changed after signing. \
                            Warden won't run it.";
        assert_eq!(Verdict::Unsigned.text(), not_original);
        assert_eq!(Verdict::Untrusted(bad_digest).text(), not_original);
        assert_eq!(
            Verdict::VendorCopy("CapFrameX").text(),
            "This PresentMon comes with CapFrameX. Warden only runs Intel's own PresentMon."
        );
        assert_eq!(Verdict::NotFound.text(), "Warden couldn't find PresentMon. Get it from Intel's page.");
    }

    #[test]
    fn lookup_ignores_hex_case() {
        let list = [CANDIDATE_2_6_1];
        assert_eq!(lookup(&list, &hash_of(SHA_2_6_1)), Some(CANDIDATE_2_6_1));
        let mut changed = hash_of(SHA_2_6_1);
        changed[31] ^= 1;
        assert_eq!(lookup(&list, &changed), None);
        assert_eq!(lookup(&[], &hash_of(SHA_2_6_1)), None);
    }

    #[test]
    fn win_verify_trust_results() {
        assert_eq!(signature_from_status(0, Some("Intel Corporation".into())), intel());
        assert_eq!(signature_from_status(0, None), Signature::Valid { signer: String::new() });
        for unsigned in [0x800B_0100_u32, 0x800B_0003, 0x800B_0001] {
            assert_eq!(signature_from_status(unsigned as i32, None), Signature::Unsigned, "{unsigned:X}");
        }
        // Signed but untrusted (e.g. TRUST_E_BAD_DIGEST after tampering), even if a name was read.
        let bad = 0x8009_6010_u32 as i32;
        assert_eq!(signature_from_status(bad, Some("Intel Corporation".into())), Signature::Untrusted(bad));
    }

    #[test]
    fn best_prefers_newest_tested_then_first_reason() {
        let f = |name: &str, verdict: Verdict| Found { path: PathBuf::from(name), verdict, sha256: None };
        let list = vec![
            f("a", Verdict::OldVersion(v(2, 0, 0))),
            f("b", Verdict::Tested(v(2, 5, 1))),
            f("c", Verdict::Tested(v(2, 6, 1))),
        ];
        assert_eq!(best(list).unwrap().path, PathBuf::from("c"));
        let none_usable = vec![f("a", Verdict::Unsigned), f("b", Verdict::Untested(None))];
        assert_eq!(best(none_usable).unwrap().path, PathBuf::from("a"));
        assert_eq!(best(Vec::new()), None);
    }

    #[test]
    fn a_missing_or_folder_path_is_not_found() {
        assert_eq!(
            check_file(Path::new(r"C:\no-such-folder-warden\PresentMon-2.6.1-x64.exe")).verdict,
            Verdict::NotFound
        );
        assert_eq!(check_file(&std::env::temp_dir()).verdict, Verdict::NotFound);
    }

    /// Scratch folder for the real-file tests: `WARDEN_PMTRUST_SCRATCH`, else Temp.
    pub(crate) fn scratch(tag: &str) -> PathBuf {
        let base = std::env::var_os("WARDEN_PMTRUST_SCRATCH").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        let d = base.join(format!("warden-pm-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// The owner's real Intel download, named by `WARDEN_PRESENTMON_EXE`
    /// (read-only: its bytes and signature are read; it is never run): the
    /// fingerprint is the candidate's and the signer is Intel.
    #[test]
    #[ignore = "needs WARDEN_PRESENTMON_EXE (Intel's PresentMon-2.6.1-x64.exe); read-only"]
    fn real_file_matches_the_candidate_fingerprint_and_is_intel_signed() {
        let p = PathBuf::from(std::env::var_os("WARDEN_PRESENTMON_EXE").expect("WARDEN_PRESENTMON_EXE"));
        let f = std::fs::OpenOptions::new().read(true).open(&p).unwrap();
        let r = read_and_verify(&f, &p, MAX_EXE_BYTES).unwrap();
        println!("sha256 {}\nsignature {:?}", crate::ident::hex(&r.sha256), r.signature);
        assert!(crate::ident::hex(&r.sha256).eq_ignore_ascii_case(SHA_2_6_1));
        assert_eq!(r.signature, intel());
        assert_eq!(verify_signature(&p), intel(), "by path too");
        // Shipped list: refused as untested. With the candidate: usable.
        set_test_allowlist(None);
        assert_eq!(check_file(&p).verdict, Verdict::Untested(Some(v(2, 6, 1))));
        set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
        let found = check_file(&p);
        set_test_allowlist(None);
        assert_eq!(found.verdict, Verdict::Tested(v(2, 6, 1)));
        assert!(found.sha256.unwrap().eq_ignore_ascii_case(SHA_2_6_1));
    }

    /// A copy of the signed file with one byte changed fails the signature
    /// check, so it is refused even with the candidate on the list. The copy
    /// is written to a scratch folder and never run.
    #[test]
    #[ignore = "needs WARDEN_PRESENTMON_EXE; writes a changed copy to a scratch folder"]
    fn a_copy_with_one_byte_changed_fails_verification() {
        let p = PathBuf::from(std::env::var_os("WARDEN_PRESENTMON_EXE").expect("WARDEN_PRESENTMON_EXE"));
        let mut bytes = std::fs::read(&p).unwrap();
        let d = scratch("tamper");
        // A byte in the middle of the code, well past the headers.
        let at = bytes.len() / 2;
        bytes[at] ^= 0x01;
        let copy = d.join("PresentMon-2.6.1-x64.exe");
        std::fs::write(&copy, &bytes).unwrap();
        let sig = verify_signature(&copy);
        println!("tampered signature: {sig:?}");
        assert!(matches!(sig, Signature::Untrusted(_)), "{sig:?}");
        set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
        let found = check_file(&copy);
        set_test_allowlist(None);
        assert!(matches!(found.verdict, Verdict::Untrusted(_)), "{:?}", found.verdict);
        assert!(found.verdict.text().contains("isn't Intel's original"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Prints what Warden makes of the files named by `WARDEN_PRESENTMON_EXE`
    /// (`;`-separated, read-only) and of Intel's install folder.
    #[test]
    #[ignore]
    fn real_file() {
        if let Ok(p) = std::env::var("WARDEN_PRESENTMON_EXE") {
            for one in p.split(';') {
                let path = Path::new(one);
                println!("{one}\n  signature: {:?}\n  found: {:?}", verify_signature(path), check_file(path));
            }
        }
        println!("installed: {:?}", detect_installed());
    }
}
