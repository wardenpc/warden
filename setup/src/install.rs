//! Install engine: everything except drawing. Inno Setup does the installing;
//! this module finds an existing install, checks the chosen folder, runs the
//! embedded Inno installer silently (Inno itself asks for administrator
//! rights), follows its log for progress, maps its exit code to an outcome,
//! and launches the installed Warden from this non-elevated process.

use std::fs;
use std::io::Read as _;
use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
use std::os::windows::fs::OpenOptionsExt as _;
use std::os::windows::process::CommandExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_64KEY};
use winreg::RegKey;

/// Inno's AppId (installer/warden.iss). Never changes.
pub const APP_ID: &str = "{B08B571C-A0CA-42D9-ABE4-E53DAB03409C}";

/// Warden's version (from ../Cargo.toml via build.rs).
const VERSION: &str = env!("WARDEN_VERSION");

/// The Inno Setup installer that does the real work (empty in dev builds).
static PAYLOAD: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.bin"));

/// Mutex names. Warden holds the first while open; Inno holds the SetupMutex
/// names (installer/warden.iss) while an installer runs.
const WARDEN_MUTEX: &str = "Local\\Warden.SingleInstance";
const SETUP_MUTEXES: [&str; 2] = ["Warden.Setup", "Global\\Warden.Setup"];

/// This run's temporary folder (payload + log), removed by `cleanup`.
static TEMP_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

fn wide(s: impl AsRef<std::ffi::OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(std::iter::once(0)).collect()
}

// ---------------------------------------------------------------------------
// Existing install
// ---------------------------------------------------------------------------

/// An installed Warden found in the uninstall registry.
#[derive(Clone, Debug, PartialEq)]
pub struct Existing {
    pub dir: PathBuf,
    pub version: Option<String>,
    /// A Warden desktop shortcut exists (public or user desktop).
    pub desktop_shortcut: bool,
}

pub fn existing_install() -> Option<Existing> {
    let path = format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\{APP_ID}_is1");
    let wow = format!(r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\{APP_ID}_is1");
    let tries = [
        (HKEY_LOCAL_MACHINE, path.as_str(), KEY_READ | KEY_WOW64_64KEY),
        (HKEY_CURRENT_USER, path.as_str(), KEY_READ),
        (HKEY_LOCAL_MACHINE, wow.as_str(), KEY_READ | KEY_WOW64_64KEY),
    ];
    for (root, sub, flags) in tries {
        let Ok(key) = RegKey::predef(root).open_subkey_with_flags(sub, flags) else { continue };
        let Ok(loc) = key.get_value::<String, _>("InstallLocation") else { continue };
        let loc = loc.trim().trim_end_matches('\\');
        if loc.is_empty() {
            continue;
        }
        // The drive it was on is gone: there's nothing to update, and the
        // folder must be one the user can choose.
        if loc.as_bytes().get(1) == Some(&b':') && drive_type(loc) == DRIVE_NO_ROOT_DIR {
            continue;
        }
        let version = key.get_value::<String, _>("DisplayVersion").ok().filter(|v| !v.trim().is_empty());
        return Some(Existing { dir: PathBuf::from(loc), version, desktop_shortcut: desktop_shortcut_exists() });
    }
    None
}

fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::{SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
    // SAFETY: id points to a valid GUID; p receives a CoTaskMem string that we
    // read up to its NUL and free exactly once (also on failure, where it may be set).
    unsafe {
        let hr = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT as u32, std::ptr::null_mut(), &mut p);
        let out = if hr >= 0 && !p.is_null() {
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            Some(PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len))))
        } else {
            None
        };
        if !p.is_null() {
            CoTaskMemFree(p as *const _);
        }
        out
    }
}

fn desktop_shortcut_exists() -> bool {
    use windows_sys::Win32::UI::Shell::{FOLDERID_Desktop, FOLDERID_PublicDesktop};
    [FOLDERID_PublicDesktop, FOLDERID_Desktop].iter().filter_map(known_folder).any(|d| d.join("Warden.lnk").is_file())
}

/// `C:\Program Files\Warden` (64-bit Program Files).
pub fn default_dir() -> PathBuf {
    let pf = ["ProgramW6432", "ProgramFiles"]
        .iter()
        .filter_map(|v| std::env::var(v).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| r"C:\Program Files".to_string());
    PathBuf::from(pf.trim_end_matches('\\')).join("Warden")
}

// ---------------------------------------------------------------------------
// Folder checks
// ---------------------------------------------------------------------------

const EXAMPLE: &str = r"C:\Program Files\Warden";

/// Pure string checks and normalisation (no file system access).
pub(crate) fn check_dir_syntax(input: &str) -> Result<String, String> {
    let mut s = input.trim();
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        s = s[1..s.len() - 1].trim();
    }
    if s.is_empty() {
        return Err(format!("Choose a folder to install to, like {EXAMPLE}."));
    }
    let s = s.replace('/', "\\");
    if s.starts_with("\\\\") {
        return Err(format!("Choose a folder on a local drive, like {EXAMPLE}."));
    }
    if s.contains('"') {
        return Err("Folder names can't contain quotation marks.".into());
    }
    let b = s.as_bytes();
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || b[2] != b'\\' {
        return Err(format!("Enter a full folder path, like {EXAMPLE}."));
    }
    let drive = (b[0] as char).to_ascii_uppercase();
    let parts: Vec<&str> = s[3..].split('\\').filter(|p| !p.is_empty()).collect();
    if parts.is_empty() {
        return Err("Choose a folder, not the top of a drive.".into());
    }
    for p in &parts {
        if p.chars().any(|c| matches!(c, '<' | '>' | ':' | '|' | '?' | '*') || (c as u32) < 0x20) {
            return Err("Folder names can't contain < > : | ? or *.".into());
        }
        if p.ends_with('.') || p.ends_with(' ') {
            return Err("Folder names can't end with a dot or a space.".into());
        }
        if p.starts_with(' ') {
            return Err("Folder names can't start with a space.".into());
        }
        let stem = p.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
        let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                && stem.len() == 4
                && matches!(stem.as_bytes()[3], b'1'..=b'9'));
        if reserved {
            return Err(format!("\"{p}\" is a name Windows reserves. Choose another folder name."));
        }
    }
    let out = format!("{drive}:\\{}", parts.join("\\"));
    if out.chars().count() > 200 {
        return Err("That path is too long. Choose a shorter folder path.".into());
    }
    Ok(out)
}

