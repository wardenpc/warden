//! "Revert everything": undo every change Warden has in effect. Shared by the
//! Overview button and the uninstaller (`warden.exe --revert-all`).

use crate::backup::Backup;
use crate::history::Undo;
use crate::{history, net_dns, priority, startup, tweaks};

/// Hidden command-line options used by the installer.
pub const FLAG_CHECK: &str = "--uninstall-check";
pub const FLAG_REVERT: &str = "--revert-all";
/// Installer (elevated, after install): set up the protected backup store.
pub const FLAG_INIT_STORE: &str = "--init-store";
/// Uninstaller (elevated, user said yes): delete Warden's data, link-safe.
pub const FLAG_DELETE_DATA: &str = "--delete-data";
/// Run the clean migration from Warden versions before 0.7.0 without the
/// window (Windows Sandbox tests; the window runs it at every start).
pub const FLAG_MIGRATE: &str = "--migrate-older";
/// Uninstaller (elevated, silent uninstall with changes in effect): leave a
/// notice in the kept per-user folder that the changes are still in effect.
pub const FLAG_KEPT_NOTICE: &str = "--uninstall-notice";
/// Every option the installer runs (the app must not be open for any of them).
pub const CLI_FLAGS: [&str; 6] =
    [FLAG_CHECK, FLAG_REVERT, FLAG_INIT_STORE, FLAG_DELETE_DATA, FLAG_MIGRATE, FLAG_KEPT_NOTICE];

/// Exit codes for the command-line options.
pub const EXIT_NOTHING: i32 = 0;
pub const EXIT_HAS_CHANGES: i32 = 10;
pub const EXIT_REVERT_ERRORS: i32 = 1;
pub const EXIT_APP_OPEN: i32 = 3;
/// `--revert-all` undid what it could and deliberately left some entries as
/// they are (listed in the summary): the installer shows them and recommends
/// keeping Warden's data.
pub const EXIT_KEPT: i32 = 11;
/// `--delete-data` left something (listed in the summary file).
pub const EXIT_DATA_KEPT: i32 = 12;
/// `--uninstall-check` runs as another administrator than the account that is
/// signed in, and that account has changes only it can undo (or its records
/// can't be checked).
pub const EXIT_OTHER_ACCOUNT: i32 = 13;
/// `--uninstall-check` found nothing in this account, but couldn't tell who
/// is signed in. The uninstaller treats any answer it doesn't know as "the
/// check failed", and so this one.
pub const EXIT_UNSURE: i32 = 14;

/// True if Warden holds a backup of anything still changed, or any game
/// priority record at all (non-Managed ones must still be listed to the user
/// before Warden's data can be deleted; review M2/L2). A backup that can't be
/// read whole counts: it may hold records this run can't see.
pub fn has_active_changes() -> bool {
    let b = Backup::load();
    b.restore_blocker().is_some()
        || crate::legacy::pending()
        || !b.tweaks.is_empty()
        || !priority::list_entries().is_empty()
        || priority::legacy_pending()
        || tweaks::has_backup("power_plan")
        || !startup::backed_up_ids(&b).is_empty()
        || net_dns::has_dns_backup()
}

/// What `--uninstall-check` answers. `signed_in`: when it runs as another
/// administrator than the signed-in account, that account's Warden folder
/// (None: it couldn't be told which that is).
fn check_code(signed_in: Option<Option<&std::path::Path>>) -> i32 {
    // Changes only the signed-in account can undo.
    if signed_in.flatten().is_some_and(crate::legacy::folder_has_records) {
        EXIT_OTHER_ACCOUNT
    } else if has_active_changes() {
        EXIT_HAS_CHANGES
    } else if signed_in == Some(None) {
        EXIT_UNSURE
    } else {
        EXIT_NOTHING
    }
}

/// Undo everything. Returns (no errors, human-readable summary).
pub fn revert_everything() -> (bool, String) {
    let (ok, _, text) = revert_everything_detailed();
    (ok, text)
}

/// Like `revert_everything`, plus whether some entries were deliberately left
/// unchanged (game priorities Warden can't confirm as its own, settings of
/// an older version left as they are).
pub fn revert_everything_detailed() -> (bool, bool, String) {
    revert_with(true)
}

fn push_err(errors: &mut Vec<String>, e: String) {
    if !errors.contains(&e) {
        errors.push(e);
    }
}

