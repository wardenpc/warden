//! TEST TOOL ONLY (never shipped): stands in for the Inno Setup installer so
//! the setup window's engine can be exercised end to end without UAC or
//! touching the system. Build it, then build the setup with
//! WARDEN_SETUP_PAYLOAD pointing at it (see installer\test-setup-engine.ps1).
//!
//! As the installer (called with /LOG=...): records its command line, waits
//! like a UAC prompt would, writes Inno-style log lines, "installs" by copying
//! itself to <DIR>\warden.exe, and exits with FAKE_INNO_EXIT (default 0).
//! As the installed "warden.exe" (no /LOG): records whether it runs elevated
//! and its working folder, then exits.
//!
//! Writes only inside FAKE_INNO_RECORD (a scratch folder) and the /DIR given.

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

fn elevated() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    // SAFETY: standard token query on our own process; the handle is closed.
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

/// Value of `/NAME="value"` or `/NAME=value` in the raw command line.
fn arg(cmd: &str, name: &str) -> Option<String> {
    let key = format!("/{name}=");
    let start = cmd.find(&key)? + key.len();
    let rest = &cmd[start..];
    Some(if let Some(r) = rest.strip_prefix('"') {
        r[..r.find('"').unwrap_or(r.len())].to_string()
    } else {
        rest.split_whitespace().next().unwrap_or("").to_string()
    })
}

fn main() {
    let record = PathBuf::from(std::env::var("FAKE_INNO_RECORD").expect("FAKE_INNO_RECORD"));
    // The raw command line exactly as Windows passed it.
    let cmd = {
        use windows_sys::Win32::System::Environment::GetCommandLineW;
        // SAFETY: GetCommandLineW returns a NUL-terminated string owned by the process.
        unsafe {
            let p = GetCommandLineW();
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            String::from_utf16_lossy(std::slice::from_raw_parts(p, len))
        }
    };

    let Some(log) = arg(&cmd, "LOG") else {
        // Launched as the installed Warden.
        let cwd = std::env::current_dir().map(|d| d.display().to_string()).unwrap_or_default();
        fs::write(record.join("launched.txt"), format!("elevated={}\ncwd={cwd}\n", elevated())).unwrap();
        return;
    };
    fs::write(record.join("installer-cmdline.txt"), &cmd).unwrap();
    let code: i32 = std::env::var("FAKE_INNO_EXIT").ok().and_then(|v| v.parse().ok()).unwrap_or(0);

    std::thread::sleep(Duration::from_millis(1500)); // "UAC prompt"
    if code == 2 {
        std::process::exit(2); // declined: the elevated copy never starts, no log
    }
    let mut text = String::from("2026-12-12 12:00:00.000   Log opened. (Time zone: UTC)\n");
    text += "2026-12-12 12:00:00.001   Starting the installation process.\n";
    fs::write(&log, &text).unwrap();
    std::thread::sleep(Duration::from_millis(1500)); // "copying files"
    if code != 0 {
        text += "2026-12-12 12:00:01.500   Error: Access is denied. (fake)\n";
        text += "2026-12-12 12:00:01.501   Installation process failed.\n";
        fs::write(&log, &text).unwrap();
        std::process::exit(code);
    }
    if let Some(dir) = arg(&cmd, "DIR") {
        fs::create_dir_all(&dir).unwrap();
        fs::copy(std::env::current_exe().unwrap(), PathBuf::from(&dir).join("warden.exe")).unwrap();
    }
    text += "2026-12-12 12:00:01.600   Installation process succeeded.\n";
    fs::write(&log, &text).unwrap();
    std::thread::sleep(Duration::from_millis(800)); // "finishing"
    text += "2026-12-12 12:00:02.400   Need to restart Windows? No\n";
    fs::write(&log, &text).unwrap();
}