/// `inner` lies inside (or is) `outer`, case-insensitively, on component boundaries.
fn is_within(inner: &str, outer: &str) -> bool {
    let (i, o) = (inner.to_lowercase(), outer.trim_end_matches('\\').to_lowercase());
    !o.is_empty() && (i == o || i.starts_with(&format!("{o}\\")))
}

const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;

/// The kind of the drive a path like `D:\Games` is on.
fn drive_type(path: &str) -> u32 {
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    let root = wide(format!("{}:\\", path.chars().next().unwrap_or('C')));
    // SAFETY: root is a NUL-terminated wide string like "C:\".
    unsafe { GetDriveTypeW(root.as_ptr()) }
}

/// Check a typed or picked folder. Ok = the normalised path to install to.
/// Err = a short sentence for the user.
pub fn validate_dir(input: &str) -> Result<PathBuf, String> {
    let s = check_dir_syntax(input)?;
    match drive_type(&s) {
        DRIVE_FIXED => {}
        // The install step refuses these too, but only after Windows' prompt.
        DRIVE_REMOVABLE => {
            return Err(format!("Drive {} can be unplugged. Choose a folder on a built-in drive.", &s[..2]));
        }
        _ => return Err(format!("Drive {} isn't available. Choose a folder on a local drive.", &s[..2])),
    }
    if fs::metadata(&s).map(|m| m.is_file()).unwrap_or(false) {
        return Err("That's a file, not a folder. Choose a folder.".into());
    }
    if let Ok(win) = std::env::var("SystemRoot") {
        if is_within(&s, &win) {
            return Err("Choose a folder outside the Windows folder.".into());
        }
    }
    Ok(PathBuf::from(s))
}

/// After the folder browser: `D:\Games` becomes `D:\Games\Warden` unless the
/// picked folder is already called Warden.
pub fn with_warden_child(picked: &Path) -> PathBuf {
    let named = picked.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("Warden")).unwrap_or(false);
    if named {
        picked.to_path_buf()
    } else {
        picked.join("Warden")
    }
}

// ---------------------------------------------------------------------------
// State checks
// ---------------------------------------------------------------------------

/// Pure: is `installed` newer than `this`? Versions like "0.9.1"; anything
/// else says nothing, so no.
pub fn is_newer(installed: &str, this: &str) -> bool {
    let parts = |v: &str| v.trim().split('.').map(|p| p.parse::<u32>().ok()).collect::<Option<Vec<_>>>();
    matches!((parts(installed), parts(this)), (Some(a), Some(b)) if a > b)
}

fn mutex_exists(name: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ACCESS_DENIED};
    use windows_sys::Win32::System::Threading::{OpenMutexW, SYNCHRONIZATION_SYNCHRONIZE};
    let n = wide(name);
    // SAFETY: n is NUL-terminated; a returned handle is closed at once.
    unsafe {
        let h = OpenMutexW(SYNCHRONIZATION_SYNCHRONIZE, 0, n.as_ptr());
        if !h.is_null() {
            CloseHandle(h);
            return true;
        }
        // Held by an elevated process: it exists, we just may not open it.
        GetLastError() == ERROR_ACCESS_DENIED
    }
}

/// Warden is open (it holds `Local\Warden.SingleInstance`).
pub fn warden_running() -> bool {
    mutex_exists(WARDEN_MUTEX)
}

/// Another Warden setup (Inno's SetupMutex) is running.
pub fn other_setup_running() -> bool {
    SETUP_MUTEXES.iter().any(|n| mutex_exists(n))
}

/// This process is elevated (then Warden is not launched automatically).
pub fn is_elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: the pseudo process handle needs no closing; the token handle is
    // closed; TOKEN_ELEVATION is a plain u32 struct of the size passed.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return false;
        }
        let mut e = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            &mut e as *mut _ as *mut _,
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut len,
        );
        CloseHandle(token);
        ok != 0 && e.TokenIsElevated != 0
    }
}

/// The embedded Inno installer is present (false in development builds).
pub fn has_payload() -> bool {
    !PAYLOAD.is_empty()
}

// ---------------------------------------------------------------------------
// Installation
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Options {
    /// None: upgrade in place (Inno keeps the previous folder).
    pub dir: Option<PathBuf>,
    pub desktop_shortcut: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Preparing,
    WaitingForApproval,
    Installing,
    Finishing,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    Success {
        exe: PathBuf,
    },
    /// UAC prompt declined: nothing was installed.
    ApprovalCancelled,
    Failed {
        message: String,
        log: Option<PathBuf>,
    },
}

struct Shared {
    phase: Mutex<Phase>,
    outcome: Mutex<Option<Outcome>>,
}

/// A running installation (background thread).
pub struct Job {
    shared: Arc<Shared>,
}