/// The summary of the settings an older version of Warden (0.3 to 0.6)
/// changed, for "Revert everything": counts in `parts`, failures in
/// `errors`. Returns whether some were left as they are or still wait.
fn older_summary(n: &crate::legacy::Notice, parts: &mut Vec<String>, errors: &mut Vec<String>) -> bool {
    let count = |v: &Vec<String>| (v.len(), if v.len() == 1 { "" } else { "s" });
    let (undone, s) = count(&n.undone);
    if undone > 0 {
        parts.push(format!("undid {undone} setting{s} an older version of Warden changed"));
    }
    let (left, s) = count(&n.left);
    if left > 0 {
        let are = if left == 1 { "it is" } else { "they are" };
        parts.push(format!("left {left} setting{s} from an older version of Warden as {are} (see History)"));
    }
    let (waiting, s) = count(&n.waiting);
    if waiting > 0 {
        let wait = if waiting == 1 { "waits" } else { "wait" };
        parts.push(format!(
            "{waiting} setting{s} from an older version of Warden still {wait} for your choice (History > Restore \
             older settings)"
        ));
    }
    for f in &n.failed {
        push_err(errors, f.clone());
    }
    // Notes that aren't failures (such as the DNS servers an older record
    // listed, to enter again by hand): shown here too, not only in History.
    for note in n.needs_you.iter().filter(|l| !n.failed.contains(l)) {
        parts.push(format!("needs your attention: {note}"));
    }
    left > 0 || waiting > 0
}

/// "Revert everything". `older`: also undo the settings an older version of
/// Warden changed (the Overview button; `--revert-all` does that first
/// itself, for this account only).
fn revert_with(older: bool) -> (bool, bool, String) {
    let ((ok, kept, text), restart) =
        crate::restart_pending::collect(|| crate::elevated::batch(|| revert_all_steps(older)));
    (ok, kept, crate::restart_pending::with_note(text, &restart))
}

/// "2 settings weren't fully put back: A (why); B (why)" for settings an undo
/// left alone (None when there are none). `left`: name and reason; the
/// registry paths a reason lists are left out here (History has them).
pub fn left_text(left: &[(String, String)]) -> Option<String> {
    let short = |why: &str| {
        let parts = why.trim_end_matches('.').split(". ");
        parts.map(|s| s.split(": ").next().unwrap_or(s)).collect::<Vec<_>>().join(". ")
    };
    (!left.is_empty()).then(|| {
        format!(
            "{} fully put back: {}",
            if left.len() == 1 { "1 setting wasn't".into() } else { format!("{} settings weren't", left.len()) },
            left.iter().map(|(name, why)| format!("{name} ({})", short(why))).collect::<Vec<_>>().join("; ")
        )
    })
}

