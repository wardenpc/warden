//! Windows Sandbox end to end: the window's side of a helper session (never
//! run elsewhere: they change HKLM).
//!
//! The helper only serves a window that runs the same program file as itself
//! (`open_window_pipe`), so the window side of these checks can't run from
//! the unit-test executable against the installed warden.exe. They are
//! compiled into the unit tests (as ignored tests, for the checks that a
//! foreign window is refused) and, only with the `e2e-window` feature, into a
//! Sandbox-only build of warden.exe (`warden.exe --e2e-window <check>`), which
//! the Sandbox scripts install in place of the release warden.exe so that
//! window and helper are the same file. The feature adds nothing to the
//! helper: it only sends requests, as the window does when you click. It is
//! never enabled for release or installer builds (checked by
//! `helper::tests::release_builds_never_enable_the_e2e_window`).

use super::*;
use crate::repair::Job;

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
pub(crate) fn other_protocol_request() -> Vec<u8> {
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
pub fn e2e_window_as_standard_user() {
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
pub fn e2e_window_more_operations() {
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
pub fn e2e_client_launch() {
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
pub fn e2e_client_launch_unelevated_fails_cleanly() {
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
pub fn e2e_refuses_helper_from_unsafe_folder() {
    let r = client::request(Request::ApplyTweak { id: "hags".into() });
    let ok = matches!(&r, Err(e) if e.contains("won't ask for administrator permission"));
    println!("E2E {} unsafe folder: helper not started: {r:?}", if ok { "PASS" } else { "FAIL" });
    assert!(ok);
    assert!(!client::active());
}

/// A window that isn't warden.exe (here: the unit-test executable) is never
/// served by the installed helper: it may open the pipe, then sees that the
/// process that made it runs another program file and exits
/// (`EXIT_NO_WINDOW`; `tests/sandbox/a2.ps1` checks the code) without
/// reading a request. Run as a standard account, like
/// `e2e_window_as_standard_user`.
#[cfg(test)]
pub fn e2e_foreign_window_refused() {
    let mut log = Log::default();
    let dir = std::path::PathBuf::from(std::env::var("WARDEN_E2E_DIR").expect("WARDEN_E2E_DIR"));
    let token = pipe::random_token().unwrap();
    let name = pipe::pipe_name(&token).unwrap();
    let server = pipe::Server::create(&name, pipe::PIPE_SDDL).unwrap();
    std::fs::write(dir.join("window.txt"), format!("{token} {}", std::process::id())).unwrap();
    let before = hwsch();
    // The helper may connect before it checks (it then hangs up), or the
    // wait may time out; either way no request may get an answer.
    let connected = server.accept(std::ptr::null_mut(), 60_000);
    let r = if connected.is_ok() {
        ask(&server, &env_req(Request::ApplyTweak { id: "hags".into() }))
    } else {
        Err("not connected".into())
    };
    log.check(
        r.is_err(),
        "a window that isn't warden.exe gets no answer from the helper",
        format!("{connected:?} / {r:?}"),
    );
    log.check(hwsch() == before, "nothing changed for it", format!("HwSchMode={:?} (was {before:?})", hwsch()));
    log.done();
}

/// `warden.exe --e2e-window <check>` (only in a build with the `e2e-window`
/// feature, only inside Windows Sandbox): runs one of the window-side checks
/// above from warden.exe itself. Exit 0 if every check passed.
#[cfg(feature = "e2e-window")]
pub fn run_cli(args: &[String]) -> i32 {
    // Same guard as the Sandbox scripts: these change HKLM.
    if !std::path::Path::new(r"C:\Users\WDAGUtilityAccount").is_dir() {
        eprintln!("--e2e-window runs only inside Windows Sandbox. Nothing was changed.");
        return 2;
    }
    let check: fn() = match args.get(2).map(String::as_str) {
        Some("window-as-standard-user") => e2e_window_as_standard_user,
        Some("window-more-operations") => e2e_window_more_operations,
        Some("client-launch") => e2e_client_launch,
        Some("client-launch-unelevated-fails-cleanly") => e2e_client_launch_unelevated_fails_cleanly,
        Some("refuses-helper-from-unsafe-folder") => e2e_refuses_helper_from_unsafe_folder,
        _ => {
            eprintln!("--e2e-window: unknown check");
            return 2;
        }
    };
    let ok = std::panic::catch_unwind(check).is_ok();
    println!("E2E RESULT {}", if ok { "ok" } else { "FAILED" });
    if ok {
        0
    } else {
        1
    }
}
