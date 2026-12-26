//! The helper's request checks. Every refusal here happens before any backend
//! runs, so these tests never change the PC. Backend behaviour (backups,
//! validation, History) has its own tests; Windows Sandbox runs the real thing.

use super::*;
use crate::repair::{Output, Runner, StoreHealth};
use std::time::Duration;

/// Run `f` sealed, as inside the helper.
pub(crate) fn with_sealed<T>(f: impl FnOnce() -> T) -> T {
    seal(true);
    let r = f();
    seal(false);
    r
}

/// A runner that must never be called.
struct NoRun;
impl Runner for NoRun {
    fn run(&mut self, program: &str, _: &[String], _: Duration) -> Result<Output, String> {
        panic!("no program may run here ({program})");
    }
}

/// Answers the component store check with a fixed state; records calls.
struct Store(&'static str, Vec<String>);
impl Runner for Store {
    fn run(&mut self, _: &str, args: &[String], _: Duration) -> Result<Output, String> {
        self.1.push(args.join(" "));
        Ok(Output { code: Some(0), text: self.0.into() })
    }
}

fn refused(req: Request) -> String {
    with_sealed(|| {
        let r = dispatch(req, &mut State::default(), &mut NoRun);
        assert!(r.history.is_empty());
        r.result.unwrap_err()
    })
}

#[test]
fn tweaks_outside_the_catalogue_or_per_user_are_refused() {
    for id in ["", "made_up", "game_mode", "game_dvr_off", "windowed_opt", "gpu_pref:C:\\x.exe", "hags\u{0}x"] {
        let e = refused(Request::ApplyTweak { id: id.into() });
        assert!(e.contains("doesn't apply") || e.contains("malformed"), "{id}: {e}");
    }
    for id in ["made_up", "game_mode", "gpu_pref:C:\\x.exe"] {
        let e = refused(Request::RevertTweak { id: id.into() });
        assert!(e.contains("doesn't revert"), "{id}: {e}");
    }
    let long = "x".repeat(MAX_FIELD + 1);
    assert!(refused(Request::ApplyTweak { id: long }).contains("malformed"));
    for id in ["windowed_opt", "game_dvr_off"] {
        let e = refused(Request::RevertTweak { id: id.into() });
        assert!(e.contains("doesn't revert"), "{id}: {e}");
    }
}

/// PresentMon staging: malformed paths are refused by the request check, and
/// an unelevated helper (as in these tests) refuses before reading anything.
/// Bad paths, untested builds and changed files are refused by
/// `pmtrust` itself (its own tests and the Sandbox run).
#[test]
fn presentmon_staging_requests_are_checked() {
    for bad in [String::new(), "C:\\x\u{0}.exe".into(), "C:\\x\n.exe".into(), format!("C:\\{}", "x".repeat(1100))] {
        let e = refused(Request::StagePresentMon { source: bad.clone() });
        assert!(e.contains("malformed"), "{bad:?}: {e}");
    }
    if !crate::util::is_admin() {
        let e = refused(Request::StagePresentMon { source: r"C:\x\PresentMon-2.6.1-x64.exe".into() });
        assert!(e.contains("administrator rights"), "{e}");
    }
}

/// The clean migration's request: per-user values and malformed fields are
/// refused before anything runs; a value outside the catalogue is left alone
/// (answered, never written).
#[test]
fn older_record_restores_are_checked_in_the_helper() {
    use crate::backup::RegValue;
    use crate::legacy::{LegacyOp, Outcome};
    let reg = |root: &str, path: &str, name: &str, original: Option<RegValue>| Request::LegacyRestore {
        op: LegacyOp::Registry { id: "hags".into(), root: root.into(), path: path.into(), name: name.into(), original },
    };
    let gd = r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers";
    let e = refused(reg("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", None));
    assert!(e.contains("per-user"), "{e}");
    let e = refused(reg("HKLM", gd, "HwSchMode\u{0}", None));
    assert!(e.contains("malformed"), "{e}");
    let e = refused(reg("HKLM", gd, "HwSchMode", Some(RegValue::Sz("x".repeat(MAX_FIELD + 1)))));
    assert!(e.contains("malformed"), "{e}");
    let e = refused(Request::LegacyRestore { op: LegacyOp::DnsToAutomatic { guid: String::new() } });
    assert!(e.contains("malformed"), "{e}");
    let e = refused(Request::LegacyRestore {
        op: LegacyOp::GamePriority { exe: "game.exe\u{0}".into(), wrote: Some(3), pending: None },
    });
    assert!(e.contains("malformed"), "{e}");
    // An IFEO value planted under a catalogue id: answered "left", nothing written.
    let ifeo = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\sethc.exe";
    let r = with_sealed(|| {
        dispatch(reg("HKLM", ifeo, "Debugger", Some(RegValue::Sz("x".into()))), &mut State::default(), &mut NoRun)
    });
    let o: Outcome = serde_json::from_str(&r.result.unwrap()).unwrap();
    assert!(matches!(o, Outcome::LeftUnverifiable(_)), "{o:?}");
    assert!(crate::backup::read_value("HKLM", ifeo, "Debugger").unwrap_or(None).is_none());
    // Lists are refused at the door, as for every request.
    let raw = br#"{"v":2,"req":{"LegacyRestore":{"op":{"DnsToAutomatic":{"guid":["a"]}}}}}"#;
    assert!(handle_raw(raw, &mut State::default(), &mut NoRun).result.unwrap_err().contains("malformed"));
}

/// A catalogue service that isn't installed on this PC: refused before any
/// backend runs, with the engine's "isn't installed" reason rather than the
/// generic refusal, and no service key is created (T-06). Uses every such
/// service here (Fax, in Windows Sandbox); the pure decision is covered in
/// `tweaks::tests` for PCs where all are installed.
#[test]
fn a_service_that_isnt_installed_is_refused_with_its_reason() {
    let key = |n: &str| format!(r"SYSTEM\CurrentControlSet\Services\{n}");
    let exists = |n: &str| winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(key(n)).is_ok();
    for item in crate::debloat::CATALOGUE {
        let crate::debloat::Kind::Service { names, .. } = item.kind else { continue };
        if names.iter().any(|n| exists(n)) {
            continue;
        }
        let e = refused(Request::ApplyTweak { id: item.id.into() });
        assert!(e.contains("isn't installed"), "{}: {e}", item.id);
        assert!(names.iter().all(|n| !exists(n)), "{}: a service key was created", item.id);
    }
}

/// Every catalogue tweak is wholly per-user or wholly machine-wide, so the
/// helper's refusal of anything touching HKCU never blocks a machine change,
/// and the window never sends a per-user one (review finding A2-4).
#[test]
fn no_tweak_mixes_this_users_hive_into_a_machine_change() {
    for t in crate::tweaks::all() {
        assert_eq!(
            crate::tweaks::per_user(t.id),
            crate::tweaks::touches_user_hive(t.id),
            "{} mixes per-user and machine-wide values",
            t.id
        );
    }
}

/// The idle exit never fires while a request is running (review finding A2-3).
#[test]
fn idle_exit_waits_for_a_running_request() {
    let now = std::time::Instant::now();
    let long_ago = now - IDLE_EXIT - Duration::from_secs(1);
    assert!(idle_exit_due(&Gate { started: long_ago, last: long_ago, busy: false }));
    assert!(!idle_exit_due(&Gate { started: long_ago, last: long_ago, busy: true }));
    assert!(!idle_exit_due(&Gate { started: now, last: now, busy: false }));
}

/// A helper kept busy with requests still ends after its lifetime, but never
/// in the middle of a request (audit A2-04).
#[test]
fn helper_lifetime_is_limited_even_when_kept_active() {
    let now = std::time::Instant::now();
    let born = now - MAX_LIFETIME - Duration::from_secs(1);
    assert!(idle_exit_due(&Gate { started: born, last: now, busy: false }), "recent request doesn't extend it");
    assert!(!idle_exit_due(&Gate { started: born, last: now, busy: true }), "a running request finishes");
    assert!(too_old(&Gate { started: born, last: now, busy: true }), "and the helper leaves after its answer");
    assert!(MAX_LIFETIME > IDLE_EXIT);
}

/// Sealed, per-user paths lead to the Null device: whatever a stray write
/// does there, nothing can be read back (review finding A2-6).
#[test]
fn sealed_per_user_paths_keep_nothing() {
    with_sealed(|| {
        let dir = crate::util::data_dir();
        assert_eq!(dir, std::path::PathBuf::from(SEALED_DATA_DIR));
        let f = dir.join("history.json");
        let _ = std::fs::write(&f, b"{\"leak\":1}");
        let back = std::fs::read(&f).unwrap_or_default();
        assert!(back.is_empty(), "read back {back:?}");
    });
}

#[test]
fn dns_takes_preset_names_never_addresses() {
    for p in ["1.2.3.4", "203.0.113.66,198.51.100.1", "cloudflare ", "Evil DNS"] {
        assert!(refused(Request::SetDnsPreset { preset: p.into() }).contains("isn't one of"), "{p}");
    }
}

#[test]
fn startup_changes_only_for_all_users_entries() {
    for id in ["RunUser|x", "FolderUser|x", "nonsense"] {
        assert!(refused(Request::SetStartup { id: id.into(), enabled: false }).contains("all users"), "{id}");
        assert!(refused(Request::RestoreStartup { id: id.into() }).contains("all users"), "{id}");
    }
}

#[test]
fn repairs_need_the_helpers_own_check() {
    with_sealed(|| {
        let mut state = State::default();
        // A repair before any check (whatever a file in the user's folder says): refused, nothing runs.
        let r = dispatch(Request::Repair { job: Job::RepairStore }, &mut state, &mut NoRun);
        assert!(r.result.unwrap_err().contains("no check has found"));
        // The helper's own check says Healthy: still refused.
        let mut healthy = Store("Healthy", vec![]);
        let r = dispatch(Request::Repair { job: Job::CheckStore }, &mut state, &mut healthy);
        assert!(r.result.is_ok());
        assert_eq!(r.repair.as_ref().unwrap().0, Some(Finished::Store { state: StoreHealth::Healthy, restart: false }));
        let r = dispatch(Request::Repair { job: Job::RepairStore }, &mut state, &mut NoRun);
        assert!(r.result.is_err());
        // Its own check found it repairable: now allowed, and only that repair.
        let mut rep = Store("Repairable", vec![]);
        dispatch(Request::Repair { job: Job::ScanStore }, &mut state, &mut rep).result.unwrap();
        assert!(dispatch(Request::Repair { job: Job::RepairFiles }, &mut state, &mut NoRun).result.is_err());
        let mut fix = Store("Healthy", vec![]);
        dispatch(Request::Repair { job: Job::RepairStore }, &mut state, &mut fix).result.unwrap();
        assert!(fix.1[0].contains("RestoreHealth"), "{:?}", fix.1);
    });
}

/// The order `repair::check_again` names is one the helper accepts, and the
/// time it gives is the helper's own.
#[test]
fn the_named_check_order_allows_the_file_repair() {
    let text = crate::repair::check_again(Job::RepairFiles);
    assert!(text.contains("Run System file check, then Quick component store check"), "{text}");
    assert!(text.contains("within 5 minutes") && IDLE_EXIT.as_secs() == 300, "{text}");
    assert!(crate::repair::check_again(Job::RepairStore).contains("Run Quick component store check, and"));
    with_sealed(|| {
        let mut state = State::default();
        let mut found = Store("Windows Resource Protection found integrity violations.", vec![]);
        dispatch(Request::Repair { job: Job::VerifyFiles }, &mut state, &mut found).result.unwrap();
        let mut healthy = Store("Healthy", vec![]);
        dispatch(Request::Repair { job: Job::CheckStore }, &mut state, &mut healthy).result.unwrap();
        let mut fixed =
            Store("Windows Resource Protection found corrupt files and successfully repaired them.", vec![]);
        dispatch(Request::Repair { job: Job::RepairFiles }, &mut state, &mut fixed).result.unwrap();
        assert!(fixed.1[0].contains("/scannow"), "{:?}", fixed.1);
    });
}

#[test]
fn malformed_unknown_or_other_version_messages_change_nothing() {
    with_sealed(|| {
        let mut st = State::default();
        for raw in [
            &b""[..],
            b"not json",
            br#"{"v":1,"req":{"RunCommand":{"cmd":"calc"}}}"#,
            br#"{"v":1,"req":{"ApplyTweak":{"id":"hags","path":"HKLM\\x"}}}"#,
            br#"{"v":1,"req":"ApplyTweak"}"#,
            br#"{"v":1,"req":{"SetDnsPreset":{"preset":"Cloudflare"}},"extra":1}"#,
        ] {
            let r = handle_raw(raw, &mut st, &mut NoRun);
            assert!(r.result.unwrap_err().contains("malformed"), "{}", String::from_utf8_lossy(raw));
        }
        let r = handle_raw(&other_protocol_request(), &mut st, &mut NoRun);
        assert!(r.result.unwrap_err().contains("different Warden version"));
    });
}

/// More malformed requests (T-13), each answered "malformed" with nothing
/// run: bytes that aren't UTF-8 or JSON, JSON cut short or followed by more,
/// wrong types, missing or repeated fields, variant names in another case,
/// unknown unit variants, two operations in one, deep nesting, and unknown
/// fields inside a variant and in the envelope (these two fail if
/// `deny_unknown_fields` is removed from [`Request`] or [`Envelope`]: the
/// extra field would be ignored and the request dispatched). Every request
/// here that a broken parser might accept names a tweak outside the
/// catalogue, so a regression only gets a refusal (and a failed assertion),
/// never a change to this PC.
#[test]
fn more_malformed_requests_change_nothing() {
    let deep = format!(r#"{{"v":1,"req":{{"ApplyTweak":{{"id":{}{}}}}}}}"#, "[".repeat(10_000), "]".repeat(10_000));
    let cases: Vec<Vec<u8>> = vec![
        vec![0xff, 0xfe, 0x00],
        b"\x00\x00\x00\x00".to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"}}} trailing"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"}}}{"v":1,"req":{"ApplyTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"req":{"ApplyTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":"1","req":{"ApplyTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":-1,"req":{"ApplyTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":1}"#.to_vec(),
        br#"{"v":1,"req":null}"#.to_vec(),
        br#"{"v":1,"v":1,"req":{"ApplyTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up","id":"made_up2"}}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":7}}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{}}}"#.to_vec(),
        br#"{"v":1,"req":{"applytweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":1,"req":"Shutdown"}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"},"RevertTweak":{"id":"made_up"}}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up","key":"HKLM\\SOFTWARE\\x"}}}"#.to_vec(),
        br#"{"v":1,"req":{"Repair":{"job":"RunAnything"}}}"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"}},"pipe":"\\\\.\\pipe\\other"}"#.to_vec(),
        // Arrays in place of objects (serde would otherwise accept them).
        br#"[1,{"ApplyTweak":{"id":"made_up"}}]"#.to_vec(),
        br#"{"v":1,"req":{"ApplyTweak":["made_up"]}}"#.to_vec(),
        br#"{"v":1,"req":{"SetGamePriority":["game.exe",true]}}"#.to_vec(),
        deep.into_bytes(),
    ];
    with_sealed(|| {
        let mut st = State::default();
        for raw in &cases {
            let r = handle_raw(raw, &mut st, &mut NoRun);
            let shown: String = String::from_utf8_lossy(raw).chars().take(80).collect();
            assert!(r.history.is_empty() && r.repair.is_none(), "{shown}");
            assert!(r.result.unwrap_err().contains("malformed"), "{shown}");
        }
    });
}

/// A pipe for the identity tests, open to this user only.
fn test_pipe() -> (String, pipe::Server) {
    let name = pipe::pipe_name(&pipe::random_token().unwrap()).unwrap();
    let sddl = format!("D:P(A;;GA;;;{})", crate::util::current_user_sid().unwrap());
    let server = pipe::Server::create(&name, &sddl).unwrap();
    (name, server)
}

/// Proves the window's check of who connected (T-05a, `client::accept_helper`):
/// when the process on the other end isn't the helper Windows started, the
/// window refuses the session. Here this process connects while the window
/// expects a different (child) process; without the pid comparison
/// `accept_helper` would return Ok and the window would send requests to an
/// impostor.
#[test]
fn the_window_refuses_a_client_that_is_not_the_helper_it_started() {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE};
    let open = |pid: u32| {
        // SAFETY: plain open of a process this test owns or is.
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!h.is_null(), "open process {pid}");
        pipe::Owned(h)
    };
    let cmd = std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join(r"System32\cmd.exe");
    let mut child = std::process::Command::new(cmd).args(["/c", "exit"]).spawn().unwrap();
    child.wait().unwrap();
    let other = open(child.id()); // still open: `child` holds its handle

    // Connected before accept, so accept returns at once with this process's id.
    let (name, server) = test_pipe();
    let _impostor = pipe::Client::connect(&name).unwrap();
    let r = client::accept_helper(&server, &other, 5000);
    assert!(matches!(&r, Err(e) if e.contains("Something other than")), "{r:?}");

    // Control: the same connection when this process is the one expected.
    let (name, server) = test_pipe();
    let _helper = pipe::Client::connect(&name).unwrap();
    client::accept_helper(&server, &open(std::process::id()), 5000).unwrap();
}

/// Proves the helper's check of who created the pipe (T-05b,
/// `open_window_pipe`): a pipe under the right name made by any process other
/// than the window named on the helper's command line is refused (exit
/// EXIT_NO_WINDOW). Without the server-pid comparison the helper would serve
/// whoever made the pipe.
#[test]
fn the_helper_refuses_a_pipe_not_made_by_its_window() {
    let (name, _server) = test_pipe();
    assert!(open_window_pipe(&name, std::process::id().wrapping_add(4)).is_none(), "made by another process");
    // Control: the same pipe kind, made by the expected process, is accepted.
    let (name, _server) = test_pipe();
    assert!(open_window_pipe(&name, std::process::id()).is_some());
}

#[test]
fn requests_round_trip_as_json() {
    let all = vec![
        Request::ApplyTweak { id: "hags".into() },
        Request::RevertTweak { id: "hags".into() },
        Request::SetDnsPreset { preset: "Cloudflare".into() },
        Request::RestoreDns,
        Request::FlushDnsCache,
        Request::SetGamePriority { exe: "game.exe".into(), high: true },
        Request::RemoveGamePriority { exe: "game.exe".into() },
        Request::ForgetGamePriority { exe: "game.exe".into(), cleanup: false },
        Request::SetStartup { id: "RunMachine|x".into(), enabled: true },
        Request::RestoreStartup { id: "RunMachine|x".into() },
        Request::Repair { job: Job::VerifyFiles },
        Request::CreateRestorePoint { description: "x".into() },
        Request::LegacyRestore {
            op: crate::legacy::LegacyOp::Registry {
                id: "hags".into(),
                root: "HKLM".into(),
                path: "p".into(),
                name: "n".into(),
                original: Some(crate::backup::RegValue::Dword(1)),
            },
        },
        Request::LegacyRestore { op: crate::legacy::LegacyOp::PowerPlan { created: None, previous: Some("x".into()) } },
        Request::LegacyRestore { op: crate::legacy::LegacyOp::DnsToAutomatic { guid: "{x}".into() } },
        Request::StagePresentMon { source: r"C:\Users\x\Downloads\PresentMon-2.6.1-x64.exe".into() },
    ];
    for req in all {
        let json = serde_json::to_vec(&Envelope { v: PROTOCOL, req: req.clone() }).unwrap();
        assert_eq!(serde_json::from_slice::<Envelope>(&json).unwrap().req, req);
    }
}

/// Sealed: per-user paths lead nowhere and the per-user backup file is
/// neither read nor written, even when it holds records.
#[test]
fn sealed_the_helper_never_reads_or_writes_per_user_files() {
    let _d = crate::util::scratch_data_dir("helper-sealed");
    let user_dir = crate::util::data_dir();
    crate::protected::set_test_elevated(Some(true));
    crate::backup::ensure_store().unwrap();
    let planted = r#"{"version":2,"tweaks":{"hags":[{"root":"HKLM","path":"SYSTEM\\CurrentControlSet\\Control\\GraphicsDrivers","name":"HwSchMode","original":{"Dword":3}}]},"extras":{"startup_approved:RunUser|x":"y"}}"#;
    std::fs::write(user_dir.join("backup.json"), planted).unwrap();
    let before = std::fs::read(user_dir.join("backup.json")).unwrap();
    with_sealed(|| {
        assert_eq!(crate::util::data_dir(), std::path::PathBuf::from(SEALED_DATA_DIR));
        let b = crate::backup::Backup::load();
        assert!(!b.has("hags"), "per-user records are not read in the helper");
        assert!(!b.extras.contains_key("startup_approved:RunUser|x"));
        // A machine-wide save works and touches only the store.
        let mut m = b.clone();
        m.extras.insert("power_plan.previous".into(), "x".into());
        m.save_split(&user_dir.join("backup.json"), true).unwrap();
        // A per-user record can't be saved from the helper.
        let mut u = b.clone();
        u.extras.insert("startup_approved:RunUser|y".into(), "z".into());
        assert!(u.save_split(&user_dir.join("backup.json"), true).unwrap_err().contains("helper"));
        // History goes to the reply, not to a file.
        crate::history::record_restore(crate::history::ChangeKind::Tweak, "hags", &Ok(()));
        assert_eq!(take_sink().len(), 1);
    });
    assert_eq!(std::fs::read(user_dir.join("backup.json")).unwrap(), before);
    assert!(!user_dir.join("history.json").exists());
    assert!(crate::backup::Backup::load().extras.contains_key("power_plan.previous"));
    crate::protected::set_test_elevated(None);
}

/// Sealed, a missing store is never set up (that would leave this account's
/// Warden 0.6 records behind, unmoved): machine-wide changes are refused.
#[test]
fn sealed_the_helper_never_sets_up_the_store() {
    let _d = crate::util::scratch_data_dir("helper-sealed-nostore");
    crate::protected::set_test_elevated(Some(true));
    with_sealed(|| {
        assert!(crate::backup::ensure_store().is_err());
        assert!(!crate::protected::store_state().unwrap());
    });
    crate::protected::set_test_elevated(None);
}

// ---------------------------------------------------------------------------
// Windows Sandbox end to end (never run elsewhere: they change HKLM). The
// checks live in `super::e2e`, so a Sandbox-only build of warden.exe can run
// the window side too.
// ---------------------------------------------------------------------------

use super::e2e::other_protocol_request;

/// Window side from the test executable: the installed helper must refuse it.
#[test]
#[ignore]
fn e2e_foreign_window_refused() {
    super::e2e::e2e_foreign_window_refused();
}

/// Kept for runs against a helper built from the same test executable; the
/// Sandbox scripts run it as `warden.exe --e2e-window window-as-standard-user`.
#[test]
#[ignore]
fn e2e_window_as_standard_user() {
    super::e2e::e2e_window_as_standard_user();
}

#[test]
#[ignore]
fn e2e_window_more_operations() {
    super::e2e::e2e_window_more_operations();
}

/// From the test executable with `WARDEN_E2E_EXE` naming the installed
/// warden.exe, the launched helper refuses this window (it isn't warden.exe);
/// the Sandbox scripts run the working case as `warden.exe --e2e-window client-launch`.
#[test]
#[ignore]
fn e2e_client_launch() {
    super::e2e::e2e_client_launch();
}

#[test]
#[ignore]
fn e2e_client_launch_unelevated_fails_cleanly() {
    super::e2e::e2e_client_launch_unelevated_fails_cleanly();
}

#[test]
#[ignore]
fn e2e_refuses_helper_from_unsafe_folder() {
    super::e2e::e2e_refuses_helper_from_unsafe_folder();
}

// ---------------------------------------------------------------------------
// The window's program file (0.8.2)
// ---------------------------------------------------------------------------

fn system32(exe: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("SystemRoot").unwrap()).join("System32").join(exe)
}

/// The comparison behind `open_window_pipe`'s program-file check is by file
/// identity: the same file matches itself (also by another spelling of its
/// path), while another program, a byte-for-byte copy, a missing file and a
/// folder never match.
#[test]
fn the_window_must_run_the_same_program_file() {
    let me = std::env::current_exe().unwrap();
    assert!(same_file(&me, &me));
    let upper = std::path::PathBuf::from(me.to_string_lossy().to_uppercase());
    assert!(same_file(&me, &upper), "same file by another spelling");
    assert!(!same_file(&me, &system32("cmd.exe")), "another program");
    let dir = std::env::temp_dir().join(format!("warden-samefile-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let copy = dir.join("copy.exe");
    std::fs::copy(&me, &copy).unwrap();
    assert!(!same_file(&me, &copy), "a copy is another file");
    assert!(!same_file(&me, &dir.join("missing.exe")), "missing");
    assert!(!same_file(&dir, &dir), "a folder");
    let _ = std::fs::remove_dir_all(&dir);
}

/// End to end without elevation: another program (PowerShell) creates a pipe
/// under a helper name, as a program trying to get the helper's service
/// would, and is named on the command line with its own pid. The pid check
/// passes; the program-file check refuses it.
#[test]
fn the_helper_refuses_a_pipe_made_by_another_program() {
    use std::io::BufRead;
    let token = pipe::random_token().unwrap();
    let name = pipe::pipe_name(&token).unwrap();
    let short = name.trim_start_matches(r"\\.\pipe\").to_string();
    let script = format!(
        "$a = New-Object System.IO.Pipes.NamedPipeServerStream('{short}', 'InOut', 2); \
         $b = New-Object System.IO.Pipes.NamedPipeServerStream('{short}', 'InOut', 2); 'ready'; \
         [Console]::Out.Flush(); Start-Sleep -Seconds 30"
    );
    let mut child = std::process::Command::new(system32(r"WindowsPowerShell\v1.0\powershell.exe"))
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "ready");
    let refused = open_window_pipe(&name, child.id()).is_none();
    // Control, on the second instance: the pid check alone would accept it.
    let probe = pipe::Client::connect(&name).map(|c| c.server_pid());
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(probe, Ok(Ok(child.id())), "the pid check alone would pass");
    assert!(refused, "a pipe made by another program is refused");
}

/// The per-user folder the helper may read before it seals: missing, or a
/// real folder inside the account's profile, passes (whoever owns it: an
/// administrator's process may have made it); a folder outside the profile,
/// a file and a junction don't.
#[test]
fn the_pre_seal_folder_must_be_a_real_folder_in_the_profile() {
    let dir = std::env::temp_dir().join(format!("warden-profile-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let profile = dir.join("Profile");
    let w = profile.join("AppData").join("Local").join("Warden");
    assert!(crate::util::folder_in_profile(&w, &profile), "missing is fine");
    std::fs::create_dir_all(&w).unwrap();
    assert!(crate::util::folder_in_profile(&w, &profile), "a real folder in the profile");
    let elsewhere = dir.join("Elsewhere");
    assert!(!crate::util::folder_in_profile(&w, &elsewhere), "outside the profile");
    let sys = std::path::PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32");
    assert!(!crate::util::folder_in_profile(&sys, &profile), "a system folder");
    let file = profile.join("file");
    std::fs::write(&file, b"x").unwrap();
    assert!(!crate::util::folder_in_profile(&file, &profile), "a file");
    // A junction inside the profile pointing out of it: refused (a link).
    let outside = dir.join("Outside");
    std::fs::create_dir_all(&outside).unwrap();
    let link = profile.join("Link");
    let out = std::process::Command::new(system32("cmd.exe"))
        .args(["/c", "mklink", "/J"])
        .arg(&link)
        .arg(&outside)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(!crate::util::folder_in_profile(&link, &profile), "a junction");
    // A real folder reached through a junction above it is judged by where
    // it really is.
    std::fs::create_dir_all(outside.join("Warden")).unwrap();
    assert!(!crate::util::folder_in_profile(&link.join("Warden"), &profile), "resolved outside the profile");
    // A profile path that is itself a link (a profile moved to another drive,
    // or a short 8.3 name) is resolved too: the real folder still counts.
    let moved = dir.join("MovedProfile");
    let out = std::process::Command::new(system32("cmd.exe"))
        .args(["/c", "mklink", "/J"])
        .arg(&moved)
        .arg(&profile)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(crate::util::folder_in_profile(&w, &moved), "a profile reached through a link");
    let _ = std::fs::remove_dir(&moved);
    let _ = std::fs::remove_dir(&link);
    let _ = std::fs::remove_dir_all(&dir);
}

/// When the folder fails the check the helper uses the sealed location: the
/// one-time migration then finds nothing and finishes without an error (so
/// the protected store is still set up, and nothing is retried).
#[test]
fn a_refused_folder_makes_the_migration_find_nothing() {
    let p = std::path::Path::new(SEALED_DATA_DIR).join("backup.json");
    assert_eq!(crate::legacy::quarantine(&p), Ok(()));
}

/// The test-only features (`e2e-window`, `test-instance`) never reach a
/// release or installer build: the build scripts pass no features and neither
/// is a default feature. `test-instance` turns on staged hardware and
/// test-only helper requests.
#[test]
fn release_builds_never_enable_the_e2e_window() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    if !root.join("Cargo.toml").is_file() {
        return; // the test binary was copied away from the source (Sandbox runs)
    }
    for f in ["installer/build-setup.ps1", "installer/build-installer.ps1"] {
        let s = std::fs::read_to_string(root.join(f)).unwrap();
        for bad in ["--features", "-F ", "--all-features", "e2e-window", "test-instance"] {
            assert!(!s.contains(bad), "{f} enables a feature ({bad})");
        }
    }
    let wf = std::fs::read_to_string(root.join(".github/workflows/build.yml")).unwrap();
    for bad in ["--features", "--all-features", "e2e-window", "test-instance"] {
        assert!(!wf.contains(bad), "build.yml enables a feature ({bad})");
    }
    let cargo = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let default = cargo.lines().find(|l| l.trim_start().starts_with("default")).unwrap_or("");
    for feature in ["e2e-window", "test-instance"] {
        assert!(!default.contains(feature), "default features: {default}");
    }
}

/// Property tests (security review before 1.0): no message the window or a
/// stranger could send makes the helper panic or act, and every request and
/// reply round-trips as JSON.
mod proptests {
    use super::*;
    use proptest::prelude::*;

    /// A request the helper refuses (a tweak outside the catalogue).
    const REFUSED: &[u8] = br#"{"v":1,"req":{"ApplyTweak":{"id":"made_up"}}}"#;

    fn text() -> impl Strategy<Value = String> {
        proptest::string::string_regex("(?s).{0,40}").unwrap()
    }

    fn request() -> impl Strategy<Value = Request> {
        prop_oneof![
            text().prop_map(|id| Request::ApplyTweak { id }),
            text().prop_map(|id| Request::RevertTweak { id }),
            text().prop_map(|preset| Request::SetDnsPreset { preset }),
            Just(Request::RestoreDns),
            Just(Request::FlushDnsCache),
            (text(), any::<bool>()).prop_map(|(exe, high)| Request::SetGamePriority { exe, high }),
            text().prop_map(|exe| Request::RemoveGamePriority { exe }),
            (text(), any::<bool>()).prop_map(|(exe, cleanup)| Request::ForgetGamePriority { exe, cleanup }),
            (text(), any::<bool>()).prop_map(|(id, enabled)| Request::SetStartup { id, enabled }),
            text().prop_map(|id| Request::RestoreStartup { id }),
            prop_oneof![Just(Job::CheckStore), Just(Job::VerifyFiles), Just(Job::RepairFiles)]
                .prop_map(|job| Request::Repair { job }),
            text().prop_map(|description| Request::CreateRestorePoint { description }),
            (text(), text(), any::<Option<u32>>()).prop_map(|(path, name, d)| Request::LegacyRestore {
                op: crate::legacy::LegacyOp::Registry {
                    id: "hags".into(),
                    root: "HKLM".into(),
                    path,
                    name,
                    original: d.map(crate::backup::RegValue::Dword),
                },
            }),
            text().prop_map(|source| Request::StagePresentMon { source }),
        ]
    }

    fn kind() -> impl Strategy<Value = ChangeKind> {
        prop_oneof![
            Just(ChangeKind::Tweak),
            Just(ChangeKind::Dns),
            Just(ChangeKind::GamePriority),
            Just(ChangeKind::Startup)
        ]
    }

    fn event() -> impl Strategy<Value = HistoryEvent> {
        prop_oneof![
            (kind(), text(), text(), text(), any::<(bool, bool)>()).prop_map(
                |(kind, target_id, name, v, (admin, restorable))| {
                    HistoryEvent::Applied {
                        kind,
                        target_id,
                        name,
                        description: v.clone(),
                        original: v.clone(),
                        new_value: v,
                        admin,
                        restorable,
                    }
                }
            ),
            (kind(), text(), proptest::option::of(text())).prop_map(|(kind, target_id, e)| HistoryEvent::Restore {
                kind,
                target_id,
                result: e.map_or(Ok(()), Err),
            }),
            (kind(), text(), text(), text()).prop_map(|(kind, target_id, name, note)| HistoryEvent::Note {
                kind,
                target_id,
                name,
                note
            }),
        ]
    }

    fn answered_without_acting(raw: &[u8]) -> bool {
        with_sealed(|| {
            let r = handle_raw(raw, &mut State::default(), &mut NoRun);
            r.result.is_err() && r.history.is_empty() && r.repair.is_none()
        })
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(256))]

        /// Random bytes are refused with an error and change nothing.
        #[test]
        fn random_bytes_are_refused(raw in proptest::collection::vec(any::<u8>(), 0..512)) {
            prop_assert!(answered_without_acting(&raw));
        }

        /// A refused request cut short anywhere, or with one byte changed,
        /// is still refused and changes nothing.
        #[test]
        fn a_damaged_request_is_refused(at in 0..REFUSED.len(), byte in any::<u8>(), cut in any::<bool>()) {
            let raw = if cut { REFUSED[..at].to_vec() } else {
                let mut r = REFUSED.to_vec();
                r[at] = byte;
                r
            };
            prop_assert!(answered_without_acting(&raw));
        }

        /// The window reads replies leniently: random bytes are an error, never a panic.
        #[test]
        fn random_bytes_are_not_a_reply(raw in proptest::collection::vec(any::<u8>(), 0..512)) {
            prop_assert!(serde_json::from_slice::<Reply>(&raw).is_err());
        }

        #[test]
        fn requests_round_trip(req in request()) {
            let json = serde_json::to_vec(&Envelope { v: PROTOCOL, req: req.clone() }).unwrap();
            prop_assert_eq!(serde_json::from_slice::<Envelope>(&json).unwrap(), Envelope { v: PROTOCOL, req });
        }

        #[test]
        fn replies_round_trip(
            result in proptest::result::maybe_ok(text(), text()),
            history in proptest::collection::vec(event(), 0..4),
        ) {
            let reply = Reply { result, history, repair: None };
            let json = serde_json::to_vec(&reply).unwrap();
            prop_assert_eq!(serde_json::from_slice::<Reply>(&json).unwrap(), reply);
        }
    }
}
