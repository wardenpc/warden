//! The anti-cheat boundary, checked on every `cargo test`.
//!
//! Warden never touches a game's execution environment: no process listing or inspection, no
//! handles to games, no game memory, no injection, no graphics or input hooks, no kernel drivers,
//! no anti-cheat interaction. Until now that rule was kept by review alone. This test scans every
//! source file (Rust code and the PowerShell embedded in it) and fails when:
//!
//! - a banned API or command appears anywhere, or
//! - a sensitive API that Warden uses for its own windows and processes appears in a new file, or
//!   more often than the uses listed (and justified) below.
//!
//! Adding a new use of a sensitive API therefore needs this file changed in the same commit, with
//! the reason written next to it, so the change is visible in review. Comment lines are skipped,
//! so documentation can still name the APIs it avoids.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Never allowed, anywhere in `src/`. Matched as whole words.
const BANNED: &[(&str, &str)] = &[
    // Game memory and code injection.
    ("ReadProcessMemory", "game memory"),
    ("WriteProcessMemory", "game memory"),
    ("NtReadVirtualMemory", "game memory"),
    ("NtWriteVirtualMemory", "game memory"),
    ("VirtualAllocEx", "injection"),
    ("VirtualProtectEx", "injection"),
    ("VirtualQueryEx", "game memory"),
    ("CreateRemoteThread", "injection"),
    ("CreateRemoteThreadEx", "injection"),
    ("NtCreateThreadEx", "injection"),
    ("QueueUserAPC", "injection"),
    ("DebugActiveProcess", "debugging other processes"),
    ("OpenThread", "handles to other processes' threads"),
    ("DuplicateHandle", "handles to other processes"),
    ("NtOpenProcess", "process handles"),
    // Process listing.
    ("CreateToolhelp32Snapshot", "process listing"),
    ("Process32First", "process listing"),
    ("Process32FirstW", "process listing"),
    ("Process32Next", "process listing"),
    ("Process32NextW", "process listing"),
    ("Module32First", "module listing"),
    ("Module32FirstW", "module listing"),
    ("Module32Next", "module listing"),
    ("Module32NextW", "module listing"),
    ("Thread32First", "thread listing"),
    ("Thread32Next", "thread listing"),
    ("EnumProcesses", "process listing"),
    ("K32EnumProcesses", "process listing"),
    ("EnumProcessModules", "module listing"),
    ("K32EnumProcessModules", "module listing"),
    ("NtQuerySystemInformation", "process listing"),
    ("ZwQuerySystemInformation", "process listing"),
    ("NtQueryInformationProcess", "process inspection"),
    ("WTSEnumerateProcesses", "process listing"),
    ("WTSEnumerateProcessesW", "process listing"),
    ("tasklist", "process listing"),
    ("Get-Process", "process listing"),
    ("taskkill", "ending other processes"),
    ("Stop-Process", "ending other processes"),
    ("Win32_Process", "process listing (WMI)"),
    ("CIM_Process", "process listing (WMI)"),
    ("Win32_SessionProcess", "process listing (WMI)"),
    ("CIM_ProcessExecutable", "process inspection (WMI)"),
    ("Win32_Thread", "thread listing (WMI)"),
    ("CIM_Thread", "thread listing (WMI)"),
    ("Win32_PerfFormattedData_PerfProc_Process", "process listing (WMI performance data)"),
    ("Win32_PerfRawData_PerfProc_Process", "process listing (WMI performance data)"),
    ("Win32_ProcessTrace", "process start and stop events (WMI)"),
    ("Win32_ProcessStartTrace", "process start events (WMI)"),
    ("Win32_ProcessStopTrace", "process stop events (WMI)"),
    ("Win32_ModuleLoadTrace", "module load events (WMI)"),
    ("WTSEnumerateProcessesExW", "process listing"),
    ("EnumProcessModulesEx", "process inspection"),
    ("K32EnumProcessModulesEx", "process inspection"),
    ("WTSEnumerateProcessesA", "process listing"),
    ("WTSEnumerateProcessesExA", "process listing"),
    ("RmGetList", "listing the programs that use a file"),
    ("GetExtendedTcpTable", "listing programs by connection"),
    ("GetExtendedUdpTable", "listing programs by connection"),
    ("wmic process", "process listing"),
    ("gps", "process listing"),
    ("GPU Engine", "per-process performance counters"),
    // Other programs' processes and threads.
    ("GetModuleFileNameExW", "process inspection"),
    ("K32GetModuleFileNameExW", "process inspection"),
    ("GetProcessImageFileNameW", "process inspection"),
    ("K32GetProcessImageFileNameW", "process inspection"),
    ("QueryWorkingSet", "game memory"),
    ("QueryWorkingSetEx", "game memory"),
    ("NtQueryVirtualMemory", "game memory"),
    ("NtMapViewOfSection", "injection"),
    ("RtlCreateUserThread", "injection"),
    ("NtOpenThread", "handles to other processes' threads"),
    ("SuspendThread", "controlling other threads"),
    ("SetThreadContext", "injection"),
    ("NtSuspendProcess", "controlling other processes"),
    ("AttachThreadInput", "another program's input"),
    ("TerminateProcess", "ending other processes"),
    ("SetPriorityClass", "changing a running program"),
    ("SetProcessAffinityMask", "changing a running program"),
    // Drivers and tracing.
    ("StartServiceW", "starting services or drivers"),
    ("New-Service", "installing services or drivers"),
    ("sc.exe create", "installing services or drivers"),
    ("StartTraceW", "event tracing"),
    ("OpenTraceW", "event tracing"),
    ("EnableTraceEx2", "event tracing"),
    // Input and graphics hooks.
    ("SetWindowsHookEx", "input or window hooks"),
    ("SetWindowsHookExW", "input or window hooks"),
    ("SetWinEventHook", "window event hooks"),
    ("RegisterRawInputDevices", "input interception"),
    ("GetAsyncKeyState", "global input reading"),
    ("SendInput", "input injection"),
    ("keybd_event", "input injection"),
    ("mouse_event", "input injection"),
    ("IDXGISwapChain", "graphics API hooks"),
    ("MinHook", "API hooking"),
    ("DetourAttach", "API hooking"),
    // Kernel drivers.
    ("NtLoadDriver", "kernel drivers"),
    ("ZwLoadDriver", "kernel drivers"),
    ("CreateServiceW", "installing services or drivers"),
    ("CreateServiceA", "installing services or drivers"),
];

