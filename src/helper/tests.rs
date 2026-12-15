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
        assert!(r.result.unwrap_err().contains("No check has found"));
        // The helper's own check says Healthy: still refused.
        let mut healthy = Store("Healthy", vec![]);
        let r = dispatch(Request::Repair { job: Job::CheckStore }, &mut state, &mut healthy);
        assert!(r.result.is_ok());
        assert_eq!(r.repair.as_ref().unwrap().0, Some(Finished::Store(StoreHealth::Healthy)));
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
// Windows Sandbox end to end (never run elsewhere: they change HKLM)
// ---------------------------------------------------------------------------

/// Records checks and prints them for `tests/sandbox/a2.ps1`.
#[derive(Default)]
struct Log(Vec<String>);
impl Log {
    fn check(&mut self, ok: bool, label: &str, detail: impl std::fmt::Display) {
        let line = format!("E2E {} {label}: {detail}", if ok { "PASS" } else { "FAIL" });
        println!("{line}");
        self.0.push(line);
    }
    fn done(self) {
        assert!(!self.0.iter().any(|l| l.starts_with("E2E FAIL")), "failures above");
    }
}

fn hwsch() -> Option<u32> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers")
        .ok()?
        .get_value::<u32, _>("HwSchMode")
        .ok()
}