/// Inno's command-line arguments. Values are quoted the way Inno parses them
/// (a quoted value after `=`; validated paths never contain `"`).
/// Without `log` (see [`hold_log`]) Inno runs without one.
pub(crate) fn inno_args(opts: &Options, log: Option<&Path>) -> Vec<String> {
    let mut a: Vec<String> =
        ["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/NOCANCEL", "/SP-", "/NORESTARTAPPLICATIONS"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    if let Some(log) = log {
        a.push(format!("/LOG=\"{}\"", log.display()));
    }
    if let Some(d) = &opts.dir {
        a.push(format!("/DIR=\"{}\"", d.display()));
    }
    a.push(format!("/MERGETASKS=\"{}desktopicon\"", if opts.desktop_shortcut { "" } else { "!" }));
    a
}

/// The full command line as Windows receives it (exe quoted, then the args).
/// std's `Command` builds the same line from `Command::new(exe)` plus
/// `raw_arg` for each argument; this copy exists to test the quoting.
#[cfg(test)]
pub(crate) fn command_line(exe: &Path, args: &[String]) -> String {
    let mut s = format!("\"{}\"", exe.display());
    for a in args {
        s.push(' ');
        s.push_str(a);
    }
    s
}

/// Progress from Inno's log text (only called once the log exists).
pub(crate) fn phase_from_log(log: &str) -> Phase {
    let started = log.find("Starting the installation process");
    let succeeded = log.contains("Installation process succeeded");
    let restart_q = started.is_some_and(|i| log[i..].contains("Need to restart Windows?"));
    if succeeded || restart_q {
        Phase::Finishing
    } else if started.is_some() {
        Phase::Installing
    } else {
        // The elevated copy hasn't started installing yet.
        Phase::WaitingForApproval
    }
}

/// The last few log lines that look like errors, without Inno's timestamps.
pub(crate) fn log_error_lines(log: &str) -> Vec<String> {
    let mut v: Vec<String> = log
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .filter(|l| {
            let low = l.to_lowercase();
            low.contains("error") || low.contains("failed") || low.contains("exception")
        })
        .map(|l| strip_timestamp(l).to_string())
        .collect();
    let n = v.len().saturating_sub(6);
    v.drain(..n);
    v
}

/// "2026-12-12 11:00:00.123   text" -> "text".
fn strip_timestamp(l: &str) -> &str {
    let b = l.as_bytes();
    let looks = b.len() > 24
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b' '
        && b[13] == b':'
        && b[..4].iter().all(u8::is_ascii_digit);
    if looks {
        l[23..].trim_start()
    } else {
        l
    }
}

/// Map Inno's exit code to an outcome. `installed_exe` is warden.exe if it
/// exists after the run; `dir` is where it was looked for.
pub(crate) fn outcome_for(
    code: u32,
    installed_exe: Option<PathBuf>,
    dir: &Path,
    log: Option<PathBuf>,
    log_text: &str,
) -> Outcome {
    let base = match code {
        0 => {
            return match installed_exe {
                Some(exe) => Outcome::Success { exe },
                None => Outcome::Failed {
                    message: format!("Setup reported success, but warden.exe wasn't found in {}.", dir.display()),
                    log,
                },
            };
        }
        // Silent mode has no wizard to cancel: the only cause is a declined
        // UAC prompt (Inno: RespawnSetupElevated -> Halt(ecCancelledBeforeInstall)).
        2 => return Outcome::ApprovalCancelled,
        1 => "Setup couldn't start. Warden may be open, or another setup may be running.".to_string(),
        3 | 4 => "The installation stopped with an error. The setup log has the details.".to_string(),
        5 => "The installation was stopped while it was running. The setup log has the details.".to_string(),
        7 => "Windows reported a problem preparing the installation. Nothing was installed.".to_string(),
        8 => {
            "Windows reported a problem preparing the installation and needs a restart. Restart, then run Setup again."
                .to_string()
        }
        n => format!("Setup exited with code {n}. Warden may not be installed correctly."),
    };
    let lines = log_error_lines(log_text);
    let message = if lines.is_empty() { base } else { format!("{base}\n\nFrom the log:\n{}", lines.join("\n")) };
    Outcome::Failed { message, log }
}

fn random_hex() -> String {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut b = [0u8; 8];
    // SAFETY: b is a writable 8-byte buffer; null algorithm handle with the
    // system-preferred RNG flag is the documented form.
    let st = unsafe {
        BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), b.len() as u32, BCRYPT_USE_SYSTEM_PREFERRED_RNG)
    };
    if st < 0 {
        // Still unique enough with the time (the folder is created exclusively anyway).
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        return format!("{t:x}");
    }
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl Job {
    /// Start installing. `repaint` is called whenever phase or outcome changes.
    pub fn start(opts: Options, repaint: Box<dyn Fn() + Send + Sync>) -> Job {
        let shared = Arc::new(Shared { phase: Mutex::new(Phase::Preparing), outcome: Mutex::new(None) });
        let s = shared.clone();
        std::thread::spawn(move || {
            let set_phase = |p: Phase| {
                let mut g = s.phase.lock().unwrap_or_else(|e| e.into_inner());
                if *g != p {
                    *g = p;
                    drop(g);
                    repaint();
                }
            };
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(&opts, &set_phase)));
            let outcome = result.unwrap_or_else(|_| Outcome::Failed {
                message: "Setup ran into an internal error. Nothing more was changed.".into(),
                log: None,
            });
            *s.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
            repaint();
        });
        Job { shared }
    }
    /// Debug builds only: a job that never runs anything, stuck at `phase`
    /// (page previews; see ui.rs).
    #[cfg(debug_assertions)]
    pub fn preview(phase: Phase) -> Job {
        Job { shared: Arc::new(Shared { phase: Mutex::new(phase), outcome: Mutex::new(None) }) }
    }

    pub fn phase(&self) -> Phase {
        *self.shared.phase.lock().unwrap_or_else(|e| e.into_inner())
    }
    /// Some once finished (then stays Some).
    pub fn outcome(&self) -> Option<Outcome> {
        self.shared.outcome.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

fn fail(message: impl Into<String>) -> Outcome {
    Outcome::Failed { message: message.into(), log: None }
}

/// Reopen the extracted installer read-only, sharing read only, and check it
/// is byte-for-byte `expected`. While the returned handle is open nobody can
/// write, delete or rename the file (or its folder), so what Inno runs, and
/// re-launches elevated, is what was checked. If any other program already
/// holds it open for writing, the open fails. On a mismatch the file is
/// deleted. Errors are user sentences.
pub(crate) fn lock_and_verify(exe: &Path, expected: &[u8]) -> Result<fs::File, String> {
    const FILE_SHARE_READ: u32 = 1;
    let mut lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(exe)
        .map_err(|e| format!("Setup couldn't open the installer it just wrote ({e})."))?;
    let mut on_disk = Vec::with_capacity(expected.len());
    if lock.read_to_end(&mut on_disk).is_err() || on_disk != expected {
        drop(lock);
        let _ = fs::remove_file(exe);
        return Err("The installer file was changed on disk before it could run. Nothing was installed.".into());
    }
    Ok(lock)
}

/// Who may use Inno's log: administrators and Windows write it, the user who
/// owns it only reads it (OW also takes away an owner's right to change this).
const LOG_SDDL: &str = "D:P(A;;FA;;;BA)(A;;FA;;;SY)(A;;FR;;;OW)";

/// Create Inno's log file, empty, and hold it. Inno overwrites it by path as
/// administrator, in a folder the user's other programs can write to. While
/// the returned handle is open the file can't be deleted or renamed, and
/// [`LOG_SDDL`] keeps those programs from turning it into a link where it is.
/// `None` if that fails: then Inno must run without a log.
pub(crate) fn hold_log(log: &Path) -> Option<fs::File> {
    hold_log_as(log, LOG_SDDL)
}

fn hold_log_as(log: &Path, sddl: &str) -> Option<fs::File> {
    use std::os::windows::io::FromRawHandle as _;
    use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let (path, sddl) = (wide(log), wide(sddl));
    let mut sd = std::ptr::null_mut();
    // SAFETY: `sddl` is NUL-terminated and `sd` a valid out pointer; the size is optional.
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return None;
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd,
        bInheritHandle: 0,
    };
    // Read access only: Inno shares its log for reading, not for writing.
    // SAFETY: `path` is NUL-terminated, `sa` and the descriptor in it outlive the call.
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            &sa,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
            std::ptr::null_mut(),
        )
    };
    // SAFETY: `sd` was allocated by the conversion above and isn't used after this.
    unsafe { LocalFree(sd) };
    // SAFETY: a valid new file handle that nothing else owns.
    (h != INVALID_HANDLE_VALUE).then(|| unsafe { fs::File::from_raw_handle(h as _) })
}