/// Sensitive APIs Warden uses on its own windows and processes, or on Windows itself (never on a
/// game). Each entry pins the file and the number of lines that mention it.
const ALLOWED: &[(&str, &str, usize, &str)] = &[
    // The admin helper checks that the program on the other end of its pipe is Warden itself.
    ("OpenProcess", "helper/mod.rs", 2, "pipe client is Warden (image path check)"),
    ("QueryFullProcessImageNameW", "helper/mod.rs", 2, "pipe client is Warden (image path check)"),
    // Which account is signed in to this desktop: the owner of the Windows shell (Explorer).
    ("OpenProcess", "util.rs", 2, "read the desktop shell's account (desktop_user_sid)"),
    ("GetWindowThreadProcessId", "util.rs", 2, "the Windows shell window's process"),
    // Single instance: find and bring forward Warden's own window (matched by a window property).
    ("EnumWindows", "main.rs", 2, "find Warden's own window"),
    ("GetWindowThreadProcessId", "main.rs", 2, "Warden's own window"),
    ("GetWindowTextW", "main.rs", 2, "the title of a window that carries Warden's own mark"),
    ("FindWindowW", "main.rs", 2, "Warden's own window, by title"),
    // The tray menu gives focus back to the window that had it. Only the window handle is used.
    ("GetForegroundWindow", "tray.rs", 2, "give focus back after the tray menu"),
    ("GetProcAddress", "priority/arch.rs", 2, "IsWow64Process2 for Warden itself"),
    // Starting a user-installed PresentMon that Warden verified (hidden, test builds only).
    ("CreateProcessW", "helper/pmtrust.rs", 2, "start the verified PresentMon copy"),
    // Security test of the helper's caller check: opens a child process the test itself started.
    ("OpenProcess", "helper/tests.rs", 2, "test-only: the test's own child process"),
];

/// Windows API feature sets that exist only for the banned work above.
const BANNED_FEATURES: &[&str] = &[
    "Win32_System_Diagnostics_ToolHelp",
    "Win32_System_Diagnostics_Debug",
    "Win32_UI_Input_KeyboardAndMouse",
    "Win32_Graphics_Dxgi",
    "Win32_Graphics_Direct3D11",
    "Win32_Graphics_Direct3D12",
];

/// Crates whose purpose is listing or inspecting processes. (Plain Windows binding crates such as
/// `winapi`, pulled in by dependencies, are covered by the source scan above instead.)
const BANNED_CRATES: &[&str] = &["sysinfo", "procfs", "psutil", "heim", "process-memory", "read-process-memory"];

