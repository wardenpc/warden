//! Every change that may need administrator rights goes through here (A2).
//!
//! - Already elevated (the installer's and uninstaller's options, or Warden
//!   started as administrator), or a per-user change: the backend runs in
//!   this process, exactly as before.
//! - Otherwise the change is one request to the administrator helper
//!   ([`crate::helper`]), which Windows starts after its usual prompt. The
//!   History records it made are written here, in this account.
//!
//! The window never needs to restart as administrator.

use crate::helper::{self, HistoryEvent, Request};
use crate::history;
use crate::priority::GamePriority;
use crate::repair::{Finished, Job};

/// What the window says about administrator permission.
pub const ASKS_ONCE: &str = "Changes that affect the whole PC need administrator permission: Windows asks the first \
                             time, and Warden keeps it until it closes or has been idle for 5 minutes.";

/// Hover text for an action that needs administrator permission.
pub const ASKS_HOVER: &str = "Needs administrator permission: Windows asks when you make the change";

/// Run in this process? (Elevated, or inside the helper itself.)
fn here() -> bool {
    crate::util::is_admin() || helper::sealed()
}

#[cfg(not(test))]
fn send(req: Request) -> Result<helper::Reply, String> {
    helper::client::request(req)
}

/// Tests never start a helper or run a backend from here (backends write the
/// real registry): a request is only recorded.
#[cfg(test)]
fn send(req: Request) -> Result<helper::Reply, String> {
    SENT.with(|s| s.borrow_mut().push(req));
    Err("test: not sent".into())
}