fn ask(server: &pipe::Server, raw: &[u8]) -> Result<Reply, String> {
    server.send(raw, std::ptr::null_mut())?;
    let bytes = server.receive(std::ptr::null_mut())?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

fn env_req(req: Request) -> Vec<u8> {
    serde_json::to_vec(&Envelope { v: PROTOCOL, req }).unwrap()
}

/// A well-formed request of the next protocol version (never this one's).
fn other_protocol_request() -> Vec<u8> {
    serde_json::to_vec(&Envelope { v: PROTOCOL + 1, req: Request::RestoreDns }).unwrap()
}

/// The window's side of a session: create the pipe, write its token and this
/// pid to `window.txt` in `WARDEN_E2E_DIR`, wait for the helper the Sandbox
/// script starts elevated (it writes `helper.pid`), and check it is that one.
fn window_session(log: &mut Log) -> pipe::Server {
    let dir = std::path::PathBuf::from(std::env::var("WARDEN_E2E_DIR").expect("WARDEN_E2E_DIR"));
    log.check(!crate::util::is_admin(), "window runs unelevated", crate::util::is_admin());
    let token = pipe::random_token().unwrap();
    let name = pipe::pipe_name(&token).unwrap();
    let server = pipe::Server::create(&name, pipe::PIPE_SDDL).unwrap();
    std::fs::write(dir.join("window.txt"), format!("{token} {}", std::process::id())).unwrap();
    let own = pipe::Client::connect(&name);
    log.check(
        own.is_err(),
        "the window's own (unelevated) account can't connect to its pipe",
        own.err().unwrap_or_default(),
    );
    let pid = server.accept(std::ptr::null_mut(), 180_000);
    log.check(pid.is_ok(), "the elevated helper connected", format!("{pid:?}"));
    let pid = pid.unwrap();
    let mut expected = None;
    for _ in 0..100 {
        if let Ok(s) = std::fs::read_to_string(dir.join("helper.pid")) {
            expected = s.trim().parse::<u32>().ok();
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    log.check(expected == Some(pid), "the client is the helper the script started", format!("{pid} vs {expected:?}"));
    let late = pipe::Client::connect(&name);
    log.check(late.is_err(), "nothing else can connect once the helper has", late.err().unwrap_or_default());
    server
}

/// The window's side, run as a standard (non-admin) account. The Sandbox
/// script starts the real helper elevated, as another account (the
/// administrator), with the token and pid this writes: the case of a
/// standard user typing an administrator's password.
#[test]
#[ignore]
fn e2e_window_as_standard_user() {
    let mut log = Log::default();
    let server = window_session(&mut log);

    let before = hwsch();
    let r = ask(&server, &env_req(Request::ApplyTweak { id: "hags".into() })).unwrap();
    log.check(
        r.result.is_ok() && hwsch() == Some(2),
        "apply hags (HKLM) through the helper",
        format!("{:?} HwSchMode={:?}", r.result, hwsch()),
    );
    let applied = r.history.iter().any(|h| matches!(h, HistoryEvent::Applied { target_id, .. } if target_id == "hags"));
    log.check(applied, "its History record came back to the window", format!("{:?}", r.history));
    let r = ask(&server, &env_req(Request::RevertTweak { id: "hags".into() })).unwrap();
    log.check(
        r.result.is_ok() && hwsch() == before,
        "revert hags from the protected store",
        format!("{:?} HwSchMode={:?} (was {before:?})", r.result, hwsch()),
    );
    let restored = r
        .history
        .iter()
        .any(|h| matches!(h, HistoryEvent::Restore { target_id, result: Ok(()), .. } if target_id == "hags"));
    log.check(restored, "restore record came back", format!("{:?}", r.history));

    // Debloat: a service's start type goes through the same engine.
    let maps = || {
        winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
            .open_subkey(r"SYSTEM\CurrentControlSet\Services\MapsBroker")
            .and_then(|k| k.get_value::<u32, _>("Start"))
            .ok()
    };
    let before_maps = maps();
    let r = ask(&server, &env_req(Request::ApplyTweak { id: "svc_maps".into() })).unwrap();
    log.check(
        r.result.is_ok() && maps() == Some(3),
        "debloat, Maps Manager set to Manual through the helper",
        format!("{:?} Start={:?}", r.result, maps()),
    );
    let r = ask(&server, &env_req(Request::RevertTweak { id: "svc_maps".into() })).unwrap();
    log.check(
        r.result.is_ok() && maps() == before_maps,
        "debloat, Maps Manager restored exactly",
        format!("{:?} Start={:?} (was {before_maps:?})", r.result, maps()),
    );

    let r = ask(&server, &env_req(Request::SetGamePriority { exe: "wardene2e.exe".into(), high: true })).unwrap();
    log.check(r.result.is_ok(), "game priority set through the helper", format!("{:?}", r.result));
    let r = ask(&server, &env_req(Request::RemoveGamePriority { exe: "wardene2e.exe".into() })).unwrap();
    log.check(r.result.is_ok(), "game priority removed", format!("{:?}", r.result));

    let refusals: Vec<(&str, Vec<u8>, &str)> = vec![
        ("per-user tweak", env_req(Request::ApplyTweak { id: "game_mode".into() }), "doesn't apply"),
        (
            "debloat app (removed in the user's account)",
            env_req(Request::ApplyTweak { id: "app_news".into() }),
            "doesn't apply",
        ),
        ("DNS by address", env_req(Request::SetDnsPreset { preset: "203.0.113.66".into() }), "isn't one of"),
        ("unknown operation", br#"{"v":1,"req":{"RunCommand":{"cmd":"calc.exe"}}}"#.to_vec(), "malformed"),
        (
            "registry path smuggled in",
            br#"{"v":1,"req":{"ApplyTweak":{"id":"hags","path":"SOFTWARE\\x"}}}"#.to_vec(),
            "malformed",
        ),
        (
            "repair without the helper's own check",
            env_req(Request::Repair { job: Job::RepairStore }),
            "No check has found",
        ),
        (
            "startup entry of this user",
            env_req(Request::SetStartup { id: "RunUser|x".into(), enabled: false }),
            "all users",
        ),
        (
            "blocked executable",
            env_req(Request::SetGamePriority { exe: "lsass.exe".into(), high: true }),
            "will not change its priority",
        ),
        (
            "path as executable name",
            env_req(Request::SetGamePriority { exe: r"C:\Windows\x.exe".into(), high: true }),
            "Invalid executable name",
        ),
        // Built from PROTOCOL, so a protocol bump can't make it this version's.
        ("other protocol version", other_protocol_request(), "different Warden version"),
    ];
    for (label, raw, needle) in refusals {
        let r = ask(&server, &raw).unwrap();
        let ok = matches!(&r.result, Err(e) if e.contains(needle)) && r.history.is_empty();
        log.check(ok, &format!("refused: {label}"), format!("{:?}", r.result));
    }
    log.check(hwsch() == before, "HKLM unchanged by the refused requests", format!("{:?}", hwsch()));
    // Audit T-07: the refused priority request left no value for lsass.exe.
    let lsass = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\lsass.exe\PerfOptions")
        .and_then(|k| k.get_value::<u32, _>("CpuPriorityClass"))
        .ok();
    log.check(lsass.is_none(), "no priority value written for lsass.exe", format!("{lsass:?}"));

    // An oversized message: the helper stops rather than allocate it.
    let huge = (pipe::MAX_MESSAGE as u32 + 1).to_le_bytes();
    let sent = server.send_raw_for_test(&huge);
    let r = server.receive(std::ptr::null_mut());
    log.check(sent.is_ok() && r.is_err(), "oversized message: the helper ends the session", format!("{r:?}"));
    log.done();
}

fn hklm_dword(path: &str, name: &str) -> Option<u32> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(path).and_then(|k| k.get_value(name)).ok()
}

fn hklm_key_exists(path: &str) -> bool {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(path).is_ok()
}

/// The all-users StartupApproved switch of the Sandbox's throwaway entry.
const E2E_STARTUP: &str = "WardenE2E";
fn machine_startup_switch() -> Option<Vec<u8>> {
    winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run")
        .and_then(|k| k.get_raw_value(E2E_STARTUP))
        .ok()
        .map(|v| v.bytes)
}

fn has_applied(r: &Reply, id: &str) -> bool {
    r.history.iter().any(|h| matches!(h, HistoryEvent::Applied { target_id, .. } if target_id == id))
}

fn has_restore_ok(r: &Reply, id: &str) -> bool {
    r.history.iter().any(|h| matches!(h, HistoryEvent::Restore { target_id, result: Ok(()), .. } if target_id == id))
}

/// Audit T-06: the helper operations `e2e_window_as_standard_user` doesn't
/// cover, each applied through the real helper, the machine state read back,
/// restored, and read back again. Same set-up: run as a standard account by
/// `tests/sandbox/a2.ps1`, which starts the helper elevated as the
/// administrator and first creates the all-users Run value `WardenE2E` (and
/// deletes it afterwards). Covered: the Widgets policy, a second debloat
/// service (wisvc, Disabled), a debloat service that isn't installed, game
/// priority (High, Above normal, Forget refused while in place, Remove, Forget
/// with nothing to forget), an all-users startup entry (disable, enable back,
/// disable, Restore), DNS (preset and Restore, or a clean refusal when the
/// Sandbox has no network) and the read-only component store check.
#[test]
#[ignore]
fn e2e_window_more_operations() {
    let mut log = Log::default();
    let server = window_session(&mut log);
    let req = |r: Request| ask(&server, &env_req(r)).unwrap();

    // Debloat: the Widgets policy in HKLM.
    const DSH: &str = r"SOFTWARE\Policies\Microsoft\Dsh";
    const ANI: &str = "AllowNewsAndInterests";
    let widgets_before = hklm_dword(DSH, ANI);
    let r = req(Request::ApplyTweak { id: "policy_widgets".into() });
    log.check(
        r.result.is_ok() && hklm_dword(DSH, ANI) == Some(0),
        "debloat, Widgets policy set (AllowNewsAndInterests = 0) through the helper",
        format!("{:?} value={:?} (was {widgets_before:?})", r.result, hklm_dword(DSH, ANI)),
    );
    log.check(
        has_applied(&r, "policy_widgets"),
        "debloat, Widgets policy History record came back",
        format!("{:?}", r.history),
    );
    let r = req(Request::RevertTweak { id: "policy_widgets".into() });
    log.check(
        r.result.is_ok() && hklm_dword(DSH, ANI) == widgets_before,
        "debloat, Widgets policy restored exactly",
        format!("{:?} value={:?} (was {widgets_before:?})", r.result, hklm_dword(DSH, ANI)),
    );
    log.check(
        has_restore_ok(&r, "policy_widgets"),
        "debloat, Widgets policy restore record came back",
        format!("{:?}", r.history),
    );

    // Debloat: a service set to Disabled; the delayed-start flag is left alone.
    const WISVC: &str = r"SYSTEM\CurrentControlSet\Services\wisvc";
    let svc = || (hklm_dword(WISVC, "Start"), hklm_dword(WISVC, "DelayedAutostart"));
    let svc_before = svc();
    let r = req(Request::ApplyTweak { id: "svc_insider".into() });
    log.check(
        r.result.is_ok() && svc() == (Some(4), svc_before.1),
        "debloat, Windows Insider Service set to Disabled through the helper",
        format!("{:?} (Start, Delayed)={:?} (was {svc_before:?})", r.result, svc()),
    );
    let r = req(Request::RevertTweak { id: "svc_insider".into() });
    log.check(
        r.result.is_ok() && svc() == svc_before,
        "debloat, Windows Insider Service restored exactly",
        format!("{:?} (Start, Delayed)={:?} (was {svc_before:?})", r.result, svc()),
    );

    // Debloat: a catalogue service that isn't installed is refused, and no
    // service key is created for it. The first catalogue service absent here
    // is used; if every one is installed the check fails rather than being
    // skipped, so the step is always scored.
    const NOT_INSTALLED: &str = "debloat, a service that isn't installed is refused, no key created";
    let svc_key = |name: &str| format!(r"SYSTEM\CurrentControlSet\Services\{name}");
    let absent = crate::debloat::CATALOGUE.iter().find_map(|item| match item.kind {
        crate::debloat::Kind::Service { names, .. } if names.iter().all(|n| !hklm_key_exists(&svc_key(n))) => {
            Some((item.id, names))
        }
        _ => None,
    });
    match absent {
        Some((id, names)) => {
            let r = req(Request::ApplyTweak { id: id.into() });
            log.check(
                matches!(&r.result, Err(e) if e.contains("isn't installed"))
                    && r.history.is_empty()
                    && names.iter().all(|n| !hklm_key_exists(&svc_key(n))),
                NOT_INSTALLED,
                format!("{id}: {:?}", r.result),
            );
        }
        None => log.check(false, NOT_INSTALLED, "every catalogue service is installed here; nothing to test with"),
    }

    // Game priority: the IFEO value itself, both levels, Forget and Remove.
    const EXE: &str = "wardene2e-t06.exe";
    let exe_key = format!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\{EXE}");
    let perf = format!(r"{exe_key}\PerfOptions");
    let prio = || hklm_dword(&perf, "CpuPriorityClass");
    let key_before = hklm_key_exists(&exe_key);
    log.check(
        !key_before && prio().is_none(),
        "priority, no entry for the test program before",
        format!("{:?}", prio()),
    );
    let r = req(Request::SetGamePriority { exe: EXE.into(), high: true });
    log.check(
        r.result.is_ok() && prio() == Some(3),
        "priority, High set through the helper (CpuPriorityClass = 3)",
        format!("{:?} value={:?}", r.result, prio()),
    );
    log.check(has_applied(&r, EXE), "priority, History record came back", format!("{:?}", r.history));
    let r = req(Request::SetGamePriority { exe: EXE.into(), high: false });
    log.check(
        r.result.is_ok() && prio() == Some(6),
        "priority, changed to Above normal (CpuPriorityClass = 6)",
        format!("{:?} value={:?}", r.result, prio()),
    );
    let r = req(Request::ForgetGamePriority { exe: EXE.into(), cleanup: true });
    log.check(
        matches!(&r.result, Err(e) if e.contains("still in place")) && prio() == Some(6),
        "priority, Forget refused while Warden's setting is in place",
        format!("{:?} value={:?}", r.result, prio()),
    );
    let r = req(Request::RemoveGamePriority { exe: EXE.into() });
    log.check(
        r.result.is_ok() && prio().is_none() && !hklm_key_exists(&exe_key),
        "priority, removed, value and the keys Warden created gone",
        format!("{:?} value={:?} key={}", r.result, prio(), hklm_key_exists(&exe_key)),
    );
    log.check(has_restore_ok(&r, EXE), "priority, restore record came back", format!("{:?}", r.history));
    let r = req(Request::ForgetGamePriority { exe: EXE.into(), cleanup: false });
    log.check(
        matches!(&r.result, Err(e) if e.contains("no Warden priority entry")),
        "priority, Forget after Remove finds nothing to forget",
        format!("{:?}", r.result),
    );

    // Startup entry of all users: the StartupApproved switch in HKLM.
    let id = format!("RunMachine|{E2E_STARTUP}");
    let run_there = winreg::RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE)
        .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run")
        .and_then(|k| k.get_value::<String, _>(E2E_STARTUP))
        .is_ok();
    log.check(run_there, "startup, the script's all-users Run entry is there", run_there);
    let switch_before = machine_startup_switch();
    let disabled = |s: &Option<Vec<u8>>| s.as_ref().and_then(|b| b.first()).is_some_and(|b| b % 2 == 1);
    let r = req(Request::SetStartup { id: id.clone(), enabled: false });
    log.check(
        r.result.is_ok() && disabled(&machine_startup_switch()),
        "startup, all-users entry disabled through the helper",
        format!("{:?} switch={:?} (was {switch_before:?})", r.result, machine_startup_switch()),
    );
    log.check(has_applied(&r, &id), "startup, History record came back", format!("{:?}", r.history));
    let r = req(Request::SetStartup { id: id.clone(), enabled: true });
    log.check(
        r.result.is_ok() && machine_startup_switch() == switch_before,
        "startup, enabling it again puts the original switch back exactly",
        format!("{:?} switch={:?} (was {switch_before:?})", r.result, machine_startup_switch()),
    );
    let r = req(Request::SetStartup { id: id.clone(), enabled: false });
    log.check(
        r.result.is_ok() && disabled(&machine_startup_switch()),
        "startup, disabled again",
        format!("{:?} switch={:?}", r.result, machine_startup_switch()),
    );
    let r = req(Request::RestoreStartup { id: id.clone() });
    log.check(
        r.result.is_ok() && machine_startup_switch() == switch_before,
        "startup, Restore puts the original switch back exactly",
        format!("{:?} switch={:?} (was {switch_before:?})", r.result, machine_startup_switch()),
    );
    log.check(has_restore_ok(&r, &id), "startup, restore record came back", format!("{:?}", r.history));

    // DNS: a preset and Restore. The Sandbox may run without a network; then
    // the helper must refuse cleanly and change nothing.
    let dns_before = crate::net_dns::current_dns();
    let r = req(Request::SetDnsPreset { preset: "Cloudflare".into() });
    match &r.result {
        Err(e) if e.contains("No active network adapter") => {
            println!("note: no active network adapter in this Sandbox; DNS change not exercised");
            log.check(
                r.history.is_empty() && crate::net_dns::current_dns() == dns_before,
                "DNS, no network adapter, refused cleanly, nothing changed",
                format!("{e} / DNS {:?}", crate::net_dns::current_dns()),
            );
        }
        _ => {
            let now = crate::net_dns::current_dns();
            log.check(
                r.result.is_ok() && now.iter().any(|s| s == "1.1.1.1"),
                "DNS, Cloudflare set through the helper",
                format!("{:?} DNS {now:?} (was {dns_before:?})", r.result),
            );
            let r = req(Request::RestoreDns);
            let now = crate::net_dns::current_dns();
            log.check(
                r.result.is_ok() && now == dns_before,
                "DNS, restored exactly",
                format!("{:?} DNS {now:?} (was {dns_before:?})", r.result),
            );
        }
    }

    // Repair: the read-only component store check runs in the helper and its
    // result comes back; a repair still needs a finding from a check.
    let r = req(Request::Repair { job: Job::CheckStore });
    log.check(
        r.result.is_ok() && r.repair.as_ref().is_some_and(|(f, _)| f.is_some()),
        "repair, component store check ran in the helper, result came back",
        format!("{:?} repair={}", r.result, r.repair.is_some()),
    );
    log.check(r.history.is_empty(), "repair, a check records no change", format!("{:?}", r.history));
    log.done();
}

/// The real launch path (ShellExecuteEx "runas", pid check, one session for
/// several requests), run by the Sandbox administrator. Sandbox has UAC off,
/// so Windows elevates without a prompt; the prompt itself isn't tested.
#[test]
#[ignore]
fn e2e_client_launch() {
    let mut log = Log::default();
    if std::env::var_os("WARDEN_E2E_UNELEVATED").is_some() {
        log.check(!crate::util::is_admin(), "window runs unelevated (UAC on)", crate::util::is_admin());
    }
    let before = hwsch();
    let r = client::request(Request::ApplyTweak { id: "hags".into() });
    log.check(
        matches!(&r, Ok(x) if x.result.is_ok()) && hwsch() == Some(2),
        "launched helper applied hags",
        format!("{r:?}"),
    );
    log.check(client::active(), "the helper stays for the next request", client::active());
    let r = client::request(Request::RevertTweak { id: "hags".into() });
    log.check(
        matches!(&r, Ok(x) if x.result.is_ok()) && hwsch() == before,
        "same helper reverted it",
        format!("{r:?}"),
    );
    client::end();
    std::thread::sleep(std::time::Duration::from_secs(2));
    log.check(!client::active(), "ending the session ends the helper", client::active());
    log.done();
}

/// Run by a standard account with UAC off: starting the helper fails cleanly
/// (it can't become administrator), never hangs.
#[test]
#[ignore]
fn e2e_client_launch_unelevated_fails_cleanly() {
    let t = std::time::Instant::now();
    let r = client::request(Request::ApplyTweak { id: "hags".into() });
    if std::env::var_os("WARDEN_E2E_EXPECT_CANCEL").is_some() {
        let ok = matches!(&r, Err(e) if e.contains("nothing was changed"));
        println!("E2E {} prompt refused: cancel message shown: {r:?}", if ok { "PASS" } else { "FAIL" });
        assert!(ok);
    }
    println!(
        "E2E {} standard user: launch fails cleanly: {r:?} after {:?}",
        if r.is_err() { "PASS" } else { "FAIL" },
        t.elapsed()
    );
    assert!(r.is_err());
}

/// Run by the Sandbox administrator against an install folder another
/// account can change: the window refuses to start the helper from it (A3).
#[test]
#[ignore]
fn e2e_refuses_helper_from_unsafe_folder() {
    let r = client::request(Request::ApplyTweak { id: "hags".into() });
    let ok = matches!(&r, Err(e) if e.contains("won't ask for administrator permission"));
    println!("E2E {} unsafe folder: helper not started: {r:?}", if ok { "PASS" } else { "FAIL" });
    assert!(ok);
    assert!(!client::active());
}