fn revert_all_steps(older: bool) -> (bool, bool, String) {
    // A backup that can't be read whole would look empty or partial: stop
    // before anything is restored, and say why (never "Nothing to revert").
    if let Some(reason) = crate::backup::restores_blocked() {
        return (false, false, format!("Nothing was reverted. {reason}"));
    }
    let mut parts: Vec<String> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    let mut kept = false;

    // 0) Settings an older version of Warden (0.3 to 0.6) changed, still
    //    waiting: the user asked to revert everything, so they are undone
    //    with the same checks as History > Restore older settings. First,
    //    while this version's own records still exist: an older record for a
    //    setting this version also changed is set aside, never used (review
    //    M4), so this version's Revert puts back the value from before it.
    if older {
        if let Some(n) = crate::legacy::restore_all() {
            kept |= older_summary(&n, &mut parts, &mut errors);
            if !n.undone.is_empty() {
                parts.push("some of the older settings may need a restart".into());
            }
        }
    }

    // 1) Everything recorded in history: tweaks, DNS, game priorities, startup entries.
    let mut restored = 0;
    let mut left: Vec<(String, String)> = Vec::new();
    for (name, r) in history::revert_all() {
        match r {
            Undo::Restored => restored += 1,
            Undo::Left(why) => left.push((name, why)),
            Undo::Failed(e) => push_err(&mut errors, format!("{name}: {e}")),
        }
    }
    if restored > 0 {
        parts.push(format!("restored {}", crate::util::count(restored, "recorded change", "recorded changes")));
    }

    // 2) Tweak backups not covered by history.
    let mut ok = 0;
    for (id, r) in tweaks::revert_all_via(crate::elevated::revert_tweak) {
        let r = Undo::from_result(r, || crate::backup::restores_blocked().is_some() || tweaks::has_backup(&id));
        let name = tweaks::display_name(&id).map(str::to_string).unwrap_or(id);
        match r {
            Undo::Restored => ok += 1,
            Undo::Left(why) => left.push((name, why)),
            Undo::Failed(e) => push_err(&mut errors, format!("{name}: {e}")),
        }
    }
    if ok > 0 {
        parts.push(format!("reverted {}", crate::util::count(ok, "more tweak", "more tweaks")));
    }

    // 2b) Startup entries still backed up (e.g. history file lost or cleared).
    let mut startup_ok = 0;
    for id in startup::backed_up_ids(&Backup::load()) {
        let r = Undo::from_result(crate::elevated::restore_startup(&id), || {
            let b = Backup::load();
            b.restore_blocker().is_some() || startup::backed_up_ids(&b).contains(&id)
        });
        match r {
            Undo::Restored => startup_ok += 1,
            Undo::Left(why) => left.push(("a startup app switch".into(), why)),
            Undo::Failed(e) => push_err(&mut errors, format!("Startup entry: {e}")),
        }
    }
    if startup_ok > 0 {
        let es = if startup_ok == 1 { "" } else { "es" };
        parts.push(format!("put back {startup_ok} more startup app switch{es}"));
    }

    // 3) DNS, if a backup is still present.
    if net_dns::has_dns_backup() {
        match Undo::from_result(crate::elevated::restore_dns(), net_dns::has_dns_backup) {
            Undo::Restored => parts.push("restored DNS".into()),
            Undo::Left(why) => left.push(("DNS servers".into(), why)),
            Undo::Failed(e) => push_err(&mut errors, format!("DNS: {e}")),
        }
    }
    if let Some(l) = left_text(&left) {
        kept = true;
        parts.push(l);
    }

    // 4) Remaining Warden game priorities: only entries whose value is still
    //    Warden's own write are removed; the rest are listed, never touched.
    let mut removed = 0;
    let mut skipped: Vec<String> = Vec::new();
    for l in priority::list_entries() {
        match &l.state {
            priority::State::Managed { .. } => match crate::elevated::remove_game_priority(&l.exe) {
                Ok(()) => removed += 1,
                Err(e) => push_err(&mut errors, format!("{}: {e}", l.exe)),
            },
            other => skipped.push(format!("{} ({})", l.exe, skip_reason(other))),
        }
    }
    if removed > 0 {
        parts.push(format!("removed {removed} game priorit{}", if removed == 1 { "y" } else { "ies" }));
    }
    if priority::legacy_pending() {
        skipped.push(
            "game priorities from an older version of Warden (their records couldn't be converted yet, so nothing was changed)".into(),
        );
    }
    if !skipped.is_empty() {
        kept = true;
        parts.push(format!("not changed: {}", skipped.join(", ")));
    }

    let mut text = if parts.is_empty() {
        if errors.is_empty() {
            "Nothing to revert. No Warden changes are in effect.".to_string()
        } else {
            "Nothing was reverted".to_string()
        }
    } else {
        let joined = parts.join(", ");
        let mut c = joined.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
            None => joined,
        }
    };
    if !errors.is_empty() {
        text.push_str(&format!(". {}: {}", crate::util::count(errors.len(), "error", "errors"), errors[0]));
    }
    (errors.is_empty(), kept, text)
}

/// Exit code of `--revert-all`: errors win over "kept", which wins over 0.
fn revert_exit_code(ok: bool, kept: bool) -> i32 {
    match (ok, kept) {
        (false, _) => EXIT_REVERT_ERRORS,
        (true, true) => EXIT_KEPT,
        (true, false) => EXIT_NOTHING,
    }
}

fn skip_reason(s: &priority::State) -> &'static str {
    match s {
        priority::State::Managed { .. } => "managed",
        priority::State::ChangedOutside { .. } => "changed outside Warden",
        priority::State::RemovedOutside => "removed outside Warden",
        priority::State::Unclear { .. } => "ownership unclear",
    }
}

/// Where `--revert-all` writes its summary for the uninstaller to show.
pub fn result_path() -> std::path::PathBuf {
    std::env::temp_dir().join("warden-uninstall-revert.txt")
}

/// Write `path` as a new file. Whatever is there first is removed (a link is
/// removed itself, never followed), then the file is created only if nothing
/// has appeared in its place. The uninstaller runs this elevated in a folder
/// other programs can write to, so it must never write through a planted link
/// (audit P5).
fn write_fresh(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::safe_fs::replace_file(path, bytes)
}

