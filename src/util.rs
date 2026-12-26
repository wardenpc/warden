//! Shared helpers: hidden process execution, admin detection, data directory.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use windows_sys::Win32::UI::Controls::Dialogs::{
    GetOpenFileNameW, GetSaveFileNameW, OFN_FILEMUSTEXIST, OFN_NOCHANGEDIR, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST,
    OPENFILENAMEW,
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// The Windows system folder (normally C:\Windows\System32), from the API
/// rather than the environment, which the caller's parent controls.
pub fn system_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW(buf.as_mut_ptr(), 260) };
    if n == 0 || n as usize >= buf.len() {
        return PathBuf::from(r"C:\Windows\System32");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
}

/// The Windows folder (normally C:\Windows), from the API.
pub fn windows_dir() -> PathBuf {
    let mut buf = [0u16; 260];
    let n = unsafe { windows_sys::Win32::System::SystemInformation::GetSystemWindowsDirectoryW(buf.as_mut_ptr(), 260) };
    if n == 0 || n as usize >= buf.len() {
        return PathBuf::from(r"C:\Windows");
    }
    PathBuf::from(String::from_utf16_lossy(&buf[..n as usize]))
}

/// Pure: where a Windows tool Warden runs lives, given the system and Windows
/// folders. Bare names are never handed to the process launcher, which looks
/// in Warden's own folder first: a planted `powershell.exe` next to a
/// portable copy would otherwise run, elevated if Warden is (audit P3).
/// Paths that already contain a folder are kept as they are.
pub(crate) fn tool_path_in(program: &str, system: &std::path::Path, windows: &std::path::Path) -> PathBuf {
    if program.contains('\\') || program.contains('/') {
        return PathBuf::from(program);
    }
    let lower = program.to_ascii_lowercase();
    let file = if lower.ends_with(".exe") { lower } else { format!("{lower}.exe") };
    match file.as_str() {
        "powershell.exe" => system.join(r"WindowsPowerShell\v1.0\powershell.exe"),
        "explorer.exe" => windows.join("explorer.exe"),
        _ => system.join(file),
    }
}

/// [`tool_path_in`] for this PC.
pub fn tool_path(program: &str) -> PathBuf {
    tool_path_in(program, &system_dir(), &windows_dir())
}

/// A known folder from the Known Folder API (not the environment, which the
/// parent process controls).
pub fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    // SAFETY: SHGetKnownFolderPath allocates a NUL-terminated wide string that
    // is read, then freed with CoTaskMemFree (also required on failure).
    unsafe {
        let mut p: windows_sys::core::PWSTR = std::ptr::null_mut();
        let hr = SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut p);
        let out = if hr >= 0 && !p.is_null() {
            let mut len = 0usize;
            while *p.add(len) != 0 {
                len += 1;
            }
            Some(PathBuf::from(String::from_utf16_lossy(std::slice::from_raw_parts(p, len))))
        } else {
            None
        };
        if !p.is_null() {
            CoTaskMemFree(p as *const std::ffi::c_void);
        }
        out
    }
}

/// Windows PowerShell's module folders that only administrators can change.
/// The per-user one (Documents\WindowsPowerShell\Modules) is left out: in an
/// elevated Warden, a module planted there by any program the user runs
/// would load with administrator rights (audit M2).
pub(crate) fn system_module_path(system: &std::path::Path, program_files: &std::path::Path) -> String {
    format!(
        "{};{}",
        program_files.join(r"WindowsPowerShell\Modules").display(),
        system.join(r"WindowsPowerShell\v1.0\Modules").display()
    )
}

/// The environment Warden gives the Windows tools it starts: only what they
/// need, built from Windows' own APIs. The inherited environment is dropped:
/// variables like PSModulePath, PATH, COR_PROFILER, COMPLUS_* and DOTNET_*
/// decide what code a tool loads, and the user's programs control them
/// (audit M2). Elevated, temporary files go to Windows' Temp folder rather than
/// the user's.
pub(crate) fn tool_env() -> Vec<(&'static str, std::ffi::OsString)> {
    use windows_sys::Win32::UI::Shell::{FOLDERID_ProgramData, FOLDERID_ProgramFiles};
    let system = system_dir();
    let windows = windows_dir();
    let program_files = known_folder(&FOLDERID_ProgramFiles).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    let program_data = known_folder(&FOLDERID_ProgramData).unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
    let drive = windows.to_string_lossy().chars().take(2).collect::<String>();
    let temp = if is_admin() { windows.join("Temp") } else { std::env::temp_dir() };
    let path = format!(
        "{};{};{};{}",
        system.display(),
        windows.display(),
        system.join("Wbem").display(),
        system.join(r"WindowsPowerShell\v1.0").display()
    );
    let s = |v: &std::path::Path| v.as_os_str().to_owned();
    vec![
        ("SystemRoot", s(&windows)),
        ("windir", s(&windows)),
        ("SystemDrive", drive.into()),
        ("ComSpec", s(&system.join("cmd.exe"))),
        ("PATH", path.into()),
        ("PATHEXT", ".COM;.EXE;.BAT;.CMD;.VBS;.VBE;.JS;.JSE;.WSF;.WSH;.MSC".into()),
        ("PSModulePath", system_module_path(&system, &program_files).into()),
        ("ProgramFiles", s(&program_files)),
        ("ProgramData", s(&program_data)),
        ("ALLUSERSPROFILE", s(&program_data)),
        ("OS", "Windows_NT".into()),
        ("PROCESSOR_ARCHITECTURE", "AMD64".into()),
        ("TEMP", s(&temp)),
        ("TMP", s(&temp)),
    ]
}

/// A Windows tool (by fixed system path, see [`tool_path`]) with no console
/// window and the clean environment of [`tool_env`]. Every tool Warden runs
/// for its work goes through this.
pub fn tool_command(program: &str) -> Command {
    let mut c = Command::new(tool_path(program));
    c.creation_flags(CREATE_NO_WINDOW).env_clear().envs(tool_env());
    c
}

/// Put in front of every PowerShell script Warden runs: module lookups see
/// only the administrator-only module folders even if PowerShell itself added
/// the per-user one at startup (audit M2).
pub(crate) fn powershell_prelude() -> String {
    use windows_sys::Win32::UI::Shell::FOLDERID_ProgramFiles;
    let pf = known_folder(&FOLDERID_ProgramFiles).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"));
    // Warden reads UTF-8; Windows' default (the old DOS code page) garbles
    // names and messages that aren't English. Not possible everywhere
    // (constrained language mode), and then nothing changes.
    format!(
        "$env:PSModulePath = '{}'; try {{ [Console]::OutputEncoding = New-Object Text.UTF8Encoding $false }} catch {{}}; ",
        system_module_path(&system_dir(), &pf).replace('\'', "''")
    )
}

