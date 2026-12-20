use super::*;
use crate::bench::presentmon::{set_test_allowlist, Version, CANDIDATE_2_6_1};

fn scratch(tag: &str) -> PathBuf {
    let base = std::env::var_os("WARDEN_PMTRUST_SCRATCH").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("warden-pmtrust-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn os(v: &[&str]) -> Vec<OsString> {
    v.iter().map(OsString::from).collect()
}

fn text(w: &[u16]) -> String {
    String::from_utf16_lossy(&w[..w.len() - 1])
}

// ---------------------------------------------------------------------------
// Access list spec (pure)
// ---------------------------------------------------------------------------

#[test]
fn the_protected_access_lists_are_exactly_these() {
    assert_eq!(sddl(true), "O:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)(A;OICI;0x1200a9;;;AU)");
    assert_eq!(sddl(false), "O:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;0x1200a9;;;BU)(A;;0x1200a9;;;AU)");
    for dir in [true, false] {
        let e = expected(dir);
        assert_eq!(acl_problem(&e, dir), None);
        assert!(!others_can_change(&e), "non-admins get no change right");
        assert!(sd_from_sddl(&sddl(dir)).is_ok(), "Windows accepts the SDDL");
        // Read and execute grants nothing that changes the object.
        assert_eq!(READ_EXECUTE & CHANGE_RIGHTS, 0);
        assert_eq!(FULL & CHANGE_RIGHTS & 0x000F_FFFF, CHANGE_RIGHTS & 0x000F_FFFF);
    }
    // The folder's entries are inherited; the file's are not; the two differ.
    assert_eq!(acl_problem(&expected(true), false), Some("its permissions aren't the ones Warden set".into()));
}

#[test]
fn any_difference_in_the_access_list_is_a_problem() {
    let e = expected(true);
    let with = |f: &dyn Fn(&mut Acl)| {
        let mut a = e.clone();
        f(&mut a);
        a
    };
    let owned_by_users = with(&|a| a.owner = SID_USERS.into());
    assert!(acl_problem(&owned_by_users, true).unwrap().contains("owned by S-1-5-32-545"));
    assert!(acl_problem(&with(&|a| a.protected = false), true).unwrap().contains("inherits"));
    let users_modify = with(&|a| a.aces[2].mask = 0x0013_01BF);
    assert!(acl_problem(&users_modify, true).is_some());
    assert!(others_can_change(&users_modify));
    let extra = with(&|a| a.aces.push(Ace { kind: 0, flags: OICI, mask: READ_EXECUTE, sid: "S-1-1-0".into() }));
    assert!(acl_problem(&extra, true).is_some(), "an extra reader is still not Warden's list");
    let inherited = with(&|a| a.aces[0].flags |= 0x10);
    assert!(acl_problem(&inherited, true).is_some(), "an inherited entry");
    let deny = with(&|a| a.aces.insert(0, Ace { kind: 1, flags: 0, mask: FULL, sid: SID_USERS.into() }));
    assert!(acl_problem(&deny, true).is_some());
    assert!(!others_can_change(&deny), "a deny entry grants nothing");
}

// ---------------------------------------------------------------------------
// Paths and command lines (pure)
// ---------------------------------------------------------------------------

#[test]
fn source_paths_must_be_plain_local_paths() {
    assert_eq!(source_path_problem(Path::new(r"C:\Users\Sam\Downloads\PresentMon-2.6.1-x64.exe")), None);
    assert_eq!(source_path_problem(Path::new(r"D:\pm.exe")), None, "any name: the hash decides");
    for bad in [
        r"\\server\share\PresentMon-2.6.1-x64.exe",
        r"\\?\UNC\server\share\x.exe",
        r"\\?\C:\x\PresentMon-2.6.1-x64.exe",
        r"\\.\pipe\x",
        r"\\.\C:\x.exe",
        r"PresentMon-2.6.1-x64.exe",
        r"C:PresentMon-2.6.1-x64.exe",
        r"\x\PresentMon-2.6.1-x64.exe",
        r"C:\x\..\Windows\System32\cmd.exe",
        r"C:\x\.\y.exe",
        r"C:\",
        // Alternate data streams.
        r"C:\x\PresentMon-2.6.1-x64.exe:hidden",
        r"C:\x\PresentMon-2.6.1-x64.exe::$DATA",
        r"C:\x\a:b\PresentMon-2.6.1-x64.exe",
        // DOS device names, as the file or as a folder.
        r"C:\x\CON",
        r"C:\x\nul.exe",
        r"C:\x\COM1",
        r"C:\x\lpt9.txt",
        r"C:\x\AUX .exe",
        r"C:\x\CONIN$",
        "C:\\x\\COM\u{b9}",
        r"C:\NUL\PresentMon-2.6.1-x64.exe",
    ] {
        assert!(source_path_problem(Path::new(bad)).is_some(), "{bad}");
    }
    assert_eq!(source_path_problem(Path::new(r"C:\x\CONSOLE.exe")), None, "only whole device names");
    assert_eq!(source_path_problem(Path::new(r"C:\x\COM10.exe")), None);
    assert_eq!(source_path_problem(Path::new(r"C:\console\nullable.exe")), None);
}

#[test]
fn dos_device_names() {
    for d in
        ["CON", "con", "PRN", "AUX", "NUL", "nul.txt", "COM0", "COM9", "LPT1", "lpt5.log", "COM\u{b2}", "LPT\u{b3}"]
    {
        assert!(is_dos_device_name(d), "{d}");
    }
    for d in ["CONSOLE", "COM", "COM10", "LPT", "NULL", "AUXILIARY", "x.CON", "PresentMon-x64.exe", ""] {
        assert!(!is_dos_device_name(d), "{d}");
    }
}

#[test]
fn command_lines_quote_like_the_c_runtime() {
    let exe = Path::new(r"C:\Program Files\Warden\presentmon\PresentMon-x64.exe");
    let q = |args: &[&str]| text(&command_line(exe, &os(args)).unwrap());
    let base = r#""C:\Program Files\Warden\presentmon\PresentMon-x64.exe""#;
    assert_eq!(q(&[]), base);
    assert_eq!(q(&["--version"]), format!("{base} --version"));
    assert_eq!(q(&["a b", ""]), format!(r#"{base} "a b" """#));
    assert_eq!(q(&[r#"say "hi""#]), format!(r#"{base} "say \"hi\"""#));
    assert_eq!(q(&[r"C:\out dir\"]), format!(r#"{base} "C:\out dir\\""#));
    assert_eq!(q(&[r"a\\b c"]), format!(r#"{base} "a\\b c""#));
    assert_eq!(q(&[r#"a\"b"#]), format!(r#"{base} "a\\\"b""#));
    assert!(command_line(exe, &[OsString::from("a\0b")]).is_err());
    assert!(command_line(Path::new("C:\\a\"b.exe"), &[]).is_err());
    assert!(command_line(exe, &[OsString::from("x".repeat(40_000))]).is_err());
}

// ---------------------------------------------------------------------------
// Unelevated Windows checks (scratch folders only; nothing is elevated)
// ---------------------------------------------------------------------------

/// The open used for the protected copy (read access, read sharing only).
fn open_like_launch(p: &Path) -> std::io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(p)
}

/// Every way to swap the file at `p` (write, rename, delete, replace by a
/// move, rename its folder). Returns the ones that succeeded.
fn try_swaps(p: &Path, other: &Path) -> Vec<&'static str> {
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_REPLACE_EXISTING};
    let mut done = Vec::new();
    if std::fs::OpenOptions::new().write(true).open(p).is_ok() {
        done.push("open for writing");
    }
    let moved = p.with_extension("moved");
    if std::fs::rename(p, &moved).is_ok() {
        done.push("rename");
        let _ = std::fs::rename(&moved, p);
    }
    let (f, t) = (safe_fs::wide(other), safe_fs::wide(p));
    // SAFETY: NUL-terminated paths.
    if unsafe { MoveFileExW(f.as_ptr(), t.as_ptr(), MOVEFILE_REPLACE_EXISTING) } != 0 {
        done.push("replace by move");
    }
    let dir = p.parent().unwrap();
    let dir_moved = dir.with_extension("moved");
    if std::fs::rename(dir, &dir_moved).is_ok() {
        done.push("rename its folder");
        let _ = std::fs::rename(&dir_moved, dir);
    }
    if std::fs::remove_file(p).is_ok() {
        done.push("delete");
    }
    done
}

/// Fake swap, unelevated: while the copy is held as launch holds it, no
/// write, rename, replace or delete gets through; once released, a swap is
/// possible, and swapped bytes are refused by the fingerprint check.
#[test]
fn a_held_copy_cant_be_swapped_and_swapped_bytes_are_refused() {
    let d = scratch("swap");
    let dir = d.join("presentmon");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(EXE_NAME);
    std::fs::write(&p, b"MZ genuine").unwrap();
    let other = d.join("evil.exe");
    std::fs::write(&other, b"MZ evil").unwrap();

    let held = open_like_launch(&p).unwrap();
    let chain = safe_fs::lock_dir(&dir).unwrap().unwrap();
    assert_eq!(try_swaps(&p, &other), Vec::<&str>::new(), "nothing gets through while held");
    assert_eq!(std::fs::read(&p).unwrap(), b"MZ genuine", "readers still can");
    drop(chain);
    drop(held);

    // Released: a swap succeeds (the protected folder's access list is what
    // stops non-admins then), and the check catches the new bytes.
    std::fs::rename(&other, &p).expect("a swap once released");
    assert_eq!(std::fs::read(&p).unwrap(), b"MZ evil");
    let swapped = crate::ident::Sha256::digest(&std::fs::read(&p).unwrap()).unwrap();
    let intel = presentmon::Signature::Valid { signer: "Intel Corporation".into() };
    let mut list = vec![CANDIDATE_2_6_1];
    assert!(!presentmon::judge_with(&p, &intel, Some(&swapped), &list).usable());
    // Had the swapped bytes been the listed ones, they'd pass: the list is the gate.
    let hex = crate::ident::hex(&swapped);
    let leaked: &'static str = Box::leak(hex.into_boxed_str());
    list.push(TestedBuild { version: Version { major: 9, minor: 9, patch: 9 }, sha256: leaked, ..CANDIDATE_2_6_1 });
    assert!(presentmon::judge_with(&p, &intel, Some(&swapped), &list).usable());
    let _ = std::fs::remove_dir_all(&d);
}

/// Share flags: a process starts from a file held open with read access and
/// read sharing only (the launch combination), and fails to start from one
/// held with no sharing at all, so read-only sharing is the strictest that
/// works. Uses a copy of Windows' hostname.exe in a scratch folder (harmless;
/// never PresentMon, which only ever starts in Windows Sandbox).
#[test]
fn read_only_sharing_is_the_strictest_that_lets_the_process_start() {
    let d = scratch("share");
    let exe = d.join("hostname-copy.exe");
    std::fs::copy(crate::util::tool_path("hostname.exe"), &exe).unwrap();

    let held = open_like_launch(&exe).unwrap();
    let (process, _pid) = spawn_held(&exe, &d, &[]).expect("starts while held with read sharing");
    let l = Launched { process, pid: 0, build: CANDIDATE_2_6_1 };
    assert!(l.wait(30_000).is_some(), "it ran and ended");
    assert!(try_swaps(&exe, &d.join("none.exe")).is_empty());
    drop(held);

    let none = std::fs::OpenOptions::new()
        .access_mode(FILE_GENERIC_READ)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&exe)
        .unwrap();
    let e = spawn_held(&exe, &d, &[]).err().expect("no sharing at all blocks process creation");
    assert!(e.contains("couldn't be started"), "{e}");
    drop(none);
    let _ = std::fs::remove_dir_all(&d);
}

/// Unelevated callers are refused before anything is read or created.
#[test]
fn unelevated_staging_and_launch_are_refused() {
    if crate::util::is_admin() {
        println!("skipped: elevated (run elevated tests only in Windows Sandbox)");
        return;
    }
    assert_eq!(stage(Path::new(r"C:\x\PresentMon-2.6.1-x64.exe")).unwrap_err(), NEEDS_ADMIN);
    assert!(launch_verified(&os(&["--version"])).err().unwrap().contains("administrator"));
}

/// The source checks run before the destination is touched: an unsigned
/// file, an untested Intel file, a folder, a link, a bad path or a missing
/// file are all refused and the destination folder is never created.
#[test]
fn bad_sources_are_refused_before_anything_is_created() {
    let d = scratch("src");
    let dest = d.join("pf").join("Warden").join("presentmon");
    set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
    let list = presentmon::allowlist();

    let unsigned = d.join("PresentMon-2.6.1-x64.exe");
    std::fs::write(&unsigned, b"MZ not intel").unwrap();
    let e = stage_into(&unsigned, &dest, &list).unwrap_err();
    assert!(e == SOURCE_REFUSED, "{e}");

    // A genuinely signed Windows file is signed, but not by Intel.
    let signed = d.join("hostname.exe");
    std::fs::copy(crate::util::tool_path("hostname.exe"), &signed).unwrap();
    let e = stage_into(&signed, &dest, &list).unwrap_err();
    assert_eq!(e, SOURCE_REFUSED, "signed by Microsoft, not Intel: generic, no signer name");

    let e = stage_into(&d, &dest, &list).unwrap_err();
    assert!(e == SOURCE_REFUSED, "a folder: {e}");
    let e = stage_into(&d.join("missing.exe"), &dest, &list).unwrap_err();
    assert!(e == SOURCE_REFUSED, "{e}");
    let e = stage_into(Path::new(r"\\server\share\PresentMon-2.6.1-x64.exe"), &dest, &list).unwrap_err();
    assert!(e == SOURCE_REFUSED, "{e}");

    // A hard link (a second name) is refused.
    std::fs::hard_link(&unsigned, d.join("alias.exe")).unwrap();
    assert!(stage_into(&d.join("alias.exe"), &dest, &list).unwrap_err() == SOURCE_REFUSED);

    // A junction above the file is refused (folders on the way must be real).
    let real = d.join("real");
    std::fs::create_dir_all(&real).unwrap();
    std::fs::copy(&unsigned, real.join("PresentMon-2.6.1-x64.exe")).unwrap();
    let j = d.join("j");
    let ok = std::process::Command::new(crate::util::tool_path("cmd.exe"))
        .args(["/C", "mklink", "/J"])
        .arg(&j)
        .arg(&real)
        .output()
        .unwrap();
    assert!(ok.status.success());
    let e = stage_into(&j.join("PresentMon-2.6.1-x64.exe"), &dest, &list).unwrap_err();
    assert!(e == SOURCE_REFUSED, "{e}");
    std::fs::remove_dir(&j).unwrap();

    set_test_allowlist(None);
    assert!(!d.join("pf").exists(), "nothing was created for a refused source");
    let _ = std::fs::remove_dir_all(&d);
}

/// The owner's real Intel file (read-only, never run), from
/// `WARDEN_PRESENTMON_EXE`: with the shipped list it is refused as untested;
/// with the candidate on a test list it passes the source checks (and only a
/// failure to lock Program Files-like folders unelevated stops it later).
#[test]
#[ignore = "needs WARDEN_PRESENTMON_EXE (Intel's PresentMon-2.6.1-x64.exe); read-only"]
fn the_real_file_passes_the_source_checks_only_with_the_candidate_listed() {
    let p = PathBuf::from(std::env::var_os("WARDEN_PRESENTMON_EXE").expect("WARDEN_PRESENTMON_EXE"));
    let e = read_source(&p, &presentmon::allowlist()).unwrap_err();
    assert!(e.contains("hasn't been tested with Warden"), "{e}");
    let (bytes, build) = read_source(&p, &[CANDIDATE_2_6_1]).unwrap();
    assert_eq!(build, CANDIDATE_2_6_1);
    assert!(
        crate::ident::hex(&crate::ident::Sha256::digest(&bytes).unwrap()).eq_ignore_ascii_case(CANDIDATE_2_6_1.sha256)
    );
    // One byte changed in a scratch copy: refused.
    let d = scratch("realtamper");
    let mut b = bytes.clone();
    let at = b.len() / 2;
    b[at] ^= 1;
    let copy = d.join("PresentMon-2.6.1-x64.exe");
    std::fs::write(&copy, &b).unwrap();
    let e = read_source(&copy, &[CANDIDATE_2_6_1]).unwrap_err();
    assert!(e == SOURCE_REFUSED, "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

/// A missing protected copy is reported as missing; nothing is created.
#[test]
fn launch_from_a_missing_copy_is_refused() {
    let d = scratch("missing");
    let dir = d.join("presentmon");
    let e = launch_in(&dir, &os(&["--version"]), &[CANDIDATE_2_6_1], &mut |_| panic!("never reached")).err().unwrap();
    assert!(e.contains("missing"), "{e}");
    assert!(!dir.exists());
    // A folder that isn't protected (an ordinary scratch folder) is refused.
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(EXE_NAME), b"MZ").unwrap();
    let e = launch_in(&dir, &os(&["--version"]), &[CANDIDATE_2_6_1], &mut |_| panic!("never reached")).err().unwrap();
    assert!(e.contains("safety check"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

// ---------------------------------------------------------------------------
// Source guards
// ---------------------------------------------------------------------------

/// Every source file, or None when the test binary runs away from the source
/// tree (Windows Sandbox runs copy only the binary; the normal `cargo test`
/// always has it, and there these guards always run).
fn src_files() -> Option<Vec<(String, String)>> {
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
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    if !manifest.join("Cargo.toml").is_file() {
        return None;
    }
    let root = manifest.join("src");
    let mut files = Vec::new();
    walk(&root, &mut files);
    assert!(files.len() > 50, "the source tree was found");
    Some(
        files
            .into_iter()
            .map(|p| {
                let rel = p.strip_prefix(&root).unwrap().to_string_lossy().replace('\\', "/");
                (rel, std::fs::read_to_string(&p).unwrap().replace("\r\n", "\n"))
            })
            .collect(),
    )
}

/// The part of a file before its inline test module.
fn non_test(src: &str) -> &str {
    src.find("#[cfg(test)]\nmod tests {").map_or(src, |i| &src[..i])
}

fn is_test_file(rel: &str) -> bool {
    rel.ends_with("/tests.rs") || rel.ends_with("_tests.rs") || rel == "tests.rs"
}

/// Files outside `helper/pmtrust*` that may use `std::process::Command`, each
/// with its reason. A new use anywhere else fails [`nothing_else_starts_presentmon`]
/// until it is reviewed and listed here.
const COMMAND_ALLOWED: &[(&str, &str)] = &[
    ("util.rs", "tool_command/run_tool: Windows' own System32 tools by full path"),
    ("priority/probe.rs", "manual elevated priority probe; runs a copy of the test binary"),
    ("probe/diskbench.rs", "tests only: mklink to make a junction"),
    ("probe/folder.rs", "tests only: mklink to make a junction"),
    ("protected/install_dir.rs", "tests only: subst and cmd for the install-folder checks"),
    ("protected/tests.rs", "tests only: icacls, cmd and whoami"),
    ("safe_fs.rs", "tests only: mklink to make junctions"),
    ("helper/tests.rs", "tests only: cmd and PowerShell for pipe and elevation checks"),
    ("ui/pages/diagnostics.rs", "opens a link or folder with explorer.exe"),
    ("ui/pages/history.rs", "opens a folder with explorer.exe"),
    ("ui/pages/settings.rs", "opens Warden's data folder with explorer.exe"),
    ("ui/pages/windows.rs", "opens Windows' System Protection settings"),
];

/// Only `launch_verified` (through `launch_in` and `spawn_held`) starts
/// PresentMon: no other file calls the Windows process-creation API; only the
/// files in [`COMMAND_ALLOWED`] use `std::process::Command` (by any name), and
/// none of them, nor any file that starts programs another way (ShellExecute,
/// WinExec, util::run_tool or tool_command), mentions PresentMon outside its
/// tests; and nothing outside `helper/pmtrust*` reaches the protected copy's
/// location, name or the spawn function.
#[test]
fn nothing_else_starts_presentmon() {
    let create_process = concat!("Create", "Process");
    let command = [concat!("Command", "::new"), concat!("process::", "Command"), concat!("Command", " as ")];
    let others = [concat!("Shell", "Execute"), concat!("Win", "Exec("), "run_tool(", "tool_command("];
    let internals =
        [concat!("pmtrust::", "protected_dir"), concat!("pmtrust::", "EXE_NAME"), concat!("spawn", "_held")];
    let mut seen_self = false;
    let mut allowed_seen = std::collections::HashSet::new();
    let Some(files) = src_files() else { return };
    for (rel, src) in files {
        if rel == "helper/pmtrust.rs" {
            seen_self = true;
            let code = non_test(&src);
            assert_eq!(code.matches(&format!("{create_process}W(")).count(), 1, "one call, in spawn_held");
            for s in command.iter().chain(&others) {
                assert!(!code.contains(s), "pmtrust.rs uses {s}");
            }
            let spawn_def = code.find("fn spawn_held(").unwrap();
            assert!(code[spawn_def..].contains(&format!("{create_process}W(")), "the call is in spawn_held");
            assert_eq!(code.matches("spawn_held(").count(), 2, "defined once, called once (launch_in)");
            let launch_in_def = code.find("fn launch_in(").unwrap();
            let call = code.find("spawn_held(&held.path").unwrap();
            assert!(call > launch_in_def && call < spawn_def, "called from launch_in");
            assert_eq!(code.matches("launch_in(").count(), 2, "defined once, called once (launch_verified)");
            continue;
        }
        if rel.starts_with("helper/pmtrust") {
            continue;
        }
        assert!(!src.contains(create_process), "{rel} creates a process directly");
        for s in internals {
            assert!(!src.contains(s), "{rel} uses {s}");
        }
        assert!(!src.contains("launch_verified") && !src.contains("launch_in("), "{rel} calls the launch");
        let uses_command = command.iter().any(|s| src.contains(s));
        if uses_command {
            assert!(
                COMMAND_ALLOWED.iter().any(|(f, _)| *f == rel),
                "{rel} uses std::process::Command but isn't in COMMAND_ALLOWED (review it, then list it with a reason)"
            );
            allowed_seen.insert(rel.clone());
        }
        if is_test_file(&rel) {
            continue;
        }
        let code = non_test(&src);
        if command.iter().chain(&others).any(|s| code.contains(s)) {
            assert!(!code.to_ascii_lowercase().contains("presentmon"), "{rel} starts programs and mentions PresentMon");
        }
    }
    assert!(seen_self);
    for (f, why) in COMMAND_ALLOWED {
        assert!(
            allowed_seen.contains(*f),
            "COMMAND_ALLOWED lists {f} ({why}), which no longer uses Command: remove it"
        );
        assert!(!why.is_empty());
    }
}

/// The anti-cheat boundary: detection, staging and launch never list or open
/// processes or look at other programs' windows. Scans all of `bench/`,
/// `helper/pmtrust*` and the Automatic recording page.
#[test]
fn no_process_listing_or_process_handles() {
    let banned = [
        concat!("CreateToolhelp", "32Snapshot"),
        concat!("Enum", "Processes"),
        concat!("Open", "Process"),
        concat!("Process", "32"),
        concat!("NtQuerySystem", "Information"),
        concat!("NtQueryInformation", "Process"),
        concat!("QueryFullProcess", "ImageName"),
        concat!("Enum", "Windows"),
        concat!("GetWindowThread", "ProcessId"),
        concat!("WTSEnumerate", "Processes"),
        concat!("sysinfo", "::"),
    ];
    let mut checked = 0;
    let Some(files) = src_files() else { return };
    for (rel, src) in files {
        if rel.starts_with("bench/") || rel.starts_with("helper/pmtrust") || rel == "ui/pages/autobench.rs" {
            checked += 1;
            for b in banned {
                assert!(!src.contains(b), "{rel} uses {b}");
            }
        }
    }
    assert!(checked >= 20, "bench/ and pmtrust files were found ({checked})");
}

/// No override: the list can be swapped only by `#[cfg(test)]` code, and the
/// trust code reads no environment variable or setting.
#[test]
fn there_is_no_override() {
    let Some(files) = src_files() else { return };
    let get = |want: &str| files.iter().find(|(r, _)| r == want).map(|(_, s)| s.clone()).unwrap();
    let pm = get("bench/presentmon.rs");
    let pt = get("helper/pmtrust.rs");
    for (name, code) in [("presentmon.rs", non_test(&pm)), ("pmtrust.rs", non_test(&pt))] {
        for bad in ["env::var", "var_os(", "settings::", "test_instance()", "std::env::args"] {
            assert!(!code.contains(bad), "{name} reads {bad}");
        }
    }
    assert!(pm.contains("#[cfg(test)]\npub fn set_test_allowlist"), "the swap is test-only");
    assert!(pm.contains("#[cfg(test)]\nthread_local!"), "its storage is test-only");
    assert!(pm.contains("pub const TESTED_BUILDS: &[TestedBuild] = &[];"), "shipped list empty");
}

// ---------------------------------------------------------------------------
// Windows Sandbox only (administrator; writes Program Files). Run by
// tests/sandbox/pmtrust.ps1 with WARDEN_PMTRUST_SOURCE = a copy of Intel's
// PresentMon-2.6.1-x64.exe. The candidate is put on a test-only list.
// ---------------------------------------------------------------------------

/// Refuse to run anywhere but an elevated Windows Sandbox session.
fn sandbox_only() -> PathBuf {
    let user = std::env::var("USERNAME").unwrap_or_default();
    assert!(
        user == "WDAGUtilityAccount" && Path::new(r"C:\Users\WDAGUtilityAccount").is_dir(),
        "not Windows Sandbox: these tests write Program Files and start PresentMon"
    );
    assert!(crate::util::is_admin(), "needs an elevated Sandbox session");
    set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
    PathBuf::from(std::env::var_os("WARDEN_PMTRUST_SOURCE").expect("WARDEN_PMTRUST_SOURCE"))
}

fn sbx_dir() -> PathBuf {
    protected_dir().unwrap()
}

fn sbx_reset() {
    let d = sbx_dir();
    // A junction is removed itself; a real folder with everything in it.
    if let Ok(m) = std::fs::symlink_metadata(&d) {
        if m.file_type().is_symlink() || (m.file_type().is_dir() && is_reparse(&d)) {
            std::fs::remove_dir(&d).unwrap();
        } else {
            std::fs::remove_dir_all(&d).unwrap();
        }
    }
}

fn is_reparse(p: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    std::fs::symlink_metadata(p).map(|m| m.file_attributes() & REPARSE != 0).unwrap_or(false)
}

fn acl_of(p: &Path, dir: bool) -> Acl {
    let access = READ_CONTROL | FILE_READ_ATTRIBUTES;
    let h =
        safe_fs::open_no_follow(p, access, FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).unwrap().unwrap();
    let a = read_acl(h.0).unwrap();
    println!("PMTRUST acl {} ({}): {a:?}", p.display(), if dir { "folder" } else { "file" });
    a
}

fn cmd(args: &[&str]) -> bool {
    std::process::Command::new(crate::util::tool_path("cmd.exe")).args(["/C"]).args(args).status().unwrap().success()
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_1_staging_creates_the_protected_folder_and_copy() {
    let src = sandbox_only();
    sbx_reset();
    let s = stage(&src).unwrap();
    println!("PMTRUST staged: {}", s.message());
    let dir = sbx_dir();
    assert_eq!(s.path, dir.join(EXE_NAME));
    assert_eq!(s.build, CANDIDATE_2_6_1);
    assert_eq!(acl_problem(&acl_of(&dir, true), true), None);
    assert_eq!(acl_problem(&acl_of(&s.path, false), false), None);
    let names: Vec<String> =
        std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(names, vec![EXE_NAME.to_string()], "only the copy, under the fixed name");
    let copy = crate::ident::Sha256::digest(&std::fs::read(&s.path).unwrap()).unwrap();
    assert!(crate::ident::hex(&copy).eq_ignore_ascii_case(CANDIDATE_2_6_1.sha256));
    // Warden's install-folder check accepts the protected subfolder.
    crate::protected::install_dir::verify(dir.parent().unwrap()).unwrap();
    // Staging again (same file) replaces it cleanly.
    stage(&src).unwrap();
    println!("PMTRUST PASS staging");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_2_an_existing_folder_is_refused_not_repaired() {
    let src = sandbox_only();
    sbx_reset();
    std::fs::create_dir_all(sbx_dir()).unwrap(); // inherits Program Files' list
    std::fs::write(sbx_dir().join("version.dll"), b"planted").unwrap();
    let before = acl_of(&sbx_dir(), true);
    assert!(acl_problem(&before, true).is_some());
    let e = stage(&src).unwrap_err();
    println!("PMTRUST existing folder: {e}");
    assert!(e.contains("already exists") && e.contains("never changes") && e.contains("benchmarking stays off"), "{e}");
    assert_eq!(acl_of(&sbx_dir(), true), before, "its permissions were not changed");
    assert!(sbx_dir().join("version.dll").exists(), "nothing in it was touched");
    assert!(!sbx_dir().join(EXE_NAME).exists(), "no copy written");
    sbx_reset();
    println!("PMTRUST PASS existing folder refused, not repaired");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_3_a_tampered_source_is_refused() {
    let src = sandbox_only();
    stage(&src).unwrap();
    let before = std::fs::read(sbx_dir().join(EXE_NAME)).unwrap();
    let mut bytes = std::fs::read(&src).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 1;
    let t = src.parent().unwrap().join("tampered");
    std::fs::create_dir_all(&t).unwrap();
    let tampered = t.join("PresentMon-2.6.1-x64.exe");
    std::fs::write(&tampered, &bytes).unwrap();
    let e = stage(&tampered).unwrap_err();
    println!("PMTRUST tampered: {e}");
    assert!(e == SOURCE_REFUSED, "{e}");
    assert_eq!(std::fs::read(sbx_dir().join(EXE_NAME)).unwrap(), before, "the copy is untouched");
    println!("PMTRUST PASS tampered source refused");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_4_an_untested_hash_is_refused() {
    let src = sandbox_only();
    sbx_reset();
    let other =
        TestedBuild { sha256: "00112233445566778899AABBCCDDEEFF00112233445566778899AABBCCDDEEFF", ..CANDIDATE_2_6_1 };
    set_test_allowlist(Some(vec![other]));
    let e = stage(&src).unwrap_err();
    println!("PMTRUST untested: {e}");
    assert!(e.contains("hasn't been tested with Warden"), "{e}");
    set_test_allowlist(None); // the shipped (empty) list
    assert!(stage(&src).unwrap_err().contains("hasn't been tested with Warden"));
    assert!(!sbx_dir().exists(), "nothing created");
    // A staged copy is refused at launch once its build is off the list.
    set_test_allowlist(Some(vec![CANDIDATE_2_6_1]));
    stage(&src).unwrap();
    set_test_allowlist(None);
    let e = launch_verified(&os(&["--version"])).err().unwrap();
    assert!(e.contains("changed after Warden checked it"), "{e}");
    println!("PMTRUST PASS untested hash refused");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_5_launch_runs_the_verified_copy() {
    let src = sandbox_only();
    stage(&src).unwrap();
    let l = launch_verified(&os(&["--version"])).unwrap();
    let code = l.wait(60_000);
    println!("PMTRUST launched pid {} build {}, exit {code:?}", l.pid, l.build.version);
    assert!(code.is_some(), "PresentMon --version ended");
    let l = launch_verified(&os(&["--help"])).unwrap();
    println!("PMTRUST launched --help: pid {}, exit {:?}", l.pid, l.wait(60_000));
    println!("PMTRUST PASS launch");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_6_the_copy_cant_be_swapped_while_launch_holds_it() {
    let src = sandbox_only();
    stage(&src).unwrap();
    let other = src.parent().unwrap().join("other.exe");
    std::fs::copy(crate::util::tool_path("hostname.exe"), &other).unwrap();
    let mut swaps = None;
    let l = launch_in(&sbx_dir(), &os(&["--version"]), &presentmon::allowlist(), &mut |p| {
        swaps = Some(try_swaps(p, &other));
    })
    .unwrap();
    let swaps = swaps.unwrap();
    println!("PMTRUST swaps that got through while held (administrator): {swaps:?}");
    assert!(swaps.is_empty(), "{swaps:?}");
    assert!(l.wait(60_000).is_some());
    let after = crate::ident::Sha256::digest(&std::fs::read(sbx_dir().join(EXE_NAME)).unwrap()).unwrap();
    assert!(crate::ident::hex(&after).eq_ignore_ascii_case(CANDIDATE_2_6_1.sha256));
    println!("PMTRUST PASS swap blocked while held");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_7_launch_refuses_after_an_admin_changes_the_copy() {
    use std::io::{Seek, SeekFrom, Write};
    let src = sandbox_only();
    stage(&src).unwrap();
    let p = sbx_dir().join(EXE_NAME);
    let len = std::fs::metadata(&p).unwrap().len();
    {
        let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&p).unwrap();
        f.seek(SeekFrom::Start(len / 2)).unwrap();
        f.write_all(b"\x90").unwrap();
    }
    let e = launch_verified(&os(&["--version"])).err().unwrap();
    println!("PMTRUST changed copy: {e}");
    assert!(e.contains("changed after Warden checked it"), "{e}");
    // A stray file next to the copy is also refused.
    stage(&src).unwrap();
    std::fs::write(sbx_dir().join("version.dll"), b"x").unwrap();
    let e = launch_verified(&os(&["--version"])).err().unwrap();
    assert!(e.contains("also holds version.dll"), "{e}");
    // A loosened file access list is refused.
    stage(&src).unwrap();
    assert!(cmd(&["icacls", p.to_str().unwrap(), "/grant", "*S-1-5-32-545:(M)"]));
    let e = launch_verified(&os(&["--version"])).err().unwrap();
    assert!(e.contains("safety check"), "{e}");
    let e = crate::protected::install_dir::verify(sbx_dir().parent().unwrap()).unwrap_err();
    assert!(e.contains("can change"), "the install-folder check refuses it too: {e}");
    // Staging again restores everything, and launch works again.
    stage(&src).unwrap();
    assert!(launch_verified(&os(&["--version"])).unwrap().wait(60_000).is_some());
    println!("PMTRUST PASS changed copy refused");
}

#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_8_links_and_foreign_owners_are_refused() {
    let src = sandbox_only();
    sbx_reset();
    let base = src.parent().unwrap().to_path_buf();
    // A junction as the presentmon folder.
    let target = base.join("junction-target");
    std::fs::create_dir_all(&target).unwrap();
    assert!(cmd(&["mklink", "/J", sbx_dir().to_str().unwrap(), target.to_str().unwrap()]));
    let e = stage(&src).unwrap_err();
    println!("PMTRUST junction folder: {e}");
    assert!(e.contains("link or junction"), "{e}");
    assert!(launch_verified(&os(&["--version"])).is_err());
    assert_eq!(std::fs::read_dir(&target).unwrap().count(), 0, "nothing written through the junction");
    std::fs::remove_dir(sbx_dir()).unwrap();

    // A junction as the Warden folder above it.
    let warden = sbx_dir().parent().unwrap().to_path_buf();
    let aside = warden.with_file_name("Warden-aside");
    std::fs::rename(&warden, &aside).unwrap();
    let target2 = base.join("junction-target2");
    std::fs::create_dir_all(&target2).unwrap();
    assert!(cmd(&["mklink", "/J", warden.to_str().unwrap(), target2.to_str().unwrap()]));
    let e = stage(&src).unwrap_err();
    println!("PMTRUST junction above: {e}");
    assert!(e.contains("link or junction"), "{e}");
    assert_eq!(std::fs::read_dir(&target2).unwrap().count(), 0);
    std::fs::remove_dir(&warden).unwrap();
    std::fs::rename(&aside, &warden).unwrap();

    // A folder owned by a standard account.
    let user = std::env::var("WARDEN_PMTRUST_USER").expect("WARDEN_PMTRUST_USER");
    std::fs::create_dir_all(sbx_dir()).unwrap();
    assert!(cmd(&["icacls", sbx_dir().to_str().unwrap(), "/setowner", &user]));
    let e = stage(&src).unwrap_err();
    println!("PMTRUST foreign owner: {e}");
    assert!(e.contains("already exists") && e.contains("never changes") && e.contains("benchmarking stays off"), "{e}");
    sbx_reset();
    println!("PMTRUST PASS links and foreign owners refused");
}

/// Leaves a staged copy for the script's standard-user checks and icacls.
#[test]
#[ignore = "Windows Sandbox only"]
fn sbx_9_leave_a_staged_copy() {
    let src = sandbox_only();
    sbx_reset();
    stage(&src).unwrap();
    println!("PMTRUST PASS staged for the standard-user checks");
}