/// `--delete-data`: the protected store (only Warden's own files, fails
/// closed) and the per-user folder (never through a link). Returns whether
/// everything went, and notes on what was left.
fn delete_all_data() -> (bool, Vec<String>) {
    let mut notes = Vec::new();
    let mut ok = true;
    let store = crate::protected::store_dir();
    match crate::protected::delete_store() {
        Ok(kept) => notes.extend(kept),
        Err(e) => {
            ok = false;
            notes.push(format!("{} was left as it is: {e}", store.display()));
        }
    }
    if crate::util::runs_as_other_account() {
        // Threat model B2: a standard user typed an administrator's password.
        // This process's per-user folder is the administrator's, not theirs,
        // and the signed-in user's folder may hold the records of changes
        // still in effect that this account's check couldn't see. Neither is
        // deleted; the user's own folder is named so they can delete it.
        ok = false;
        notes.push(other_account_note(crate::util::desktop_user_data_dir().as_deref()));
        return (ok, notes);
    }
    let user = crate::util::data_dir();
    if let Err(e) = crate::safe_fs::remove_tree(&user) {
        ok = false;
        notes.push(format!("{} was left as it is: {e}", user.display()));
    }
    (ok, notes)
}

/// What `--delete-data` says when it ran as another account than the one
/// signed in, and so left the per-user Warden folder alone.
pub fn other_account_note(desktop_dir: Option<&std::path::Path>) -> String {
    let which = match desktop_dir {
        Some(d) => format!("Your Warden folder ({}) was kept", d.display()),
        None => "Your Warden folder (in your account's AppData\\Local\\Warden) was kept".into(),
    };
    format!(
        "{which}: the uninstaller ran as a different account (an administrator's), so it can't safely tell \
         whether that folder still holds records of changes in effect. You can delete the folder yourself."
    )
}

/// Whether an elevated start sets up the protected store first: a normal
/// start, `--init-store` and `--migrate-older` do. The uninstaller's options
/// don't: uninstalling must not leave a new folder behind (found in the
/// Sandbox run). A revert that saves still sets it up through the normal save
/// path when it needs to.
pub fn sets_up_store_at_start(args: &[String]) -> bool {
    !args.iter().any(|a| a == FLAG_CHECK || a == FLAG_REVERT || a == FLAG_DELETE_DATA || a == FLAG_KEPT_NOTICE)
}

/// Name of the notice a silent uninstall leaves in the per-user folder.
pub const KEPT_NOTICE_FILE: &str = "Warden was uninstalled - changes still in effect.txt";

/// What the notice says. The uninstaller only knows that changes are in
/// effect (`--uninstall-check`), not which, so it stays general.
pub fn kept_notice_text() -> String {
    let records = format!(
        "Warden's records of these changes were kept, in this folder and in {}. They are what lets Warden put \
         the changes back, so don't delete them until it has.",
        crate::protected::store_dir().display()
    );
    [
        "Warden was uninstalled without asking (a silent uninstall), so it did not undo its changes.",
        "",
        "Some changes Warden made to Windows (for example tweaks, DNS, game priorities or startup apps) are still \
         in effect. They stay in effect until they are undone.",
        "",
        &records,
        "",
        "To put the changes back: install Warden again, open it, and choose Revert everything on the Overview \
         page (or Restore all active in History).",
        "",
    ]
    .join("\r\n")
}

/// `--uninstall-notice`: write the notice as a new file in the per-user
/// folder, through `safe_fs` (elevated, in a folder other programs can write
/// to). Never replaces or changes anything: a notice already there from an
/// earlier uninstall is left as it is.
fn write_kept_notice() -> i32 {
    // Run as another account (threat model B2), the notice goes to the
    // signed-in user's folder (checked, from Windows' profile list), and only
    // if that folder already exists: it is never created here.
    let dir = if crate::util::runs_as_other_account() {
        match crate::util::desktop_user_data_dir() {
            Some(d) if d.is_dir() => d,
            _ => return EXIT_REVERT_ERRORS,
        }
    } else {
        crate::util::data_dir()
    };
    let path = dir.join(KEPT_NOTICE_FILE);
    match crate::safe_fs::write_new_file(&path, kept_notice_text().as_bytes()) {
        Ok(()) => EXIT_NOTHING,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => EXIT_NOTHING,
        Err(_) => EXIT_REVERT_ERRORS,
    }
}