/// Inno stops with exit code 1, before it changes anything, when it can't open
/// its log. The log is then still empty, and it's run once more without one.
fn retry_without_log(code: u32, had_log: bool, log_text: &str) -> bool {
    had_log && code == 1 && log_text.is_empty()
}

/// The worker: extract, verify, run Inno, follow the log, map the result.
fn run(opts: &Options, set_phase: &dyn Fn(Phase)) -> Outcome {
    if !has_payload() {
        return fail("This build of Warden Setup doesn't contain the installer (development build).");
    }
    // (a) A fresh folder that nobody else created.
    let dir = std::env::temp_dir().join(format!("Warden-Setup-{}-{}", std::process::id(), random_hex()));
    if let Err(e) = fs::create_dir(&dir) {
        return fail(format!("Setup couldn't create a temporary folder ({e})."));
    }
    *TEMP_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir.clone());
    let exe = dir.join(format!("Warden-Install-{VERSION}.exe"));
    let log = dir.join("install.log");

    // (b) Write the installer (fails if the name already exists).
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&exe)
        .and_then(|mut f| std::io::Write::write_all(&mut f, PAYLOAD).and_then(|_| f.sync_all()));
    if let Err(e) = written {
        return fail(format!("Setup couldn't write the installer to its temporary folder ({e})."));
    }

    // (c) Lock it and check it is byte-for-byte what we wrote.
    let lock = match lock_and_verify(&exe, PAYLOAD) {
        Ok(f) => f,
        Err(message) => return fail(message),
    };

    // (d) Run Inno. It is asInvoker and asks for administrator rights itself.
    let held_log = hold_log(&log);
    let read_log = || fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).ok();
    let run_inno = |log: Option<&Path>| -> std::io::Result<u32> {
        let mut cmd = Command::new(&exe);
        for a in &inno_args(opts, log) {
            cmd.raw_arg(a);
        }
        let mut child = cmd.current_dir(&dir).spawn()?;
        // (e) Follow the log until Inno exits.
        loop {
            match child.try_wait() {
                Ok(Some(status)) => return Ok(status.code().map(|c| c as u32).unwrap_or(u32::MAX)),
                Ok(None) => {}
                Err(_) => return Ok(u32::MAX),
            }
            set_phase(match read_log() {
                Some(text) => phase_from_log(&text),
                None => Phase::WaitingForApproval,
            });
            std::thread::sleep(Duration::from_millis(150));
        }
    };
    let mut ran = run_inno(held_log.as_ref().map(|_| log.as_path()));
    if ran.as_ref().is_ok_and(|&c| retry_without_log(c, held_log.is_some(), &read_log().unwrap_or_default())) {
        ran = run_inno(None);
    }
    let code = match ran {
        Ok(c) => c,
        Err(e) => {
            drop(lock);
            let _ = fs::remove_file(&exe);
            return fail(format!("Setup couldn't start the installer ({e})."));
        }
    };
    let log_text = read_log().unwrap_or_default();
    if code == 0 {
        set_phase(Phase::Finishing);
    }

    // (f) Where did it install? The registry is authoritative.
    let installed_dir = existing_install().map(|e| e.dir).or_else(|| opts.dir.clone()).unwrap_or_else(default_dir);
    let warden = installed_dir.join("warden.exe");
    let found = warden.is_file().then_some(warden);
    // An empty log was never written by Inno: nothing to show.
    let log_path = fs::metadata(&log).is_ok_and(|m| m.len() > 0).then(|| log.clone());
    let outcome = outcome_for(code, found, &installed_dir, log_path, &log_text);

    // (g) Tidy up: keep only a failure log.
    drop(held_log);
    drop(lock);
    let _ = fs::remove_file(&exe);
    if !matches!(outcome, Outcome::Failed { .. }) {
        let _ = fs::remove_dir_all(&dir);
        let mut g = TEMP_DIR.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_deref() == Some(dir.as_path()) {
            *g = None;
        }
    }
    outcome
}

/// Start the installed Warden as the signed-in user, not elevated.
pub fn launch_warden(exe: &Path) -> Result<(), String> {
    if is_elevated() {
        return Err("Setup is running as administrator, so it won't start Warden (it would start elevated too). \
                    Open Warden from the Start menu."
            .into());
    }
    let mut cmd = Command::new(exe);
    if let Some(parent) = exe.parent() {
        cmd.current_dir(parent);
    }
    cmd.spawn()
        .map(drop)
        .map_err(|e| format!("Warden is installed, but it couldn't be started ({e}). Open it from the Start menu."))
}

// ---------------------------------------------------------------------------
// Folder picker (IFileOpenDialog through its raw COM vtable)
// ---------------------------------------------------------------------------

use windows_sys::core::{GUID, HRESULT};
type Raw = *mut core::ffi::c_void;