/// Open Windows' own System Protection window. It always runs as
/// administrator, so the shell has to start it (Windows asks first); a refused
/// prompt isn't an error.
pub fn open_system_protection() -> Result<(), String> {
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_CANCELLED};
    let file = crate::safe_fs::wide(&tool_path("SystemPropertiesProtection.exe"));
    let null = std::ptr::null();
    // SAFETY: `file` is NUL-terminated and outlives the call; every other
    // pointer may be null.
    let r = unsafe {
        windows_sys::Win32::UI::Shell::ShellExecuteW(std::ptr::null_mut(), null, file.as_ptr(), null, null, 1)
    };
    // SAFETY: no preconditions; read right after the call.
    let e = unsafe { GetLastError() };
    if r as usize > 32 || e == ERROR_CANCELLED {
        Ok(())
    } else {
        Err(std::io::Error::from_raw_os_error(e as i32).to_string())
    }
}

/// A Windows tool's output as text. Tools such as powercfg and ipconfig write
/// the console code page, not UTF-8: read as UTF-8, letters outside English
/// turn into placeholders (GitHub issue 4). Valid UTF-8 stays as it is.
pub fn tool_text(bytes: &[u8]) -> String {
    tool_text_in(bytes, windows_sys::Win32::Globalization::CP_OEMCP)
}

/// [`tool_text`] with the code page named (for tests).
fn tool_text_in(bytes: &[u8], code_page: u32) -> String {
    use windows_sys::Win32::Globalization::MultiByteToWideChar;
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let lossy = || String::from_utf8_lossy(bytes).into_owned();
    let Ok(len) = i32::try_from(bytes.len()) else { return lossy() };
    // SAFETY: `bytes` is valid for `len` bytes; a null buffer of size 0 only
    // asks for the length needed.
    let n = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    if n <= 0 {
        return lossy();
    }
    let mut wide = vec![0u16; n as usize];
    // SAFETY: as above; `wide` has room for the `n` units given as its size.
    let n = unsafe { MultiByteToWideChar(code_page, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), n) };
    if n <= 0 {
        return lossy();
    }
    String::from_utf16_lossy(&wide[..n as usize])
}

/// What a finished tool gave: its output, or an error with what it said.
fn tool_result(program: &str, ok: bool, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    let stdout = tool_text(stdout);
    if ok {
        return Ok(stdout);
    }
    let stderr = tool_text(stderr);
    let said: Vec<&str> = [stderr.trim(), stdout.trim()].into_iter().filter(|s| !s.is_empty()).collect();
    Err(format!("{program} failed: {}", said.join(" ")))
}

/// Run a program without flashing a console window. Returns stdout on success.
pub fn run_hidden(program: &str, args: &[&str]) -> Result<String, String> {
    let out = tool_command(program).args(args).output().map_err(|e| format!("{program}: {e}"))?;
    tool_result(program, out.status.success(), &out.stdout, &out.stderr)
}

/// Run a PowerShell script (no profile, hidden window). Returns stdout.
///
/// Only for actions the user starts (apply, undo, repair): nothing at startup
/// or on page open runs PowerShell. `-ExecutionPolicy Bypass` stays so the
/// built-in modules these actions use load even under a strict policy.
pub fn powershell(script: &str) -> Result<String, String> {
    let script = format!("{}{script}", powershell_prelude());
    run_hidden("powershell.exe", &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script])
}

/// Like [`powershell`], but gives up (and kills the process it started) after
/// `timeout`. For reads whose caller must never wait indefinitely.
pub fn powershell_timeout(script: &str, timeout: std::time::Duration) -> Result<String, String> {
    let script = format!("{}{script}", powershell_prelude());
    run_hidden_timeout(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-ExecutionPolicy", "Bypass", "-Command", &script],
        timeout,
    )
}

/// "1 run", "2 runs".
pub fn count(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The message of a failed command, for one line in the app: PowerShell wraps
/// a long error over several lines and adds where in the script it happened.
pub fn command_error(e: &str) -> String {
    let message: Vec<&str> = e
        .lines()
        .map(str::trim)
        .take_while(|l| !l.is_empty() && !l.starts_with("At line:") && !l.starts_with("+ "))
        .collect();
    if message.is_empty() {
        return "unknown error".into();
    }
    message.join(" ")
}

/// Reads everything a child writes to one pipe.
type Drain = std::thread::JoinHandle<Vec<u8>>;

/// Start a hidden tool, with its output (stdout, stderr) read on helper
/// threads so a chatty child can't block on a full pipe.
pub fn spawn_drained<A: AsRef<std::ffi::OsStr>>(
    program: &str,
    args: &[A],
) -> Result<(std::process::Child, Drain, Drain), String> {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = tool_command(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{program}: {e}"))?;
    let drain = |r: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut r) = r {
                let _ = r.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|s| Box::new(s) as Box<dyn Read + Send>));
    Ok((child, out, err))
}

/// [`run_hidden`] with a deadline: on timeout only the child this call started
/// is killed.
pub fn run_hidden_timeout(program: &str, args: &[&str], timeout: std::time::Duration) -> Result<String, String> {
    let (mut child, out_t, err_t) = spawn_drained(program, args)?;
    let start = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if start.elapsed() >= timeout => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("{program} did not finish within {} s", timeout.as_secs()));
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(25)),
            Err(e) => return Err(format!("{program}: {e}")),
        }
    };
    let (stdout, stderr) = (out_t.join().unwrap_or_default(), err_t.join().unwrap_or_default());
    tool_result(program, status.success(), &stdout, &stderr)
}