/// Runs a hidden installer option if one was passed. Returns the exit code, or
/// None for a normal launch. The caller must hold the single-instance mutex.
pub fn run_cli(args: &[String]) -> Option<i32> {
    // Records of a Warden version before 0.7.0 are handled first by the clean
    // migration's checks (never trusted for values), before anything else
    // reads the per-user backup. The user chose "undo all of them now", so
    // this account's waiting per-user records are undone too; machine-wide
    // ones keep waiting, as before.
    let older = args.iter().any(|a| a == FLAG_REVERT).then(crate::legacy::run_for_uninstall).flatten();
    if args.iter().any(|a| a == FLAG_CHECK || a == FLAG_REVERT) {
        // The uninstaller may run before v0.4 was ever opened: convert v0.3
        // priority records first (registry read-only) so none are missed.
        priority::prepare();
    }
    if args.iter().any(|a| a == FLAG_CHECK) {
        let folder = crate::util::runs_as_other_account().then(crate::util::desktop_user_data_dir);
        return Some(check_code(folder.as_ref().map(|f| f.as_deref())));
    }
    if args.iter().any(|a| a == FLAG_REVERT) {
        let (mut ok, mut kept, mut text) = revert_with(false);
        if let Some(n) = older {
            ok &= !n.retry;
            kept |= !n.left.is_empty() || !n.waiting.is_empty();
            text = format!("{} {text}", n.uninstall_text().replace("\r\n", " "));
        }
        // A network link that came back slower: Warden won't be there to say so.
        for w in crate::link_speed::take_warnings() {
            text = format!("{text} {w}");
        }
        let _ = write_fresh(&result_path(), text.as_bytes());
        return Some(revert_exit_code(ok, kept));
    }
    if args.iter().any(|a| a == FLAG_MIGRATE) {
        let n = crate::legacy::run();
        let text = n.as_ref().map(|n| n.text()).unwrap_or_else(|| "Nothing from an older version of Warden.".into());
        let _ = write_fresh(&result_path(), text.as_bytes());
        return Some(match n {
            Some(n) if n.retry => EXIT_REVERT_ERRORS,
            Some(n) if !n.left.is_empty() || !n.waiting.is_empty() => EXIT_KEPT,
            _ => EXIT_NOTHING,
        });
    }
    if args.iter().any(|a| a == FLAG_INIT_STORE) {
        // Best effort: Warden retries at its next elevated start.
        return Some(match crate::backup::ensure_store() {
            Ok(()) => EXIT_NOTHING,
            Err(_) => EXIT_REVERT_ERRORS,
        });
    }
    if args.iter().any(|a| a == FLAG_KEPT_NOTICE) {
        return Some(write_kept_notice());
    }
    if args.iter().any(|a| a == FLAG_DELETE_DATA) {
        let (ok, notes) = delete_all_data();
        let _ = write_fresh(&result_path(), notes.join("\r\n").as_bytes());
        return Some(if ok && notes.is_empty() { EXIT_NOTHING } else { EXIT_DATA_KEPT });
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_account_delete_names_the_users_folder_and_keeps_it() {
        let n = other_account_note(Some(std::path::Path::new(r"C:\Users\kid\AppData\Local\Warden")));
        assert!(n.contains(r"C:\Users\kid\AppData\Local\Warden") && n.contains("was kept"));
        assert!(other_account_note(None).contains("AppData\\Local\\Warden"));
        assert!(other_account_note(None).contains("delete the folder yourself"));
    }

    #[test]
    fn only_a_normal_start_or_init_store_sets_up_the_store_eagerly() {
        let a = |s: &[&str]| s.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(sets_up_store_at_start(&a(&["warden.exe"])));
        assert!(sets_up_store_at_start(&a(&["warden.exe", FLAG_INIT_STORE])));
        assert!(sets_up_store_at_start(&a(&["warden.exe", FLAG_MIGRATE])));
        for f in [FLAG_CHECK, FLAG_REVERT, FLAG_DELETE_DATA, FLAG_KEPT_NOTICE] {
            assert!(!sets_up_store_at_start(&a(&["warden.exe", f])), "{f}");
        }
    }

    #[test]
    fn revert_exit_codes_match_the_installer_contract() {
        // installer/warden.iss: 0 = undone, 1 = errors, 11 = some left as they are.
        assert_eq!(revert_exit_code(true, false), 0);
        assert_eq!(revert_exit_code(false, false), 1);
        assert_eq!(revert_exit_code(false, true), 1, "errors are reported first");
        assert_eq!(revert_exit_code(true, true), 11);
        assert_eq!((EXIT_NOTHING, EXIT_REVERT_ERRORS, EXIT_HAS_CHANGES, EXIT_APP_OPEN, EXIT_KEPT), (0, 1, 10, 3, 11));
        let iss = include_str!("../installer/warden.iss");
        for line in ["EXIT_HAS_CHANGES = 10;", "EXIT_APP_OPEN = 3;", "EXIT_KEPT = 11;"] {
            assert!(iss.contains(line), "installer constant {line}");
        }
    }

    #[test]
    fn installer_calls_the_flags_and_reads_the_file_this_app_implements() {
        let iss = include_str!("../installer/warden.iss");
        assert!(iss.contains(&format!("Exec(Exe, '{FLAG_CHECK}'")), "uninstaller runs {FLAG_CHECK}");
        assert!(iss.contains(&format!("Exec(Exe, '{FLAG_REVERT}'")), "uninstaller runs {FLAG_REVERT}");
        assert!(
            iss.contains(&format!("Exec(Exe, '{FLAG_DELETE_DATA}'")),
            "uninstaller deletes data via {FLAG_DELETE_DATA}"
        );
        assert!(iss.contains(&format!("'{FLAG_INIT_STORE}'")), "installer runs {FLAG_INIT_STORE}");
        assert!(
            iss.contains(&format!("Exec(TrustedExe, '{FLAG_KEPT_NOTICE}'")),
            "silent uninstall runs {FLAG_KEPT_NOTICE}"
        );
        assert!(iss.contains(&format!("EXIT_DATA_KEPT = {EXIT_DATA_KEPT};")));
        assert!(iss.contains(&format!("EXIT_OTHER_ACCOUNT = {EXIT_OTHER_ACCOUNT};")));
        // The elevated uninstaller never deletes files itself (no link checks in Pascal).
        for unsafe_call in ["DelTree(", "DeleteFile(ProtectedDir", "RemoveDir("] {
            assert!(!iss.contains(unsafe_call), "{unsafe_call} in warden.iss");
        }
        let file = result_path().file_name().unwrap().to_string_lossy().into_owned();
        assert!(iss.contains(&format!("'{file}'")), "uninstaller reads the summary from {file}");
        // Only "nothing" goes on without a word; an answer it doesn't know is
        // never read as nothing.
        assert!(iss.contains("if Checked and (Code = 0) then"));
        assert!(iss.contains("Checked := Checked and ((Code = EXIT_HAS_CHANGES) or (Code = EXIT_OTHER_ACCOUNT));"));
        // A silent uninstall shows nothing at all: every box in the uninstall
        // part comes after its silent case.
        let uninstall = &iss[iss.find("function InitializeUninstall").unwrap()..];
        for (i, _) in uninstall.match_indices("MsgBox(") {
            assert!(uninstall[..i].contains("UninstallSilent()"));
        }
        assert!(!uninstall.contains("SuppressibleMsgBox("), "/SILENT alone would show it");
        // Inno's preprocessor reads a line starting with '#' as a directive.
        let code = &iss[iss.find("[Code]").unwrap()..];
        assert!(!code.lines().any(|l| l.trim_start().starts_with('#')));
    }

    #[test]
    fn settings_left_alone_are_named_with_the_reason() {
        let left =
            |v: &[(&str, &str)]| left_text(&v.iter().map(|(n, w)| (n.to_string(), w.to_string())).collect::<Vec<_>>());
        assert_eq!(left(&[]), None);
        let one = ("Game Mode", r"A setting was changed after Warden's change, so Warden left it as it is: HKCU\X\Y");
        assert_eq!(
            left(&[one]).unwrap(),
            "1 setting wasn't fully put back: Game Mode (A setting was changed after Warden's change, so Warden \
             left it as it is)"
        );
        let two = left(&[one, ("DNS servers", "Wi-Fi is no longer on this PC, so there was nothing to put back.")]);
        let two = two.unwrap();
        assert!(
            two.starts_with("2 settings weren't fully put back: Game Mode (") && two.ends_with("put back)"),
            "{two}"
        );
        // An older record that couldn't be checked needs the user's attention.
        let aside = Err(format!("x ({}, so the setting stays as it is now)", crate::legacy::SET_ASIDE));
        assert!(matches!(Undo::from_result(aside, || false), Undo::Failed(_)));
        assert!(matches!(Undo::from_result(Err("changed".into()), || false), Undo::Left(_)));
    }

    /// An uninstaller running as another administrator must notice the
    /// signed-in account's own changes, and only read that account's folder.
    #[test]
    fn the_signed_in_accounts_changes_are_noticed() {
        let _d = crate::util::scratch_data_dir("other-account-check");
        let dir = crate::util::data_dir().join("other user");
        assert_eq!(check_code(None), EXIT_NOTHING, "the signed-in account itself");
        assert_eq!(check_code(Some(Some(&dir))), EXIT_NOTHING, "it has no Warden folder");
        assert_eq!(check_code(Some(None)), EXIT_UNSURE, "nothing found, but not everything could be checked");
        std::fs::create_dir(&dir).unwrap();
        let has = |text: &[u8]| {
            std::fs::write(dir.join("backup.json"), text).unwrap();
            let code = check_code(Some(Some(&dir)));
            assert_eq!(std::fs::read(dir.join("backup.json")).unwrap(), text, "only read");
            assert!([EXIT_NOTHING, EXIT_OTHER_ACCOUNT].contains(&code), "{code}");
            code == EXIT_OTHER_ACCOUNT
        };
        assert_eq!(check_code(Some(Some(&dir))), EXIT_NOTHING, "Warden never changed anything there");
        assert!(!has(b"{\"version\":2}"));
        assert!(has(b"{\"version\":2,\"extras\":{\"gpu_pref:c:\\\\g.exe\":\"none\"}}"));
        assert!(has(b"{\"version\":2,\"tweaks\":{\"game_mode\":[]}}"));
        assert!(has(b"{ cut off"), "a damaged record may hold changes");
        assert!(has(&[0xFF, 0xFE, 0x00]));
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no copies are made in it");
        // Who is signed in can't be told, but this account has changes: the
        // ordinary question, with its offer to undo them.
        let own = b"{\"version\":2,\"extras\":{\"gpu_pref:c:\\\\g.exe\":\"none\"}}";
        std::fs::write(crate::backup::backup_path(), own).unwrap();
        assert_eq!(check_code(Some(None)), EXIT_HAS_CHANGES);
    }

    /// Silent uninstall with changes in effect: the notice is a new file that
    /// says the changes remain and how to put them back. A notice already
    /// there is never changed, and nothing else in the folder is touched.
    #[test]
    fn the_silent_uninstall_notice_is_new_and_never_replaces_anything() {
        let _d = crate::util::scratch_data_dir("kept-notice");
        let dir = crate::util::data_dir();
        std::fs::write(dir.join("backup.json"), b"{}").unwrap();
        let path = dir.join(KEPT_NOTICE_FILE);

        assert_eq!(run_cli(&[String::from("warden.exe"), FLAG_KEPT_NOTICE.into()]), Some(EXIT_NOTHING));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("still in effect") && text.contains("install Warden again"), "{text}");
        assert!(text.contains("Revert everything") && text.contains("\r\n"), "{text}");
        assert_eq!(std::fs::read(dir.join("backup.json")).unwrap(), b"{}", "other files untouched");

        std::fs::write(&path, b"earlier notice").unwrap();
        assert_eq!(write_kept_notice(), EXIT_NOTHING);
        assert_eq!(std::fs::read(&path).unwrap(), b"earlier notice", "never replaced");
        let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, [KEPT_NOTICE_FILE, "backup.json"], "no temp files left");
    }

    #[test]
    fn a_normal_launch_runs_no_installer_option() {
        // Must return before touching any data: only the two flags act.
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(run_cli(&args(&["warden.exe"])), None);
        assert_eq!(run_cli(&args(&["warden.exe", "--uninstall", "--revert"])), None);
    }

    /// What the Sandbox writes: the protected backup cut off mid-record.
    const CUT_MACHINE: &str = r#"{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root"#;

    /// Sandbox run.ps1 section 5: with a damaged protected backup,
    /// `--revert-all` (and Overview's Revert everything) refuses with an
    /// explanation and the errors exit code; it never reads the file as empty
    /// ("Nothing to revert") and never saves over it. `--uninstall-check`
    /// reports records, so the uninstaller asks first.
    #[test]
    fn a_damaged_protected_backup_stops_revert_everything() {
        let _d = crate::util::scratch_data_dir("revert-damaged-machine");
        crate::backup::ensure_store().unwrap();
        let path = crate::backup::machine_file_path();
        std::fs::write(&path, CUT_MACHINE).unwrap();

        let (ok, kept, text) = revert_everything_detailed();
        assert!(!ok, "{text}");
        assert!(text.contains("damaged") && !text.contains("Nothing to revert"), "{text}");
        assert_eq!(revert_exit_code(ok, kept), EXIT_REVERT_ERRORS);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), CUT_MACHINE, "never saved over");
        assert!(has_active_changes(), "the uninstaller must ask, not see nothing");
        let (ok, text) = revert_everything();
        assert!(!ok && text.contains("damaged"), "{text}");
    }

    /// The same for a damaged per-user backup.json.
    #[test]
    fn a_damaged_user_backup_stops_revert_everything() {
        let _d = crate::util::scratch_data_dir("revert-damaged-user");
        let path = crate::backup::file_path();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cut = r#"{ "version": 2, "tweaks": { "game_mode": [ { "root"#;
        std::fs::write(&path, cut).unwrap();

        let (ok, kept, text) = revert_everything_detailed();
        assert!(!ok, "{text}");
        assert!(text.contains("damaged") && !text.contains("Nothing to revert"), "{text}");
        assert_eq!(revert_exit_code(ok, kept), EXIT_REVERT_ERRORS);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), cut, "never saved over");
        assert!(has_active_changes());
    }

    #[test]
    fn every_priority_state_has_a_skip_reason() {
        use priority::State;
        assert_eq!(skip_reason(&State::Unclear { reason: String::new() }), "ownership unclear");
        assert_eq!(skip_reason(&State::RemovedOutside), "removed outside Warden");
        assert_eq!(skip_reason(&State::ChangedOutside { current: "1".into() }), "changed outside Warden");
    }

    /// Revert everything counts the settings an older version of Warden
    /// changed: never "Nothing to revert" while some were undone, left or
    /// still waiting; a failure is an error (its record is kept).
    #[test]
    fn revert_everything_counts_the_older_versions_settings() {
        let mut n = crate::legacy::Notice::default();
        n.undone = vec!["Windows Game Mode (AutoGameModeEnabled): set back to 0".into(), "App: starts again".into()];
        n.left = vec!["HAGS (HwSchMode): is 1 now".into()];
        n.failed = vec!["DNS: access denied".into()];
        let (mut parts, mut errors) = (Vec::new(), Vec::new());
        assert!(older_summary(&n, &mut parts, &mut errors), "one was left as it is");
        assert_eq!(
            parts,
            [
                "undid 2 settings an older version of Warden changed",
                "left 1 setting from an older version of Warden as it is (see History)",
            ]
        );
        assert_eq!(errors, ["DNS: access denied"]);

        let mut n = crate::legacy::Notice::default();
        n.undone = vec!["Windows Game Mode (AutoGameModeEnabled): set back to 0".into()];
        let (mut parts, mut errors) = (Vec::new(), Vec::new());
        assert!(!older_summary(&n, &mut parts, &mut errors));
        assert_eq!(parts, ["undid 1 setting an older version of Warden changed"]);
        assert!(errors.is_empty());

        let mut n = crate::legacy::Notice::default();
        n.waiting = vec!["HAGS (HwSchMode)".into()];
        let (mut parts, mut errors) = (Vec::new(), Vec::new());
        assert!(older_summary(&n, &mut parts, &mut errors));
        assert!(
            parts[0].contains("1 setting from an older version of Warden still waits for your choice"),
            "{parts:?}"
        );

        // A note that isn't a failure (DNS servers to enter again) is shown;
        // a failure, also in needs_you, is an error only, never twice.
        let mut n = crate::legacy::Notice::default();
        n.undone = vec!["DNS (Wi-Fi): set back to automatic".into()];
        let note = "DNS (Wi-Fi): the older record listed 192.168.1.5. If you used these servers, enter them again";
        n.needs_you = vec![note.into(), "Game Mode: access denied".into()];
        n.failed = vec!["Game Mode: access denied".into()];
        let (mut parts, mut errors) = (Vec::new(), Vec::new());
        older_summary(&n, &mut parts, &mut errors);
        assert_eq!(parts[1], format!("needs your attention: {note}"));
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert_eq!(errors, ["Game Mode: access denied"]);
    }
}