const CLSID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xdc1c5a9c_e88a_4dde_a5a1_60f82a20aef7);
const IID_IFILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
const IID_ISHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const FOS_PICKFOLDERS: u32 = 0x20;
const FOS_FORCEFILESYSTEM: u32 = 0x40;
const FOS_PATHMUSTEXIST: u32 = 0x800;
const SIGDN_FILESYSPATH: i32 = 0x8005_8000_u32 as i32;

// Vtable slots: IUnknown 0-2; IModalWindow::Show 3; IFileDialog SetOptions 9,
// GetOptions 10, SetFolder 12, GetResult 20. IShellItem::GetDisplayName 5.
const SLOT_RELEASE: usize = 2;
const SLOT_SHOW: usize = 3;
const SLOT_SET_OPTIONS: usize = 9;
const SLOT_GET_OPTIONS: usize = 10;
const SLOT_SET_FOLDER: usize = 12;
const SLOT_GET_RESULT: usize = 20;
const SLOT_GET_DISPLAY_NAME: usize = 5;

/// Function pointer `slot` of COM object `obj`.
///
/// SAFETY: `obj` must be a live COM interface pointer whose vtable has at
/// least `slot + 1` entries.
unsafe fn vfn(obj: Raw, slot: usize) -> *const core::ffi::c_void {
    let vtbl = *(obj as *const *const *const core::ffi::c_void);
    *vtbl.add(slot)
}

/// SAFETY: `obj` is a live COM pointer we own one reference to.
unsafe fn release(obj: Raw) {
    if !obj.is_null() {
        let f: unsafe extern "system" fn(Raw) -> u32 = std::mem::transmute(vfn(obj, SLOT_RELEASE));
        f(obj);
    }
}

fn nearest_existing(start: &Path) -> Option<PathBuf> {
    start.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf)
}

/// Modal folder picker (IFileOpenDialog with FOS_PICKFOLDERS), owned by the
/// setup window (`owner` = HWND as isize, 0 = none), starting at `start` or
/// its nearest existing parent. None = cancelled.
pub fn pick_folder(owner: isize, start: &Path) -> Option<PathBuf> {
    use windows_sys::Win32::Foundation::RPC_E_CHANGED_MODE;
    use windows_sys::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE,
    };
    use windows_sys::Win32::UI::Shell::SHCreateItemFromParsingName;

    // SAFETY: standard COM usage. Every interface pointer obtained here is
    // released exactly once; the vtable slots match the documented
    // IFileOpenDialog / IShellItem layouts; strings are NUL-terminated.
    unsafe {
        let hr = CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        // S_OK/S_FALSE: we must balance with CoUninitialize. RPC_E_CHANGED_MODE:
        // the thread is already in another apartment; proceed without it.
        let we_init = hr >= 0;
        if hr < 0 && hr != RPC_E_CHANGED_MODE {
            return None;
        }

        let mut dlg: Raw = std::ptr::null_mut();
        let mut result = None;
        if CoCreateInstance(
            &CLSID_FILE_OPEN_DIALOG,
            std::ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &IID_IFILE_OPEN_DIALOG,
            &mut dlg,
        ) >= 0
            && !dlg.is_null()
        {
            let get_opts: unsafe extern "system" fn(Raw, *mut u32) -> HRESULT =
                std::mem::transmute(vfn(dlg, SLOT_GET_OPTIONS));
            let set_opts: unsafe extern "system" fn(Raw, u32) -> HRESULT =
                std::mem::transmute(vfn(dlg, SLOT_SET_OPTIONS));
            let mut o = 0u32;
            get_opts(dlg, &mut o);
            set_opts(dlg, o | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST);

            if let Some(folder) = nearest_existing(start) {
                let w = wide(folder.as_os_str());
                let mut item: Raw = std::ptr::null_mut();
                if SHCreateItemFromParsingName(w.as_ptr(), std::ptr::null_mut(), &IID_ISHELL_ITEM, &mut item) >= 0 {
                    let set_folder: unsafe extern "system" fn(Raw, Raw) -> HRESULT =
                        std::mem::transmute(vfn(dlg, SLOT_SET_FOLDER));
                    set_folder(dlg, item);
                }
                release(item);
            }

            let show: unsafe extern "system" fn(Raw, windows_sys::Win32::Foundation::HWND) -> HRESULT =
                std::mem::transmute(vfn(dlg, SLOT_SHOW));
            // Cancel returns HRESULT_FROM_WIN32(ERROR_CANCELLED) (< 0).
            if show(dlg, owner as windows_sys::Win32::Foundation::HWND) >= 0 {
                let get_result: unsafe extern "system" fn(Raw, *mut Raw) -> HRESULT =
                    std::mem::transmute(vfn(dlg, SLOT_GET_RESULT));
                let mut item: Raw = std::ptr::null_mut();
                if get_result(dlg, &mut item) >= 0 && !item.is_null() {
                    let get_name: unsafe extern "system" fn(Raw, i32, *mut *mut u16) -> HRESULT =
                        std::mem::transmute(vfn(item, SLOT_GET_DISPLAY_NAME));
                    let mut p: *mut u16 = std::ptr::null_mut();
                    if get_name(item, SIGDN_FILESYSPATH, &mut p) >= 0 && !p.is_null() {
                        let len = (0..).take_while(|&i| *p.add(i) != 0).count();
                        result = Some(PathBuf::from(std::ffi::OsString::from_wide(std::slice::from_raw_parts(p, len))));
                        CoTaskMemFree(p as *const _);
                    }
                }
                release(item);
            }
            release(dlg);
        }
        if we_init {
            CoUninitialize();
        }
        result
    }
}

/// Open a log file in Windows' own Notepad (failure page). The full path: by
/// name alone, a notepad.exe next to this setup would be started instead.
pub fn open_log(path: &Path) {
    if let Some(notepad) = notepad() {
        let _ = Command::new(notepad).arg(path).spawn();
    }
}

fn notepad() -> Option<PathBuf> {
    let mut buf = [0u16; 260];
    // SAFETY: the buffer and its length in UTF-16 units.
    let n = unsafe {
        windows_sys::Win32::System::SystemInformation::GetWindowsDirectoryW(buf.as_mut_ptr(), buf.len() as u32)
    } as usize;
    (n > 0 && n < buf.len()).then(|| PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])).join("notepad.exe"))
}