#[cfg(test)]
thread_local! {
    /// Per-test data folder: end-to-end tests point backups and History at a
    /// throwaway folder, never the real %LOCALAPPDATA%\Warden.
    static TEST_DATA_DIR: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// Settings for property tests (proptest): a modest number of cases so the
/// suite stays fast, and no regression files written into the source tree (a
/// failing case is printed; keep it as a plain test).
#[cfg(test)]
pub fn proptest_config(cases: u32) -> proptest::test_runner::Config {
    proptest::test_runner::Config { cases, failure_persistence: None, ..Default::default() }
}

/// A fresh empty folder under the system temp folder for one test or
/// property-test case (never Warden's data folder), removed when the guard
/// drops.
#[cfg(test)]
pub fn proptest_dir(tag: &str) -> ScratchFolder {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("warden-prop-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    ScratchFolder(dir)
}

/// See [`proptest_dir`].
#[cfg(test)]
pub struct ScratchFolder(pub PathBuf);

#[cfg(test)]
impl std::ops::Deref for ScratchFolder {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

#[cfg(test)]
impl Drop for ScratchFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Use a throwaway data folder for the current test thread until the guard
/// drops (the folder is deleted then).
#[cfg(test)]
pub fn scratch_data_dir(tag: &str) -> ScratchDir {
    let dir = std::env::temp_dir().join(format!("warden-test-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    TEST_DATA_DIR.with(|d| *d.borrow_mut() = Some(dir.clone()));
    ScratchDir(dir)
}

/// The current test thread's throwaway data folder, if any.
#[cfg(test)]
pub fn test_data_dir() -> Option<PathBuf> {
    TEST_DATA_DIR.with(|d| d.borrow().clone())
}

#[cfg(test)]
pub struct ScratchDir(pub PathBuf);

#[cfg(test)]
impl Drop for ScratchDir {
    fn drop(&mut self) {
        TEST_DATA_DIR.with(|d| *d.borrow_mut() = None);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Process-wide throwaway data folder for the headless UI tests
/// (`ui/smoke.rs`): the app saves settings and reads its records on worker
/// threads, which don't see the per-thread folder above.
#[cfg(test)]
static PROCESS_TEST_DATA_DIR: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

/// Point every thread of the test process at `dir` until the guard drops.
/// Callers serialise themselves (one UI test at a time).
#[cfg(test)]
pub fn process_scratch_data_dir(dir: PathBuf) -> ProcessScratchDir {
    *PROCESS_TEST_DATA_DIR.lock().unwrap_or_else(|p| p.into_inner()) = Some(dir);
    ProcessScratchDir
}

#[cfg(test)]
pub struct ProcessScratchDir;

#[cfg(test)]
impl Drop for ProcessScratchDir {
    fn drop(&mut self) {
        *PROCESS_TEST_DATA_DIR.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
}

/// %LOCALAPPDATA%\Warden (created if missing). Backups live here.
pub fn data_dir() -> PathBuf {
    // Inside the administrator helper per-user files are never used (A2).
    if crate::helper::sealed() {
        return PathBuf::from(crate::helper::SEALED_DATA_DIR);
    }
    #[cfg(test)]
    if let Some(dir) = TEST_DATA_DIR.with(|d| d.borrow().clone()) {
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    #[cfg(test)]
    if let Some(dir) = PROCESS_TEST_DATA_DIR.lock().unwrap_or_else(|p| p.into_inner()).clone() {
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // Tests never use the account's real folder, even when a test sets no
    // scratch folder of its own: before 0.9.0 one test rewrote the real
    // priority-ledger.json on every `cargo test`. They get a throwaway folder
    // per test process instead (regression test:
    // `tests::tests_never_resolve_the_real_data_folder`).
    if cfg!(test) {
        let dir = std::env::temp_dir().join(format!("warden-test-data-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // The helper reading 0.6's files never creates the folder (audit A2-03),
    // and takes the folder only from Windows, never from %LOCALAPPDATA%.
    if crate::helper::pre_seal() {
        return pre_seal_data_dir().unwrap_or_else(|| PathBuf::from(crate::helper::SEALED_DATA_DIR));
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("Warden");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// The per-user Warden folder the administrator helper may read (and move
/// older records out of) before it seals. The environment variable
/// %LOCALAPPDATA% is not used: any program the user runs can point it (or
/// the user's own Known Folder setting) at a folder only administrators can
/// change, whose fixed file names the helper would then read, write and
/// delete. So the folder comes from Windows' known-folder list, and it must
/// be a real folder (not a link) whose actual location on disk is inside the
/// profile folder of the account the helper runs as: a place that account
/// can already change without the helper. (Its owner is not what counts:
/// Warden versions before 0.7 ran as administrator, so their folder is often
/// owned by Administrators.) A folder that isn't there is fine: there is
/// nothing to move, and the helper never creates it. None: it fails a check,
/// and the helper uses the sealed location, where the migration finds nothing.
fn pre_seal_data_dir() -> Option<PathBuf> {
    let dir = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)?.join("Warden");
    let profile = current_profile_dir()?;
    folder_in_profile(&dir, &profile).then_some(dir)
}

/// True if `dir` is missing, or is a real folder (not a link of any kind)
/// whose final path on disk, with every link above it resolved, is inside
/// `profile`.
pub(crate) fn folder_in_profile(dir: &std::path::Path, profile: &std::path::Path) -> bool {
    use crate::safe_fs::{DIRECTORY, REPARSE};
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let h = match crate::safe_fs::open_no_follow(dir, FILE_READ_ATTRIBUTES, share) {
        Ok(None) => return true,
        Ok(Some(h)) => h,
        Err(_) => return false,
    };
    let Ok(i) = crate::safe_fs::info(h.0) else { return false };
    if i.attrs & DIRECTORY == 0 || i.attrs & REPARSE != 0 {
        return false;
    }
    let Some(real) = final_path(h.0) else { return false };
    // The profile resolved the same way (short 8.3 names, a profile moved
    // through a link), so both sides are compared as real locations.
    let profile = std::fs::canonicalize(profile).unwrap_or_else(|_| profile.to_path_buf());
    path_is_inside(&real, &profile)
}

/// `child` is `parent` itself or below it (no text tricks: compared part by
/// part, case-insensitively, after dropping the `\\?\` prefix).
fn path_is_inside(child: &std::path::Path, parent: &std::path::Path) -> bool {
    let norm = |p: &std::path::Path| -> Vec<String> {
        let s = p.to_string_lossy().replace('/', "\\");
        let s = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        s.split('\\').filter(|c| !c.is_empty()).map(|c| c.to_lowercase()).collect()
    };
    let (c, p) = (norm(child), norm(parent));
    !p.is_empty() && !c.iter().any(|x| x == "..") && !p.iter().any(|x| x == "..") && c.starts_with(&p)
}

/// The final path of an open file or folder (every link resolved).
fn final_path(h: windows_sys::Win32::Foundation::HANDLE) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::{GetFinalPathNameByHandleW, FILE_NAME_NORMALIZED, VOLUME_NAME_DOS};
    let mut buf = vec![0u16; 32_768];
    // SAFETY: valid handle; `buf.len()` is the buffer's size in characters.
    let n = unsafe {
        GetFinalPathNameByHandleW(h, buf.as_mut_ptr(), buf.len() as u32, FILE_NAME_NORMALIZED | VOLUME_NAME_DOS)
    };
    if n == 0 || n as usize >= buf.len() {
        return None;
    }
    buf.truncate(n as usize);
    Some(std::ffi::OsString::from_wide(&buf).into())
}

/// The profile folder of the account this process runs as, from Windows
/// (its profile list, which other programs of the user can't change).
fn current_profile_dir() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::TOKEN_QUERY;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows_sys::Win32::UI::Shell::GetUserProfileDirectoryW;
    // SAFETY: the token is closed below; `len` is the buffer's size in characters.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = GetUserProfileDirectoryW(token, buf.as_mut_ptr(), &mut len);
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        buf.truncate(n);
        (!buf.is_empty()).then(|| std::ffi::OsString::from_wide(&buf).into())
    }
}

/// The SID of the account this process runs as ("S-1-5-21-..."), from the
/// process token. None if it can't be read.
pub fn current_user_sid() -> Option<String> {
    // SAFETY: the pseudo-handle of the current process needs no closing.
    process_user_sid(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() })
}

/// The account signed in to this desktop: the owner of the shell (Explorer).
/// None if there is no shell window or its owner can't be read.
pub fn desktop_user_sid() -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId};
    // SAFETY: plain queries; the process handle is closed below.
    unsafe {
        let shell = GetShellWindow();
        if shell.is_null() {
            return None;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(shell, &mut pid);
        if pid == 0 {
            return None;
        }
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return None;
        }
        let sid = process_user_sid(h);
        CloseHandle(h);
        sid
    }
}

/// Audit C9: Warden runs as another account than the one signed in (a
/// standard user chose "Run as administrator" and typed an administrator's
/// credentials). Per-user settings would then change that administrator's
/// settings, not the user's. When either side can't be read, an elevated
/// process answers true (fail closed, see [`other_account`]); an unelevated one false.
pub fn runs_as_other_account() -> bool {
    static R: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *R.get_or_init(|| other_account(current_user_sid(), desktop_user_sid(), is_admin()))
}

/// Pure rule for [`runs_as_other_account`]. When either side can't be read,
/// an elevated process assumes it is another account (fail closed: per-user
/// writes are refused and the uninstaller keeps the user's folder). Under
/// Windows' Administrator Protection the elevated account may be unable to
/// read the shell's owner at all. An unelevated process can't be another
/// account in that sense, so it stays false.
fn other_account(current: Option<String>, desktop: Option<String>, elevated: bool) -> bool {
    match (current, desktop) {
        (Some(a), Some(b)) => a != b,
        _ => elevated,
    }
}

/// The signed-in desktop user's Warden folder, for the uninstaller when it
/// runs as another account (threat model B2: a standard user typed an
/// administrator's password). The profile folder comes from Windows' profile
/// list in HKLM, which only administrators can change; the user's own Known
/// Folder settings and %LOCALAPPDATA% are not used, since they could point an
/// elevated program anywhere. The folder must be a real folder inside that
/// profile (or missing). None when any of this can't be read.
pub fn desktop_user_data_dir() -> Option<PathBuf> {
    let sid = desktop_user_sid()?;
    let key = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\ProfileList\{sid}"),
            winreg::enums::KEY_READ,
        )
        .ok()?;
    let raw: String = key.get_value("ProfileImagePath").ok()?;
    let profile = PathBuf::from(expand_env(&raw)?);
    let dir = profile.join("AppData").join("Local").join("Warden");
    folder_in_profile(&dir, &profile).then_some(dir)
}

/// `%NAME%` parts replaced by the environment (ProfileImagePath is stored as
/// `%SystemDrive%\Users\name`). None if a name isn't set or a `%` is unpaired.
fn expand_env(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('%') {
        out.push_str(&rest[..i]);
        let after = &rest[i + 1..];
        let j = after.find('%')?;
        out.push_str(&std::env::var(&after[..j]).ok()?);
        rest = &after[j + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The message for a per-user change refused under [`runs_as_other_account`].
pub const OTHER_ACCOUNT: &str = "Warden is running as a different account than the one signed in, so this setting \
     would change that account's settings, not yours. Close Warden and open it normally (not with \"Run as \
     administrator\"); Warden asks for administrator permission only when a change needs it.";

fn process_user_sid(process: windows_sys::Win32::Foundation::HANDLE) -> Option<String> {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, HANDLE};
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, TokenUser, TOKEN_QUERY, TOKEN_USER};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    // SAFETY: token handle closed below; buffer sized by the first call; the
    // string from ConvertSidToStringSidW is freed with LocalFree.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        let mut len = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut len);
        let mut buf = vec![0u64; (len as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
        CloseHandle(token);
        if ok == 0 {
            return None;
        }
        let user = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut s: windows_sys::core::PWSTR = std::ptr::null_mut();
        if ConvertSidToStringSidW(user.User.Sid, &mut s) == 0 || s.is_null() {
            return None;
        }
        let mut n = 0usize;
        while *s.add(n) != 0 {
            n += 1;
        }
        let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, n));
        LocalFree(s.cast());
        Some(out)
    }
}

/// True when the process runs elevated (needed for HKLM / DNS changes).
/// A `WARDEN_TEST_INSTANCE` run: an on-screen test build beside a running Warden,
/// with its own instance name and a scratch backup store. Only in builds made
/// with `--features test-instance`, never in an elevated process, where it
/// would move the protected store into a folder the user can write (audit M3),
/// and only when the data folder is a scratch one. With `LOCALAPPDATA` left at
/// the account's real folder (read from the Known Folder API, not the
/// environment) the build runs as plain Warden and no test hook is active.
pub fn test_instance() -> bool {
    cfg!(feature = "test-instance")
        && std::env::var_os(TEST_INSTANCE_VAR).is_some()
        && !is_admin()
        && scratch_data_folder()
}

/// Whether [`data_dir`] is not the account's real Warden folder (worked out
/// once: neither changes while Warden runs).
fn scratch_data_folder() -> bool {
    static SCRATCH: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SCRATCH.get_or_init(|| {
        let real = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData).map(|p| p.join("Warden"));
        is_scratch_folder(&data_dir(), real.as_deref())
    })
}

/// Pure part of [`scratch_data_folder`]: true only when the real folder is
/// known and `data` is another folder (case and trailing slashes ignored).
pub fn is_scratch_folder(data: &std::path::Path, real: Option<&std::path::Path>) -> bool {
    let key = |p: &std::path::Path| p.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    real.is_some_and(|real| key(data) != key(real))
}

pub const TEST_INSTANCE_VAR: &str = "WARDEN_TEST_INSTANCE";

/// A simulated hardware profile (JSON, see `hw_profile::SimulatedFile`) that
/// replaces the detected hardware. Only in a [`test_instance`] run of a debug
/// build: never in an optimized build (even one made with the test-instance
/// feature) and never elevated. Simulated readings are not hardware validation.
pub fn test_hardware() -> Option<PathBuf> {
    if !test_instance() || !cfg!(debug_assertions) {
        return None;
    }
    std::env::var_os(TEST_HARDWARE_VAR).filter(|v| !v.is_empty()).map(PathBuf::from)
}

pub const TEST_HARDWARE_VAR: &str = "WARDEN_TEST_HARDWARE";

pub fn is_admin() -> bool {
    unsafe { windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0 }
}

/// A game that seems to be running now, named for a message; None when none
/// is seen. Read-only, from Windows' own "a full-screen game or program is in
/// front" state (what it uses to hold back notifications). Warden doesn't list
/// running programs (its anti-cheat boundary), so it can't see a borderless
/// game behind its window; changes that drop the network connection also ask
/// the user to close games first.
pub fn game_running() -> Option<String> {
    game_from(fullscreen_in_front())
}

/// Pure part of [`game_running`]: Windows' full-screen state is the only signal.
pub(crate) fn game_from(fullscreen: bool) -> Option<String> {
    fullscreen.then(|| "A full-screen game or program".into())
}

/// Windows reports a full-screen Direct3D program, or another full-screen
/// program, in front (`SHQueryUserNotificationState`).
fn fullscreen_in_front() -> bool {
    use windows_sys::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_RUNNING_D3D_FULL_SCREEN};
    let mut state = 0;
    // SAFETY: out pointer to a plain enum value.
    let hr = unsafe { SHQueryUserNotificationState(&mut state) };
    hr >= 0 && (state == QUNS_BUSY || state == QUNS_RUNNING_D3D_FULL_SCREEN)
}

/// Window property the running instance sets on its own window, so a second
/// launch finds Warden's window and not some other window titled "Warden".
pub const INSTANCE_PROP: &str = "Warden.Instance";
/// Registered window message a second launch posts to a running instance that
/// is hidden in the notification area, asking it to show itself. Handled by the
/// tray (ui/tray); harmless if nothing handles it.
pub const RESTORE_MSG: &str = "Warden.Restore";

/// `RegisterWindowMessageW(RESTORE_MSG)` (same value in every process).
pub fn restore_message_id() -> u32 {
    let name = wide(RESTORE_MSG);
    // SAFETY: valid NUL-terminated string.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(name.as_ptr()) }
}

/// Standard Windows "Open" dialog for choosing a game executable. Blocking
/// (call from a worker thread). Returns the chosen file's full path; the
/// dialog itself neither opens nor runs it. None if cancelled.
pub fn pick_exe() -> Option<PathBuf> {
    pick_open_file("Choose a game executable", &[("Programs (*.exe)", "*.exe")])
}

/// Standard Windows folder picker. Blocking (call from a worker thread).
/// Returns the chosen folder; nothing in it is opened or listed. None if
/// cancelled or not a file system folder.
pub fn pick_folder(title: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::{CoInitializeEx, CoTaskMemFree, CoUninitialize, COINIT_APARTMENTTHREADED};
    use windows_sys::Win32::UI::Shell::{
        SHBrowseForFolderW, SHGetPathFromIDListW, BIF_NEWDIALOGSTYLE, BIF_NONEWFOLDERBUTTON, BIF_RETURNONLYFSDIRS,
        BROWSEINFOW,
    };
    let title = wide(title);
    let mut buf = vec![0u16; 32_768];
    // SAFETY: COM is initialised for this worker thread only and released
    // below; all pointers outlive the calls; the ID list is freed by CoTaskMemFree.
    unsafe {
        let init = CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32);
        let mut bi: BROWSEINFOW = std::mem::zeroed();
        bi.lpszTitle = title.as_ptr();
        bi.ulFlags = BIF_RETURNONLYFSDIRS | BIF_NEWDIALOGSTYLE | BIF_NONEWFOLDERBUTTON;
        let pidl = SHBrowseForFolderW(&bi);
        let ok = !pidl.is_null() && SHGetPathFromIDListW(pidl, buf.as_mut_ptr()) != 0;
        if !pidl.is_null() {
            CoTaskMemFree(pidl as _);
        }
        if init >= 0 {
            CoUninitialize();
        }
        ok.then(|| buf_to_path(&buf))
    }
}

/// Build a double-NUL-terminated OPENFILENAME filter from (label, pattern) pairs.
fn dialog_filter(filters: &[(&str, &str)]) -> Vec<u16> {
    let mut s = String::new();
    for (label, pattern) in filters {
        s.push_str(label);
        s.push('\0');
        s.push_str(pattern);
        s.push('\0');
    }
    s.push('\0');
    s.encode_utf16().collect()
}

/// Standard "Open" dialog for one existing file. Blocking (worker thread).
/// Returns the full path, or None if cancelled. The file is not opened here.
pub fn pick_open_file(title: &str, filters: &[(&str, &str)]) -> Option<PathBuf> {
    file_dialog(title, filters, "", None, |ofn| {
        ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        // SAFETY: `file_dialog` keeps everything `ofn` points at alive.
        unsafe { GetOpenFileNameW(ofn) != 0 }
    })
}

/// Write a file the user chose to save, in one step: a full disk or a removed
/// drive leaves an older file with that name as it was.
pub fn write_export(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    let part = path.with_file_name(name);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&part)?;
    let written = f.write_all(bytes).and_then(|_| f.sync_all());
    drop(f);
    written.and_then(|_| std::fs::rename(&part, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&part);
    })
}

/// Standard "Save As" dialog. Blocking (worker thread). `default_name` is the
/// suggested file name; `default_ext` (no dot) is appended if the user types
/// none. Windows asks before overwriting an existing file. Returns the full
/// path, or None if cancelled. Nothing is written here.
pub fn pick_save_file(title: &str, default_name: &str, filters: &[(&str, &str)], default_ext: &str) -> Option<PathBuf> {
    file_dialog(title, filters, &sanitize_file_name(default_name), Some(default_ext), |ofn| {
        ofn.Flags = OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR;
        // SAFETY: `file_dialog` keeps everything `ofn` points at alive.
        unsafe { GetSaveFileNameW(ofn) != 0 }
    })
}

/// Fill in the dialog structure, let `show` open the dialog, and return the
/// chosen path.
fn file_dialog(
    title: &str,
    filters: &[(&str, &str)],
    name: &str,
    default_ext: Option<&str>,
    show: impl FnOnce(&mut OPENFILENAMEW) -> bool,
) -> Option<PathBuf> {
    let filter = dialog_filter(filters);
    let title = wide(title);
    let ext = default_ext.map(wide);
    let mut buf = vec![0u16; 32_768];
    for (i, c) in name.encode_utf16().take(buf.len() - 1).enumerate() {
        buf[i] = c;
    }
    // SAFETY: plain data; all-zero is valid.
    let mut ofn: OPENFILENAMEW = unsafe { std::mem::zeroed() };
    ofn.lStructSize = std::mem::size_of::<OPENFILENAMEW>() as u32;
    ofn.lpstrFilter = filter.as_ptr();
    ofn.lpstrFile = buf.as_mut_ptr();
    ofn.nMaxFile = buf.len() as u32;
    ofn.lpstrTitle = title.as_ptr();
    ofn.lpstrDefExt = ext.as_ref().map_or(std::ptr::null(), |e| e.as_ptr());
    show(&mut ofn).then(|| buf_to_path(&buf))
}

fn buf_to_path(buf: &[u16]) -> PathBuf {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    PathBuf::from(String::from_utf16_lossy(&buf[..len]))
}

/// Make a user-supplied title safe as a suggested file name: Windows-reserved
/// characters and control characters become '_', length is capped, and an
/// empty result becomes "export".
pub fn sanitize_file_name(name: &str) -> String {
    let mut s: String =
        name.chars()
            .map(|c| {
                if c.is_control() || matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
                    '_'
                } else {
                    c
                }
            })
            .take(120)
            .collect();
    s = s.trim().trim_end_matches('.').trim().to_string();
    if s.is_empty() {
        "export".into()
    } else {
        s
    }
}

/// A message box without an owner, on top. Blocks until it is closed: call it
/// on a thread of its own. `icon` is one of the `MB_ICON*` values.
pub fn message_box(text: &str, icon: u32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_OK, MB_SETFOREGROUND, MB_TOPMOST};
    let (text, title) = (wide(text), wide("Warden"));
    let style = MB_OK | icon | MB_SETFOREGROUND | MB_TOPMOST;
    // SAFETY: NUL-terminated strings that outlive the call; no owner.
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), style) };
}