#[cfg(test)]
thread_local! {
    static SENT: std::cell::RefCell<Vec<Request>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Write the helper's History records in this account.
fn replay(events: Vec<HistoryEvent>) {
    for ev in events {
        match ev {
            HistoryEvent::Applied { kind, target_id, name, description, original, new_value, admin, restorable } => {
                history::record_applied(
                    kind,
                    &target_id,
                    &name,
                    &description,
                    &original,
                    &new_value,
                    admin,
                    restorable,
                );
            }
            HistoryEvent::Restore { kind, target_id, result } => history::record_restore(kind, &target_id, &result),
            HistoryEvent::Note { kind, target_id, name, note } => history::record_note(kind, &target_id, &name, &note),
        }
    }
}

fn call(req: Request) -> Result<String, String> {
    let reply = send(req)?;
    replay(reply.history);
    reply.result
}

/// C9: refuse a change that writes per-user settings while Warden runs as
/// another account than the one signed in.
fn other_account_guard(id: &str) -> Result<(), String> {
    if crate::tweaks::touches_user_hive(id) && crate::util::runs_as_other_account() {
        return Err(crate::util::OTHER_ACCOUNT.into());
    }
    Ok(())
}

/// Changes that need a restart are recorded as pending (C11).
pub fn apply_tweak(id: &str) -> Result<(), String> {
    other_account_guard(id)?;
    crate::restart_pending::track(id, || {
        if here() || crate::tweaks::per_user(id) {
            return crate::tweaks::apply(id);
        }
        call(Request::ApplyTweak { id: id.into() }).map(drop)
    })
}

pub fn revert_tweak(id: &str) -> Result<(), String> {
    other_account_guard(id)?;
    crate::restart_pending::track(id, || {
        if here() || crate::tweaks::per_user(id) {
            return crate::tweaks::revert(id);
        }
        call(Request::RevertTweak { id: id.into() }).map(drop)
    })
}

/// Switch DNS to one of Warden's presets (by name; never to addresses).
pub fn set_dns_preset(name: &str) -> Result<(), String> {
    if here() {
        let r = crate::net_dns::resolvers()
            .into_iter()
            .find(|r| r.name == name)
            .ok_or_else(|| format!("'{name}' isn't one of Warden's DNS choices."))?;
        let list = |a: [&str; 2]| a.iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>();
        return crate::net_dns::apply_dns(&list(r.v4), &list(r.v6));
    }
    call(Request::SetDnsPreset { preset: name.into() }).map(drop)
}

pub fn restore_dns() -> Result<(), String> {
    if here() {
        return crate::net_dns::restore_dns();
    }
    call(Request::RestoreDns).map(drop)
}

/// The chosen program's header is checked here (the helper is never given a
/// path); the helper gets only its file name.
pub fn set_game_priority_for_file(path: &std::path::Path, prio: GamePriority) -> Result<(), String> {
    if here() {
        return crate::priority::set_game_priority_for_file(path, prio);
    }
    let exe = crate::priority::check_file(path)?;
    let r = call(Request::SetGamePriority { exe, high: prio == GamePriority::High }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn remove_game_priority(exe: &str) -> Result<(), String> {
    if here() {
        return crate::priority::remove_game_priority(exe);
    }
    let r = call(Request::RemoveGamePriority { exe: exe.into() }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn forget_game_priority(exe: &str, cleanup: bool) -> Result<(), String> {
    if here() {
        return crate::priority::forget_game_priority(exe, cleanup);
    }
    let r = call(Request::ForgetGamePriority { exe: exe.into(), cleanup }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn set_startup(id: &str, enabled: bool) -> Result<(), String> {
    if here() || !crate::startup::is_machine_id(id) {
        return crate::startup::set_enabled(id, enabled);
    }
    call(Request::SetStartup { id: id.into(), enabled }).map(drop)
}

pub fn restore_startup(id: &str) -> Result<(), String> {
    if here() || !crate::startup::is_machine_id(id) {
        return crate::startup::restore_original(id);
    }
    call(Request::RestoreStartup { id: id.into() }).map(drop)
}

/// A Windows check or repair. In the helper, a repair needs a check the
/// helper itself ran; the results are also saved here for the page.
pub fn run_repair(job: Job, now: u64) -> Result<Finished, String> {
    if here() {
        // Only checks this process ran itself unlock a repair: the saved
        // results file is in the user's folder, where any program can edit it.
        static OWN_CHECKS: std::sync::Mutex<Option<crate::repair::Saved>> = std::sync::Mutex::new(None);
        let approval = job.changes_windows().then(|| crate::repair::Approval::confirmed_by_user(job));
        let mut own = OWN_CHECKS.lock().unwrap_or_else(|e| e.into_inner());
        let saved = own.get_or_insert_with(crate::repair::Saved::default);
        return crate::repair::run(&mut crate::repair::WinRunner, job, approval, true, saved, now);
    }
    let reply = send(Request::Repair { job })?;
    replay(reply.history);
    if let Some((_, saved)) = &reply.repair {
        let _ = saved.save_for_page();
    }
    match (reply.result, reply.repair) {
        (Ok(_), Some((Some(f), _))) => Ok(f),
        (Err(e), _) => Err(e),
        (Ok(_), _) => Err("The administrator helper didn't report a result.".into()),
    }
}

pub fn create_restore_point(description: &str) -> Result<String, String> {
    if here() {
        return crate::preflight::create_restore_point(description);
    }
    call(Request::CreateRestorePoint { description: description.into() })
}

/// One restore of the clean migration from Warden versions before 0.7.0.
/// Per-user ones run here, in the window's own account; machine-wide ones
/// are one request each to the helper, which checks them again.
/// `Err`: the helper couldn't be reached or answered unreadably (for example
/// the user declined Windows' prompt), so nothing was done.
pub fn legacy_restore(op: crate::legacy::LegacyOp) -> Result<crate::legacy::Outcome, String> {
    use crate::legacy::Outcome;
    if op.per_user() {
        if crate::util::runs_as_other_account() {
            return Ok(Outcome::Failed(crate::util::OTHER_ACCOUNT.into()));
        }
        return Ok(crate::legacy::exec(&op));
    }
    if here() {
        return Ok(crate::legacy::exec(&op));
    }
    let json = call(Request::LegacyRestore { op })?;
    serde_json::from_str(&json).map_err(|_| "The administrator helper sent an unreadable answer.".to_string())
}

/// True while an administrator helper is running for this window.
pub fn helper_active() -> bool {
    !here() && helper::client::active()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sent() -> Vec<Request> {
        SENT.with(|s| std::mem::take(&mut *s.borrow_mut()))
    }

    /// C9 for real, in Windows Sandbox: run once as the signed-in account
    /// (WARDEN_E2E_OTHER=0) and once as a second administrator started with
    /// its credentials (WARDEN_E2E_OTHER=1). Per-user changes are refused only
    /// in the second case; machine-wide ones are never refused for this.
    #[test]
    #[ignore = "needs a second account; run in Windows Sandbox"]
    fn e2e_other_account_refuses_per_user_changes() {
        let other = std::env::var("WARDEN_E2E_OTHER").expect("set WARDEN_E2E_OTHER") == "1";
        assert_eq!(crate::util::runs_as_other_account(), other, "detected as expected");
        let r = other_account_guard("game_mode");
        assert_eq!(r.is_err(), other, "{r:?}");
        assert!(other_account_guard("hags").is_ok(), "HKLM changes are not about the account");
        let s = crate::startup::require_rights_for_test("RunUser|X");
        assert_eq!(s.is_err(), other, "{s:?}");
    }

    #[test]
    fn routing_per_user_stays_machine_wide_goes_to_the_helper() {
        assert!(crate::tweaks::per_user("game_mode") && crate::tweaks::per_user("game_dvr_off"));
        assert!(crate::tweaks::per_user("gpu_pref:C:\\Games\\x.exe"));
        for id in
            ["hags", "network_throttling", "nagle_off", "power_plan", "fix_cpu_boost", "fix_pagefile", "mmcss_games"]
        {
            assert!(!crate::tweaks::per_user(id), "{id}");
        }
        assert!(crate::startup::is_machine_id("RunMachine|x") && crate::startup::is_machine_id("FolderCommon|x"));
        assert!(!crate::startup::is_machine_id("RunUser|x") && !crate::startup::is_machine_id("FolderUser|x"));
        assert!(!crate::startup::is_machine_id("bogus"));
    }

    /// Unelevated, machine-wide changes become exactly one request each and
    /// nothing runs in this process.
    #[test]
    fn unelevated_machine_changes_become_requests() {
        if crate::util::is_admin() {
            return;
        }
        // The game priority requests refresh the side copy of the priority
        // records (priority-ledger.json): never in the real data folder.
        let _d = crate::util::scratch_data_dir("elevated-requests");
        sent();
        assert!(apply_tweak("hags").is_err());
        assert!(revert_tweak("hags").is_err());
        assert!(set_dns_preset("Cloudflare").is_err());
        assert!(restore_dns().is_err());
        assert!(set_startup("RunMachine|x", false).is_err());
        assert!(restore_startup("RunMachine|x").is_err());
        assert!(remove_game_priority("game.exe").is_err());
        assert!(create_restore_point("x").is_err());
        assert!(run_repair(Job::CheckStore, 0).is_err());
        assert_eq!(
            sent(),
            vec![
                Request::ApplyTweak { id: "hags".into() },
                Request::RevertTweak { id: "hags".into() },
                Request::SetDnsPreset { preset: "Cloudflare".into() },
                Request::RestoreDns,
                Request::SetStartup { id: "RunMachine|x".into(), enabled: false },
                Request::RestoreStartup { id: "RunMachine|x".into() },
                Request::RemoveGamePriority { exe: "game.exe".into() },
                Request::CreateRestorePoint { description: "x".into() },
                Request::Repair { job: Job::CheckStore },
            ]
        );
        // The clean migration: machine-wide restores are requests too; a
        // per-user one never is.
        let dns = crate::legacy::LegacyOp::DnsToAutomatic { guid: "{00000000-0000-0000-0000-0000000000AB}".into() };
        assert!(legacy_restore(dns.clone()).is_err(), "not run here");
        assert_eq!(sent(), vec![Request::LegacyRestore { op: dns }]);
    }

    #[test]
    fn history_from_the_helper_is_written_in_this_account() {
        let _d = crate::util::scratch_data_dir("elevated-replay");
        replay(vec![
            HistoryEvent::Applied {
                kind: history::ChangeKind::Tweak,
                target_id: "hags".into(),
                name: "HAGS".into(),
                description: "d".into(),
                original: "1".into(),
                new_value: "2".into(),
                admin: true,
                restorable: true,
            },
            HistoryEvent::Restore { kind: history::ChangeKind::Tweak, target_id: "hags".into(), result: Ok(()) },
        ]);
        let text = std::fs::read_to_string(crate::util::data_dir().join("history.json")).unwrap();
        assert!(text.contains("hags") && text.contains("Restored"), "{text}");
    }
}