#[cfg(test)]
#[test]
fn the_log_opens_in_windows_own_notepad() {
    let p = notepad().unwrap();
    assert!(p.is_absolute() && p.is_file(), "{}", p.display());
}

/// Remove this run's temporary folder (best effort; keeps a failure log
/// while the window is open).
pub fn cleanup() {
    if let Some(dir) = TEMP_DIR.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let _ = fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_older_setup_is_noticed() {
        assert!(is_newer("0.9.1", "0.9.0") && is_newer("0.10.0", "0.9.9") && is_newer("1.0.0", "0.9.1"));
        assert!(!is_newer("0.9.0", "0.9.0") && !is_newer("0.8.4", "0.9.0"));
        assert!(!is_newer("0.9.1-beta", "0.9.0") && !is_newer("", "0.9.0"), "unreadable says nothing");
    }

    #[test]
    fn drives_are_told_apart() {
        let windows = std::env::var("SystemRoot").unwrap();
        assert_eq!(drive_type(&windows), DRIVE_FIXED);
        let missing = ('D'..='Z').map(|c| format!("{c}:\\Warden")).find(|p| drive_type(p) == DRIVE_NO_ROOT_DIR);
        if let Some(p) = missing {
            assert!(validate_dir(&p).unwrap_err().contains("isn't available"));
        }
    }

    #[test]
    fn syntax_accepts_and_normalises() {
        assert_eq!(check_dir_syntax(r"C:\Program Files\Warden").unwrap(), r"C:\Program Files\Warden");
        assert_eq!(check_dir_syntax(r"  d:\Games\\Warden\  ").unwrap(), r"D:\Games\Warden");
        assert_eq!(check_dir_syntax(r#""C:\Program Files\Warden""#).unwrap(), r"C:\Program Files\Warden");
        assert_eq!(check_dir_syntax("C:/Tools/Warden/").unwrap(), r"C:\Tools\Warden");
        assert_eq!(check_dir_syntax(r"C:\Apps\Warden 0.4").unwrap(), r"C:\Apps\Warden 0.4");
        assert_eq!(check_dir_syntax(r"C:\Apps\console").unwrap(), r"C:\Apps\console");
        assert_eq!(check_dir_syntax(r"C:\Apps\COM10").unwrap(), r"C:\Apps\COM10");
    }

    #[test]
    fn syntax_rejects_bad_paths() {
        for bad in [
            "",
            "   ",
            "Warden",
            r"Program Files\Warden",
            r"\Warden",
            r"\\server\share\Warden",
            "//server/share/Warden",
            "C:",
            r"C:\",
            r"C:\\",
            "C:Warden",
            r"1:\Warden",
            r"C:\War<den",
            r"C:\War>den",
            r"C:\War|den",
            r"C:\War?den",
            r"C:\War*den",
            r"C:\War:den",
            "C:\\War\"den",
            "C:\\War\u{1}den",
            r"C:\Warden.",
            r"C:\Warden \x",
            r"C:\ Warden",
            r"C:\Apps\..",
            r"C:\Apps\CON",
            r"C:\Apps\nul.txt",
            r"C:\Apps\Com1",
            r"C:\Apps\LPT9\x",
            r"C:\Apps\aux ",
        ] {
            assert!(check_dir_syntax(bad).is_err(), "should reject {bad:?}");
        }
        let long = format!(r"C:\{}", "a".repeat(199));
        assert!(check_dir_syntax(&long).is_err());
        let ok = format!(r"C:\{}", "a".repeat(197));
        assert!(check_dir_syntax(&ok).is_ok());
    }

    #[test]
    fn validate_checks_the_machine() {
        assert_eq!(validate_dir(r"C:\Program Files\Warden").unwrap(), PathBuf::from(r"C:\Program Files\Warden"));
        let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        assert!(validate_dir(&format!(r"{win}\Warden")).is_err());
        assert!(validate_dir(&win).is_err());
        // A file, not a folder.
        let f = std::env::var("SystemRoot").map(|w| format!(r"{w}\notepad.exe")).unwrap();
        assert!(validate_dir(&f).is_err());
    }

    #[test]
    fn is_within_respects_component_boundaries() {
        assert!(is_within(r"C:\Windows\x", r"C:\Windows"));
        assert!(is_within(r"c:\windows", r"C:\Windows\"));
        assert!(!is_within(r"C:\WindowsApps\x", r"C:\Windows"));
        assert!(!is_within(r"C:\x", ""));
    }

    #[test]
    fn warden_child_is_added_once() {
        assert_eq!(with_warden_child(Path::new(r"D:\Games")), PathBuf::from(r"D:\Games\Warden"));
        assert_eq!(with_warden_child(Path::new(r"D:\Games\Warden")), PathBuf::from(r"D:\Games\Warden"));
        assert_eq!(with_warden_child(Path::new(r"D:\Games\WARDEN")), PathBuf::from(r"D:\Games\WARDEN"));
        assert_eq!(with_warden_child(Path::new(r"D:\")), PathBuf::from(r"D:\Warden"));
    }

    #[test]
    fn default_dir_ends_in_warden() {
        let d = default_dir();
        assert!(d.ends_with("Warden"));
        assert!(d.is_absolute());
    }

    #[test]
    fn args_for_fresh_install_and_upgrade() {
        let log = Path::new(r"C:\Users\x\AppData\Local\Temp\Warden-Setup-1-ab\install.log");
        let fresh = Options { dir: Some(PathBuf::from(r"D:\My Games\Warden")), desktop_shortcut: true };
        let a = inno_args(&fresh, Some(log));
        assert_eq!(
            a,
            vec![
                "/VERYSILENT",
                "/SUPPRESSMSGBOXES",
                "/NORESTART",
                "/NOCANCEL",
                "/SP-",
                "/NORESTARTAPPLICATIONS",
                r#"/LOG="C:\Users\x\AppData\Local\Temp\Warden-Setup-1-ab\install.log""#,
                r#"/DIR="D:\My Games\Warden""#,
                r#"/MERGETASKS="desktopicon""#,
            ]
        );
        let upgrade = Options { dir: None, desktop_shortcut: false };
        let b = inno_args(&upgrade, Some(log));
        assert!(!b.iter().any(|x| x.starts_with("/DIR")), "upgrade keeps Inno's previous folder");
        assert_eq!(b.last().unwrap(), r#"/MERGETASKS="!desktopicon""#);
        // No log could be held: everything else stays the same.
        let c = inno_args(&upgrade, None);
        assert_eq!(c, b.iter().filter(|x| !x.starts_with("/LOG")).cloned().collect::<Vec<_>>());
    }

    #[test]
    fn command_line_quotes_the_exe() {
        let cl = command_line(
            Path::new(r"C:\T e m p\Warden-Install-0.4.0.exe"),
            &["/SP-".into(), r#"/DIR="D:\A B""#.into()],
        );
        assert_eq!(cl, r#""C:\T e m p\Warden-Install-0.4.0.exe" /SP- /DIR="D:\A B""#);
    }

    #[test]
    fn phase_follows_the_log() {
        assert_eq!(phase_from_log(""), Phase::WaitingForApproval);
        assert_eq!(phase_from_log("Log opened.\nSetup version: Inno Setup 6\n"), Phase::WaitingForApproval);
        let started =
            "Log opened.\n2026-12-12 11:00:01.000   Starting the installation process.\nCreating directory: C:\\x\n";
        assert_eq!(phase_from_log(started), Phase::Installing);
        let done = format!("{started}Installation process succeeded.\n");
        assert_eq!(phase_from_log(&done), Phase::Finishing);
        let restart = format!("{started}Need to restart Windows? No\n");
        assert_eq!(phase_from_log(&restart), Phase::Finishing);
        // A restart line before the install started doesn't count.
        assert_eq!(phase_from_log("Need to restart Windows? No\n"), Phase::WaitingForApproval);
    }

    #[test]
    fn error_lines_are_extracted() {
        let log = "2026-12-12 11:00:00.100   Log opened.\n\
                   2026-12-12 11:00:01.200   Fatal exception during installation process (EFCreateError):\n\
                   2026-12-12 11:00:01.300   Rolling back changes.\n\
                   \n\
                   An error occurred while trying to replace the existing file\n\
                   2026-12-12 11:00:01.400   CopyFile failed; code 5.\n";
        let v = log_error_lines(log);
        assert_eq!(
            v,
            vec![
                "Fatal exception during installation process (EFCreateError):",
                "An error occurred while trying to replace the existing file",
                "CopyFile failed; code 5.",
            ]
        );
        let many: String = (0..10).map(|i| format!("error {i}\n")).collect();
        let v = log_error_lines(&many);
        assert_eq!(v.len(), 6);
        assert_eq!(v[0], "error 4");
        assert!(log_error_lines("all fine\n").is_empty());
    }

    #[test]
    fn exit_codes_map_to_outcomes() {
        let dir = Path::new(r"C:\Program Files\Warden");
        let exe = dir.join("warden.exe");
        let log = Some(PathBuf::from(r"C:\t\install.log"));
        assert_eq!(outcome_for(0, Some(exe.clone()), dir, None, ""), Outcome::Success { exe });
        match outcome_for(0, None, dir, log.clone(), "") {
            Outcome::Failed { message, log: l } => {
                assert!(message.contains("warden.exe wasn't found"));
                assert!(message.contains(r"C:\Program Files\Warden"));
                assert_eq!(l, log);
            }
            o => panic!("{o:?}"),
        }
        assert_eq!(outcome_for(2, None, dir, log.clone(), "anything"), Outcome::ApprovalCancelled);
        for (code, needle) in [
            (1, "couldn't start"),
            (3, "stopped with an error"),
            (4, "stopped with an error"),
            (5, "stopped while it was running"),
            (7, "problem preparing"),
            (8, "needs a restart"),
            (42, "code 42"),
            (u32::MAX, "code 4294967295"),
        ] {
            match outcome_for(code, None, dir, log.clone(), "") {
                Outcome::Failed { message, log: l } => {
                    assert!(message.contains(needle), "code {code}: {message}");
                    assert_eq!(l, log);
                }
                o => panic!("code {code}: {o:?}"),
            }
        }
        match outcome_for(4, None, dir, None, "x\nCopyFile failed; code 5.\n") {
            Outcome::Failed { message, log } => {
                assert!(message.ends_with("From the log:\nCopyFile failed; code 5."), "{message}");
                assert_eq!(log, None);
            }
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn strip_timestamp_only_strips_timestamps() {
        assert_eq!(strip_timestamp("2026-12-12 11:00:01.400   CopyFile failed"), "CopyFile failed");
        assert_eq!(strip_timestamp("CopyFile failed"), "CopyFile failed");
        assert_eq!(strip_timestamp("short"), "short");
    }

    #[test]
    fn nearest_existing_walks_up() {
        let t = std::env::temp_dir();
        assert_eq!(nearest_existing(&t.join("no-such-dir-warden-test").join("x")), Some(t.clone()));
    }

    #[test]
    fn mutex_check_handles_missing_names() {
        assert!(!mutex_exists("Local\\Warden.Setup.Test.DoesNotExist.7f3a"));
    }

    // Contract with the Inno script and the app: the names setup relies on
    // must be the ones the installer and Warden actually use.
    const ISS: &str = include_str!("../../installer/warden.iss");

    fn iss_value(key: &str) -> String {
        ISS.lines()
            .find_map(|l| l.trim().strip_prefix(&format!("{key}=")).map(str::to_string))
            .unwrap_or_else(|| panic!("{key}= missing from warden.iss"))
    }

    #[test]
    fn installer_script_uses_setups_app_id_mutexes_and_task() {
        // Inno writes a literal '{' as '{{'.
        assert_eq!(iss_value("AppId"), format!("{{{APP_ID}"), "AppId (upgrade/uninstall key)");
        assert_eq!(
            Some(iss_value("AppMutex").as_str()),
            WARDEN_MUTEX.strip_prefix("Local\\"),
            "AppMutex is Warden's running-instance mutex"
        );
        assert_eq!(iss_value("SetupMutex"), SETUP_MUTEXES.join(","), "SetupMutex");
        assert!(ISS.contains(r#"Name: "desktopicon""#), "desktopicon task used by /MERGETASKS");
        let main_rs = include_str!("../../src/main.rs");
        assert!(main_rs.contains(r#""Local\\Warden.SingleInstance""#), "Warden still holds the mutex setup checks");
    }

    #[test]
    fn installer_script_has_no_stray_preprocessor_lines() {
        // A code line starting with '#' (e.g. "#13#10 + ...") is read by
        // ISPP as a directive and the script doesn't compile.
        const DIRECTIVES: [&str; 12] =
            ["define", "undef", "ifdef", "ifndef", "if", "elif", "else", "endif", "include", "pragma", "error", "emit"];
        for (n, line) in ISS.lines().enumerate() {
            let Some(rest) = line.trim_start().strip_prefix('#') else { continue };
            let word: String = rest.chars().take_while(|c| c.is_ascii_alphabetic()).collect();
            assert!(DIRECTIVES.contains(&word.as_str()), "warden.iss line {}: {line}", n + 1);
        }
    }

    // Integrity check: scratch files only (a fresh folder under %TEMP%,
    // removed afterwards). Nothing is executed.
    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("warden-setup-test-{tag}-{}-{}", std::process::id(), random_hex()));
        fs::create_dir(&d).unwrap();
        d
    }

    #[test]
    fn verified_file_is_locked_against_changes() {
        let dir = scratch("lock");
        let exe = dir.join("Warden-Install-test.exe");
        let bytes = b"MZ fake installer bytes".to_vec();
        fs::write(&exe, &bytes).unwrap();
        let lock = lock_and_verify(&exe, &bytes).expect("matching file is accepted");
        // While locked: no writing, deleting, renaming it, or renaming its folder.
        assert!(fs::OpenOptions::new().write(true).open(&exe).is_err(), "write blocked");
        assert!(fs::remove_file(&exe).is_err(), "delete blocked");
        assert!(fs::rename(&exe, dir.join("other.exe")).is_err(), "rename blocked");
        let moved = dir.with_extension("moved");
        assert!(fs::rename(&dir, &moved).is_err(), "folder rename blocked");
        // Reading (what CreateProcess needs) still works.
        assert_eq!(fs::read(&exe).unwrap(), bytes);
        drop(lock);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn held_log_cant_be_swapped_or_turned_into_a_link() {
        let dir = scratch("log");
        let log = dir.join("install.log");
        let held = hold_log(&log).expect("a new log is created and held");
        assert_eq!(phase_from_log(&fs::read_to_string(&log).unwrap()), Phase::WaitingForApproval, "empty at first");
        assert!(fs::remove_file(&log).is_err(), "delete blocked");
        assert!(fs::rename(&log, dir.join("other.log")).is_err(), "rename blocked");
        fs::write(dir.join("planted.log"), "x").unwrap();
        assert!(fs::rename(dir.join("planted.log"), &log).is_err(), "replacing it blocked");
        // Making it a link in place takes one of the first two rights; the
        // third would hand them out. Administrators (CI) keep all of them.
        const RIGHTS: [(u32, &str); 3] = [(0x2, "write data"), (0x100, "write attributes"), (0x40000, "change access")];
        for (right, what) in RIGHTS {
            let opened = fs::OpenOptions::new().access_mode(right).open(&log);
            assert_eq!(opened.is_ok(), is_elevated(), "{what}");
        }
        drop(held);
        fs::remove_dir_all(&dir).expect("setup can still remove its folder");
    }

    #[test]
    fn inno_can_write_the_held_log_while_setup_reads_it() {
        let dir = scratch("log-write");
        let log = dir.join("install.log");
        // Everyone may write here: this process stands in for the elevated Inno.
        let held = hold_log_as(&log, "D:P(A;;FA;;;WD)").unwrap();
        let mut inno = fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(1).open(&log).unwrap();
        std::io::Write::write_all(&mut inno, b"Starting the installation process.\n").unwrap();
        assert_eq!(phase_from_log(&fs::read_to_string(&log).unwrap()), Phase::Installing);
        drop((inno, held));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_log_problem_never_stops_the_install() {
        let dir = scratch("nolog");
        let log = dir.join("install.log");
        fs::write(&log, "someone else's").unwrap();
        assert!(hold_log(&log).is_none(), "a file already there is never used");
        assert_eq!(fs::read_to_string(&log).unwrap(), "someone else's");
        fs::remove_dir_all(&dir).unwrap();
        // Inno couldn't open the held log: once more without it.
        assert!(retry_without_log(1, true, ""));
        // Not after a real error (it is in the log), a declined prompt, a
        // success, or a run that had no log.
        assert!(!retry_without_log(1, true, "Log opened."));
        assert!(!retry_without_log(2, true, "") && !retry_without_log(0, true, ""));
        assert!(!retry_without_log(1, false, ""));
    }

    #[test]
    fn changed_file_is_rejected_and_deleted() {
        let dir = scratch("tampered");
        let exe = dir.join("Warden-Install-test.exe");
        let expected = b"MZ the real installer".to_vec();
        let mut tampered = expected.clone();
        tampered[3] ^= 0xFF; // one byte different, same length
        fs::write(&exe, &tampered).unwrap();
        let err = lock_and_verify(&exe, &expected).unwrap_err();
        assert!(err.contains("changed on disk") && err.contains("Nothing was installed"), "{err}");
        assert!(!exe.exists(), "tampered file removed");
        fs::write(&exe, &expected[..expected.len() - 1]).unwrap(); // truncated
        assert!(lock_and_verify(&exe, &expected).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_already_open_for_writing_is_refused() {
        let dir = scratch("writer");
        let exe = dir.join("Warden-Install-test.exe");
        let bytes = b"MZ same bytes".to_vec();
        fs::write(&exe, &bytes).unwrap();
        // Another program keeps a write handle (it could change the file later).
        let writer = fs::OpenOptions::new().write(true).open(&exe).unwrap();
        let err = lock_and_verify(&exe, &bytes).unwrap_err();
        assert!(err.contains("couldn't open"), "{err}");
        drop(writer);
        assert!(lock_and_verify(&exe, &bytes).is_ok(), "accepted once the writer is gone");
        fs::remove_dir_all(&dir).unwrap();
    }
}