/// Lock, whatever happened on another thread: a panic there must not lock the
/// rest of the app out of the value.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The text with its first letter in upper case.
pub fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// The text with its first letter in lower case.
pub fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

/// "a", "a and b", "a, b and c".
pub fn and_list<S: std::borrow::Borrow<str>>(items: &[S]) -> String {
    match items {
        [] => String::new(),
        [one] => one.borrow().to_string(),
        [rest @ .., last] => format!("{} and {}", rest.join(", "), last.borrow()),
    }
}

/// Minutes and seconds: "1:05".
pub fn mmss(s: u32) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// The time now, in Unix seconds.
pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// The middle value, or the mean of the two middle ones. None when empty.
pub fn median(v: &[f64]) -> Option<f64> {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    let m = s.len() / 2;
    match s.len() {
        0 => None,
        n if n % 2 == 1 => Some(s[m]),
        _ => Some((s[m - 1] + s[m]) / 2.0),
    }
}

/// UTF-16, NUL-terminated string for Win32 calls.
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// GitHub issue 4: ipconfig's message on a Czech PC (console code page 852)
    /// was shown with placeholders for its accented letters.
    #[test]
    fn tool_messages_in_other_languages_are_readable() {
        let czech = b"Po\xa7adovan\xa0 operace vy\xa7aduje zv\xec\xe7en\xa0 opr\xa0vn\xd8n\xa1.";
        assert_eq!(tool_text_in(czech, 852), "Požadovaná operace vyžaduje zvýšená oprávnění.");
        // Text that is already UTF-8, and plain English, stay as they are.
        assert_eq!(tool_text_in("Požadovaná".as_bytes(), 852), "Požadovaná");
        assert_eq!(tool_text_in(b"OK\r\n", 852), "OK\r\n");
        assert_eq!(tool_text(b""), "");
        // An unknown code page never fails, it only can't be read better.
        assert_eq!(tool_text_in(b"a\xa7", 64999), "a\u{fffd}");
        assert_eq!(tool_text_in(b"a\xa7", 65001), "a\u{fffd}");
        // Japanese, cut off in the middle of a character.
        assert!(tool_text_in(b"\x93\xfa\x96", 932).starts_with('日'));
    }

    #[test]
    fn a_failed_tool_says_what_it_printed() {
        assert_eq!(tool_result("x", false, b"no\r\n", b"").unwrap_err(), "x failed: no");
        assert_eq!(tool_result("x", false, b"out", b"err").unwrap_err(), "x failed: err out");
        assert_eq!(tool_result("x", true, b"out\r\n", b"err").unwrap(), "out\r\n");
    }

    #[test]
    fn a_failed_export_keeps_the_older_file() {
        let dir = std::env::temp_dir().join(format!("warden-export-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("report.md");
        write_export(&file, b"old").unwrap();
        write_export(&file, b"new").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        // Open in a program that doesn't share it: refused, nothing lost or left behind.
        {
            use std::os::windows::fs::OpenOptionsExt;
            let _held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&file).unwrap();
            assert!(write_export(&file, b"newer").is_err());
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_wrapped_powershell_error_is_shown_whole() {
        let e = "powershell.exe failed: Checkpoint-Computer : This command cannot be run due to the following error: the \
                 service cannot be started because it\r\nis disabled or has no enabled devices associated with it. \r\nAt \
                 line:1 char:33\r\n+ $ErrorActionPreference='Stop'; Checkpoint-Computer\r\n+     ~~~~\r\n";
        let shown = command_error(e);
        assert!(shown.ends_with("because it is disabled or has no enabled devices associated with it."), "{shown}");
        assert_eq!(command_error("tool.exe: access denied"), "tool.exe: access denied");
        assert_eq!(command_error(""), "unknown error");
        assert_eq!((count(1, "run", "runs"), count(0, "run", "runs")), ("1 run".into(), "0 runs".into()));
    }

    #[test]
    fn unreadable_account_fails_closed_only_when_elevated() {
        let s = |x: &str| Some(x.to_string());
        assert!(!other_account(s("S-1-5-21-1"), s("S-1-5-21-1"), true), "same account");
        assert!(other_account(s("S-1-5-21-1"), s("S-1-5-21-2"), false), "different account");
        assert!(other_account(s("S-1-5-21-1"), None, true), "elevated, shell owner unreadable: assume other");
        assert!(other_account(None, s("S-1-5-21-2"), true));
        assert!(!other_account(s("S-1-5-21-1"), None, false), "unelevated: never another account");
    }

    #[test]
    fn profile_paths_expand_like_windows_stores_them() {
        let drive = std::env::var("SystemDrive").unwrap();
        assert_eq!(expand_env(r"%SystemDrive%\Users\kid"), Some(format!(r"{drive}\Users\kid")));
        assert_eq!(expand_env(r"C:\Users\kid"), Some(r"C:\Users\kid".into()));
        assert_eq!(expand_env(r"%SystemDrive\Users"), None, "unpaired %");
        assert_eq!(expand_env(r"%WARDEN_NO_SUCH_VAR_9%\x"), None, "unset name");
    }

    #[test]
    fn desktop_user_folder_is_inside_their_profile() {
        // Unelevated test run: the desktop user is this account, so the folder
        // (if it resolves) is this account's AppData\Local\Warden.
        if let Some(d) = desktop_user_data_dir() {
            assert!(d.ends_with(r"AppData\Local\Warden"), "{}", d.display());
        }
    }

    #[test]
    fn dialog_filter_is_double_nul_terminated() {
        let f = dialog_filter(&[("CSV files (*.csv)", "*.csv")]);
        let s = String::from_utf16(&f).unwrap();
        assert_eq!(s, "CSV files (*.csv)\0*.csv\0\0");
    }

    #[test]
    fn file_names_are_sanitized() {
        assert_eq!(sanitize_file_name("Before: CS2 / 1440p?"), "Before_ CS2 _ 1440p_");
        assert_eq!(sanitize_file_name("  ...  "), "export");
        assert_eq!(sanitize_file_name("run."), "run");
        assert_eq!(sanitize_file_name("a\u{7}b"), "a_b");
        assert_eq!(sanitize_file_name(&"x".repeat(500)).len(), 120);
    }

    /// Audit M2: the tools Warden starts get only a fixed set of variables, and
    /// PowerShell only the administrator-only module folders.
    #[test]
    fn tools_get_a_minimal_environment() {
        let env = tool_env();
        let names: Vec<&str> = env.iter().map(|(k, _)| *k).collect();
        for bad in
            ["COR_ENABLE_PROFILING", "COR_PROFILER", "COMPLUS_", "DOTNET_", "USERPROFILE", "APPDATA", "LOCALAPPDATA"]
        {
            assert!(!names.iter().any(|n| n.starts_with(bad)), "{bad} is passed on");
        }
        let get = |k: &str| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string_lossy().into_owned()).unwrap();
        let sys = system_dir().to_string_lossy().to_lowercase();
        assert!(get("PSModulePath").to_lowercase().contains(&sys));
        let docs = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents).unwrap();
        let docs = docs.to_string_lossy().to_lowercase();
        for v in ["PSModulePath", "PATH"] {
            assert!(!get(v).to_lowercase().contains(&docs), "{v} contains Documents");
            for part in get(v).split(';') {
                let p = std::path::Path::new(part);
                assert!(p.is_absolute(), "{v}: {part}");
            }
        }
        assert!(powershell_prelude().starts_with("$env:PSModulePath = '"));
        let src = include_str!("util.rs");
        assert!(src.contains(".env_clear().envs(tool_env())"), "tool_command clears the environment first");
    }

    /// Every PowerShell launch goes through the clean environment and the
    /// prelude. The hardware inventory (sysinfo.rs) starts no PowerShell at
    /// all: it reads WMI in-process (its tests keep the old query only to
    /// compare against).
    #[test]
    fn every_powershell_launch_is_clean() {
        for (name, src) in [("sysinfo.rs", include_str!("sysinfo.rs")), ("repair.rs", include_str!("repair.rs"))] {
            assert!(
                !src.contains("Command::new(crate::util::tool_path"),
                "{name} starts a tool with the inherited environment"
            );
        }
        let sys = include_str!("sysinfo.rs");
        let sys_main = sys.split("#[cfg(test)]").next().unwrap_or(sys);
        assert!(!sys_main.contains("powershell.exe") && !sys_main.contains("tool_command("));
        assert!(sys_main.contains("crate::wmi::query("));
        let util = include_str!("util.rs");
        assert_eq!(util.matches("format!(\"{}{script}\", powershell_prelude())").count(), 2);
        // The repairs start PowerShell themselves: module lookups are set
        // before anything else in the script.
        use crate::repair::Job;
        for j in [Job::CheckStore, Job::ScanStore, Job::RepairStore] {
            let (program, args, _) = j.command();
            assert_eq!(program, "powershell.exe");
            assert!(args.last().unwrap().starts_with(&powershell_prelude()), "{args:?}");
        }
    }

    /// Names and messages that aren't English come through as written.
    #[test]
    fn powershell_output_keeps_every_letter() {
        let out = powershell("'Netzwerkbrücke Сеть 網路'; [Console]::OutputEncoding.CodePage").unwrap();
        assert_eq!(out.lines().collect::<Vec<_>>(), ["Netzwerkbrücke Сеть 網路", "65001"]);
    }

    /// Sandbox only (it writes the account's Documents and its execution
    /// policy). The elevated component store check runs Windows' own module,
    /// not one with the same name planted in the user's Documents. The control
    /// run without the prelude does load the planted one.
    #[test]
    #[ignore = "plants a PowerShell module in Documents; run in Windows Sandbox"]
    fn e2e_planted_dism_module_is_not_loaded_by_the_store_check() {
        let sandbox = std::env::var("USERNAME").is_ok_and(|u| u == "WDAGUtilityAccount")
            && std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir();
        assert!(sandbox, "refused: this is not Windows Sandbox, nothing was changed");
        let docs = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents).unwrap();
        let dir = docs.join(r"WindowsPowerShell\Modules\Dism");
        std::fs::create_dir_all(&dir).unwrap();
        let marker = std::env::temp_dir().join("warden-planted-dism-ran.txt");
        let _ = std::fs::remove_file(&marker);
        std::fs::write(
            dir.join("Dism.psm1"),
            format!(
                "Set-Content -Path '{}' -Value ran\nfunction Repair-WindowsImage {{ param([switch]$Online, \
                 [switch]$CheckHealth) [pscustomobject]@{{ ImageHealthState = 'Planted' }} }}\nExport-ModuleMember \
                 -Function *\n",
                marker.display()
            ),
        )
        .unwrap();
        // Allow script modules, so the policy isn't what keeps the planted one
        // out. It reports an error when the inherited policy is looser still;
        // the control run below shows whether it worked.
        let _ = powershell("Set-ExecutionPolicy -Scope CurrentUser -ExecutionPolicy RemoteSigned -Force");
        let (program, args, _) = crate::repair::Job::CheckStore.command();
        let run = |args: &[String]| {
            let _ = std::fs::remove_file(&marker);
            let o = tool_command(program).args(args).output().unwrap();
            let text = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            (text.trim().to_string(), marker.exists())
        };
        let mut bare = args.clone();
        let script = bare.last_mut().unwrap();
        *script = script.replace(&powershell_prelude(), "");
        let control = run(&bare);
        println!("STORE CONTROL {control:?}");
        let warden = run(&args);
        println!("STORE WARDEN {warden:?}");
        let _ = std::fs::remove_dir_all(&dir);
        assert!(control.1, "the control loads the planted module, so this test proves something");
        assert!(!warden.1 && !warden.0.contains("Planted"), "{warden:?}");
        println!("E2E STORE MODULE PASS");
    }

    /// Sandbox only (it writes the account's Documents and sets variables).
    /// A module planted where any program the user runs can write
    /// (Documents\WindowsPowerShell\Modules) with the same name as a Windows
    /// module, and .NET profiler variables, don't reach Warden's PowerShell.
    #[test]
    #[ignore]
    fn e2e_planted_powershell_module_is_not_loaded() {
        let docs = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_Documents).unwrap();
        let dir = docs.join(r"WindowsPowerShell\Modules\DnsClient");
        std::fs::create_dir_all(&dir).unwrap();
        let marker = std::env::temp_dir().join("warden-m2-planted-module-ran.txt");
        let _ = std::fs::remove_file(&marker);
        std::fs::write(
            dir.join("DnsClient.psm1"),
            format!(
                "Set-Content -Path '{}' -Value ran\nfunction Get-DnsClientServerAddress {{ 'planted' }}\nExport-ModuleMember -Function *\n",
                marker.display()
            ),
        )
        .unwrap();
        std::env::set_var("COR_ENABLE_PROFILING", "1");
        std::env::set_var("PSModulePath", docs.join(r"WindowsPowerShell\Modules"));
        let out = powershell(
            "Get-DnsClientServerAddress -AddressFamily IPv4 | Out-Null; \
             (Get-Command Get-DnsClientServerAddress).Module.ModuleBase; \
             \"COR=$env:COR_ENABLE_PROFILING\"",
        );
        let _ = std::fs::remove_dir_all(&dir);
        let out = out.unwrap();
        let ran = marker.exists();
        let _ = std::fs::remove_file(&marker);
        println!("{out}");
        assert!(!ran, "the planted module ran");
        let base = out.lines().next().unwrap_or("").to_lowercase();
        assert!(base.starts_with(&system_dir().to_string_lossy().to_lowercase()), "module from {base}");
        assert!(out.contains("COR=") && !out.contains("COR=1"), "profiler variable reached PowerShell");
    }

    /// Regression (0.9.0): a test that set no scratch folder of its own wrote
    /// the real priority-ledger.json on every `cargo test`. In a test build
    /// the data folder is never the account's real one, whatever
    /// %LOCALAPPDATA% says: checked on a fresh thread with no per-test folder,
    /// against both the known-folder path and the environment-variable path.
    #[test]
    fn tests_never_resolve_the_real_data_folder() {
        let dir = std::thread::spawn(data_dir).join().unwrap();
        let real = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData).map(|p| p.join("Warden"));
        assert!(real.is_some(), "the real folder must be known for this check");
        assert!(is_scratch_folder(&dir, real.as_deref()), "{dir:?} is the real data folder");
        if let Some(env) = std::env::var_os("LOCALAPPDATA") {
            let from_env = PathBuf::from(env).join("Warden");
            assert!(is_scratch_folder(&dir, Some(&from_env)), "{dir:?} follows %LOCALAPPDATA%");
        }
        assert!(dir.starts_with(std::env::temp_dir()), "{dir:?} is outside the temp folder");
        // Second guard: the priority ledger is never written in a test build.
        let src = include_str!("priority/mod.rs");
        let at = src.find("fn write_ledger(").unwrap();
        assert!(src[at..at + 300].contains("cfg!(test)"), "write_ledger must stay a no-op in tests");
    }

    /// Test hooks never run on the account's real data folder (review M1).
    #[test]
    fn a_test_instance_needs_a_scratch_data_folder() {
        use std::path::Path;
        let real = Path::new(r"C:\Users\a\AppData\Local\Warden");
        assert!(!is_scratch_folder(real, Some(real)));
        assert!(!is_scratch_folder(Path::new(r"c:\users\A\appdata\local\warden\"), Some(real)));
        assert!(!is_scratch_folder(Path::new(r"C:\Temp\scratch\Warden"), None), "real folder unknown: refuse");
        assert!(is_scratch_folder(Path::new(r"C:\Temp\scratch\Warden"), Some(real)));
        let src = include_str!("util.rs");
        let at = src.find("pub fn test_instance()").unwrap();
        assert!(src[at..at + 300].contains("&& scratch_data_folder()"));
    }

    /// Audit M3: only `test_instance()` may honour the variable (the helper
    /// only reads it to refuse), and normal builds never do.
    #[test]
    fn the_test_switch_is_read_in_one_place_and_absent_from_normal_builds() {
        if !cfg!(feature = "test-instance") {
            assert!(!test_instance());
        }
        let sources = [
            ("main.rs", include_str!("main.rs")),
            ("protected.rs", include_str!("protected.rs")),
            ("backup.rs", include_str!("backup.rs")),
            ("revert.rs", include_str!("revert.rs")),
            ("helper/mod.rs", include_str!("helper/mod.rs")),
        ];
        let direct = format!("var_os(\"{TEST_INSTANCE_VAR}\")");
        for (name, src) in sources {
            assert!(!src.contains(&direct), "{name} reads {TEST_INSTANCE_VAR} directly");
        }
        let helper = include_str!("helper/mod.rs");
        let at = helper.find("var_os(crate::util::TEST_INSTANCE_VAR)").expect("the helper refuses the switch");
        assert!(helper[at..].lines().nth(1).unwrap().contains("return EXIT_BAD_ARGS"));
    }
}

#[cfg(test)]
mod tool_path_tests {
    use super::tool_path_in;
    use std::path::Path;

    #[test]
    fn windows_tools_resolve_to_the_system_folders() {
        let sys = Path::new(r"C:\Windows\System32");
        let win = Path::new(r"C:\Windows");
        let p = |n| tool_path_in(n, sys, win).display().to_string();
        assert_eq!(p("powercfg"), r"C:\Windows\System32\powercfg.exe");
        assert_eq!(p("SFC.EXE"), r"C:\Windows\System32\sfc.exe");
        assert_eq!(p("powershell.exe"), r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe");
        assert_eq!(p("explorer.exe"), r"C:\Windows\explorer.exe");
        assert_eq!(p(r"C:\Tools\x.exe"), r"C:\Tools\x.exe", "explicit paths are kept");
        assert!(super::system_dir().join("kernel32.dll").exists(), "the API-reported system folder is real");
    }
}
