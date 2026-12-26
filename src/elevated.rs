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
use crate::repair::{Finished, Job, Saved};

/// What the window says about administrator permission.
pub const ASKS_ONCE: &str = "Changes that affect the whole PC need administrator permission: Windows asks the first \
                             time, and Warden keeps it until it closes or has been idle for 5 minutes.";

/// Hover text for an action that needs administrator permission.
pub const ASKS_HOVER: &str = "Needs administrator permission: Windows asks when you make the change";

/// Run in this process? (Elevated, or inside the helper itself.)
fn here() -> bool {
    crate::util::is_admin() || helper::sealed()
}

/// A machine-wide change in this process, elevated: one at a time with
/// another account's Warden (the helper's own requests already hold the lock).
fn alone<T>(change: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let _lock = if helper::sealed() { None } else { crate::protected::lock_changes(helper::LOCK_WAIT)? };
    change()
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

thread_local! {
    /// Inside [`batch`]: why the helper couldn't be used, once it couldn't.
    static BATCH: std::cell::RefCell<Option<Option<String>>> = const { std::cell::RefCell::new(None) };
}

/// Run several changes as one: once the helper can't be used (Windows' prompt
/// was refused, for one), the rest fail at once with the same reason instead
/// of asking again for each.
pub fn batch<T>(f: impl FnOnce() -> T) -> T {
    struct End;
    impl Drop for End {
        fn drop(&mut self) {
            BATCH.with(|b| *b.borrow_mut() = None);
        }
    }
    BATCH.with(|b| *b.borrow_mut() = Some(None));
    let _end = End;
    f()
}

/// Inside [`batch`]: can no more changes be sent to the helper?
pub fn unreachable() -> bool {
    BATCH.with(|b| matches!(&*b.borrow(), Some(Some(_))))
}

fn call(req: Request) -> Result<String, String> {
    if let Some(Some(why)) = BATCH.with(|b| b.borrow().clone()) {
        return Err(why);
    }
    let reply = send(req).inspect_err(|e| {
        BATCH.with(|b| {
            if let Some(stopped) = b.borrow_mut().as_mut() {
                *stopped = Some(e.clone());
            }
        })
    })?;
    replay(reply.history);
    reply.result
}

/// C9: refuse a change that writes per-user settings while Warden runs as
/// another account than the one signed in.
fn other_account_guard(touches_user_hive: bool) -> Result<(), String> {
    if touches_user_hive && crate::util::runs_as_other_account() {
        return Err(crate::util::OTHER_ACCOUNT.into());
    }
    Ok(())
}

/// Changes that need a restart are recorded as pending (C11).
pub fn apply_tweak(id: &str) -> Result<(), String> {
    other_account_guard(crate::tweaks::touches_user_hive(id))?;
    crate::link_speed::watch(id, false, || {
        crate::restart_pending::track(id, || {
            if crate::tweaks::per_user(id) {
                return crate::tweaks::apply(id);
            }
            if here() {
                return alone(|| crate::tweaks::apply(id));
            }
            call(Request::ApplyTweak { id: id.into() }).map(drop)
        })
    })
}

pub fn revert_tweak(id: &str) -> Result<(), String> {
    other_account_guard(crate::tweaks::revert_touches_user_hive(id))?;
    crate::link_speed::watch(id, true, || {
        crate::restart_pending::track(id, || {
            if crate::tweaks::per_user(id) {
                return crate::tweaks::revert(id);
            }
            if here() {
                return alone(|| crate::tweaks::revert(id));
            }
            call(Request::RevertTweak { id: id.into() }).map(drop)
        })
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
        return alone(|| crate::net_dns::apply_dns(&list(r.v4), &list(r.v6)));
    }
    call(Request::SetDnsPreset { preset: name.into() }).map(drop)
}

pub fn restore_dns() -> Result<(), String> {
    if here() {
        return alone(crate::net_dns::restore_dns);
    }
    call(Request::RestoreDns).map(drop)
}

/// Empty Windows' DNS cache. Newer Windows versions only let an administrator
/// do it (GitHub issue 4), older ones anyone: the helper is asked only when
/// it fails here, so there is no prompt where none is needed. The first reason
/// stays in the message, in case permission wasn't the problem.
pub fn flush_dns() -> Result<(), String> {
    flush_dns_with(here(), crate::tweaks::flush_dns)
}

fn flush_dns_with(here: bool, flush: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    match flush() {
        Err(first) if !here => call(Request::FlushDnsCache).map(drop).map_err(|e| format!("{e} ({first})")),
        r => r,
    }
}

/// The chosen program's header is checked here (the helper is never given a
/// path); the helper gets only its file name.
pub fn set_game_priority_for_file(path: &std::path::Path, prio: GamePriority) -> Result<(), String> {
    if here() {
        return alone(|| crate::priority::set_game_priority_for_file(path, prio));
    }
    let exe = crate::priority::check_file(path)?;
    let r = call(Request::SetGamePriority { exe, high: prio == GamePriority::High }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn remove_game_priority(exe: &str) -> Result<(), String> {
    if here() {
        return alone(|| crate::priority::remove_game_priority(exe));
    }
    let r = call(Request::RemoveGamePriority { exe: exe.into() }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn forget_game_priority(exe: &str, cleanup: bool) -> Result<(), String> {
    if here() {
        return alone(|| crate::priority::forget_game_priority(exe, cleanup));
    }
    let r = call(Request::ForgetGamePriority { exe: exe.into(), cleanup }).map(drop);
    crate::priority::refresh_ledger();
    r
}

pub fn set_startup(id: &str, enabled: bool) -> Result<(), String> {
    if !crate::startup::is_machine_id(id) {
        return crate::startup::set_enabled(id, enabled);
    }
    if here() {
        return alone(|| crate::startup::set_enabled(id, enabled));
    }
    call(Request::SetStartup { id: id.into(), enabled }).map(drop)
}

pub fn restore_startup(id: &str) -> Result<(), String> {
    if !crate::startup::is_machine_id(id) {
        return crate::startup::restore_original(id);
    }
    if here() {
        return alone(|| crate::startup::restore_original(id));
    }
    call(Request::RestoreStartup { id: id.into() }).map(drop)
}

/// The checks that can unlock a repair: run by this process, or by the helper
/// with this number (`client::session`). The saved results file can't: it is
/// in the user's folder, where any program can edit it.
static OWN_CHECKS: std::sync::Mutex<(u64, Option<Saved>)> = std::sync::Mutex::new((0, None));

/// Would `job` be accepted now? False once the helper that found the damage
/// has ended: a new one has to check again first. Never blocks.
pub fn can_repair(job: Job) -> bool {
    // Held while a check or repair runs; nothing can be started then anyway.
    let Ok(own) = OWN_CHECKS.try_lock() else { return true };
    let current = here() || (helper_active() && own.0 == helper::client::session());
    current && own.1.as_ref().and_then(crate::repair::offer) == Some(job)
}

/// A Windows check or repair. In the helper, a repair needs a check the
/// helper itself ran; the results are also saved here for the page.
pub fn run_repair(job: Job, now: u64) -> Result<Finished, String> {
    if here() {
        let approval = job.changes_windows().then(|| crate::repair::Approval::confirmed_by_user(job));
        let mut own = OWN_CHECKS.lock().unwrap_or_else(|e| e.into_inner());
        let saved = own.1.get_or_insert_with(Saved::default);
        return crate::repair::run(&mut crate::repair::WinRunner, job, approval, true, saved, now);
    }
    let reply = send(Request::Repair { job })?;
    replay(reply.history);
    if let Some((_, saved)) = &reply.repair {
        let _ = saved.save_for_page();
        *OWN_CHECKS.lock().unwrap_or_else(|e| e.into_inner()) = (helper::client::session(), Some(saved.clone()));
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
        return alone(|| Ok(crate::legacy::exec(&op)));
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

    /// Refusing Windows' prompt once is enough for a whole batch.
    #[test]
    fn a_batch_asks_only_once() {
        let ask = || call(Request::RestoreDns).unwrap_err();
        batch(|| {
            assert!(!unreachable());
            let first = ask();
            assert!(unreachable());
            assert_eq!(ask(), first);
        });
        assert_eq!(sent().len(), 1);
        // Outside one, each change asks.
        assert!(!unreachable());
        ask();
        ask();
        assert_eq!(sent().len(), 2);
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
        let r = other_account_guard(crate::tweaks::touches_user_hive("game_mode"));
        assert_eq!(r.is_err(), other, "{r:?}");
        let hags = crate::tweaks::touches_user_hive("hags");
        assert!(other_account_guard(hags).is_ok(), "HKLM changes are not about the account");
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

    /// GitHub issue 4: flushing the DNS cache failed for everyone who starts
    /// Warden normally on a newer Windows version.
    #[test]
    fn a_refused_dns_flush_asks_the_helper() {
        sent();
        let refused = || Err("ipconfig failed: The requested operation requires elevation.".to_string());
        let e = flush_dns_with(false, refused).unwrap_err(); // tests have no helper
        assert!(e.contains("requires elevation"), "{e}");
        assert_eq!(sent(), vec![Request::FlushDnsCache]);
        // Allowed: no prompt. Already an administrator: no helper, and the reason is shown.
        flush_dns_with(false, || Ok(())).unwrap();
        assert!(flush_dns_with(true, refused).unwrap_err().contains("requires elevation"));
        assert!(sent().is_empty());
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