fn src_files() -> Vec<(String, String)> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let top = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = top.join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(files.len() > 50, "the source tree was found");
    // The setup program and the build scripts too.
    let setup = top.join("setup");
    let before = files.len();
    walk(&setup.join("src"), &mut files);
    walk(&setup.join("examples"), &mut files);
    assert!(files.len() > before, "the setup sources were found");
    files.extend([top.join("build.rs"), setup.join("build.rs")].into_iter().filter(|p| p.is_file()));
    files
        .into_iter()
        .map(|p| {
            let rel = p.strip_prefix(&root).or_else(|_| p.strip_prefix(top)).unwrap();
            (rel.to_string_lossy().replace('\\', "/"), std::fs::read_to_string(&p).unwrap())
        })
        .collect()
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// Whether `line` contains `word` with no letter, digit or underscore directly around it
/// (so `Win32_Processor` doesn't count as `Win32_Process`).
fn has_word(line: &str, word: &str) -> bool {
    let mut from = 0;
    while let Some(i) = line[from..].find(word) {
        let start = from + i;
        let end = start + word.len();
        let before = line[..start].chars().next_back();
        let after = line[end..].chars().next();
        if !before.is_some_and(is_word) && !after.is_some_and(is_word) {
            return true;
        }
        from = start + 1;
    }
    false
}

/// Code lines only: `//` comment lines (including doc comments) are skipped.
fn code_lines(src: &str) -> impl Iterator<Item = (usize, &str)> {
    src.lines().enumerate().filter(|(_, l)| !l.trim_start().starts_with("//")).map(|(i, l)| (i + 1, l))
}

#[test]
fn banned_apis_and_commands_never_appear() {
    let mut hits = Vec::new();
    for (rel, src) in src_files() {
        for (n, line) in code_lines(&src) {
            for (word, why) in BANNED {
                // Case-insensitive for PowerShell and command names, exact for API names.
                let found = if word.contains('-') || word.chars().all(|c| c.is_ascii_lowercase()) {
                    has_word(&line.to_ascii_lowercase(), &word.to_ascii_lowercase())
                } else {
                    has_word(line, word)
                };
                if found {
                    hits.push(format!("src/{rel}:{n}: {word} ({why})"));
                }
            }
        }
    }
    assert!(hits.is_empty(), "banned by the anti-cheat boundary:\n{}", hits.join("\n"));
}

#[test]
fn sensitive_apis_only_where_listed() {
    let words: Vec<&str> = {
        let mut w: Vec<&str> = ALLOWED.iter().map(|a| a.0).collect();
        w.sort_unstable();
        w.dedup();
        w
    };
    // (word, file) -> lines that mention it.
    let mut found: BTreeMap<(&str, String), Vec<usize>> = BTreeMap::new();
    for (rel, src) in src_files() {
        for (n, line) in code_lines(&src) {
            for w in &words {
                let hit = if w.contains('-') {
                    has_word(&line.to_ascii_lowercase(), &w.to_ascii_lowercase())
                } else {
                    has_word(line, w)
                };
                if hit {
                    found.entry((w, rel.clone())).or_default().push(n);
                }
            }
        }
    }
    let mut problems = Vec::new();
    for ((word, file), lines) in &found {
        match ALLOWED.iter().find(|a| a.0 == *word && a.1 == file) {
            None => problems.push(format!("src/{file}: {word} on lines {lines:?} is not on the allowed list")),
            Some(a) if lines.len() > a.2 => problems.push(format!(
                "src/{file}: {word} on {} lines {lines:?}, allowed {} ({})",
                lines.len(),
                a.2,
                a.3
            )),
            Some(_) => {}
        }
    }
    // A listed use that disappeared should be removed from the list, so the list stays exact.
    for a in ALLOWED {
        let n = found.get(&(a.0, a.1.to_string())).map_or(0, Vec::len);
        if n < a.2 {
            problems
                .push(format!("src/{}: {} is listed for {} lines but found on {n}; update the list", a.1, a.0, a.2));
        }
    }
    assert!(problems.is_empty(), "anti-cheat boundary:\n{}", problems.join("\n"));
}

#[test]
fn no_banned_windows_features_or_crates() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    for dir in [root.to_path_buf(), root.join("setup")] {
        let toml = std::fs::read_to_string(dir.join("Cargo.toml")).unwrap();
        for f in BANNED_FEATURES {
            assert!(!toml.contains(&format!("\"{f}\"")), "{}: Cargo.toml enables {f}", dir.display());
        }
        let lock = std::fs::read_to_string(dir.join("Cargo.lock")).unwrap();
        for c in BANNED_CRATES {
            assert!(
                !lock.contains(&format!("name = \"{c}\"\n")) && !lock.contains(&format!("name = \"{c}\"\r\n")),
                "{}: Cargo.lock has the {c} crate",
                dir.display()
            );
        }
    }
}

#[test]
fn the_word_matcher() {
    assert!(has_word("use x::{OpenProcess, Y};", "OpenProcess"));
    assert!(!has_word("OpenProcessToken(", "OpenProcess"));
    assert!(!has_word("Get-CimInstance Win32_Processor", "Win32_Process"));
    assert!(has_word("Get-CimInstance Win32_Process -Filter", "Win32_Process"));
    assert!(has_word(&"x = Get-Process -Name".to_ascii_lowercase(), "get-process"));
}
