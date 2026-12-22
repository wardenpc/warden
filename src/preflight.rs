//! Pre-optimization safety check (v0.5).
//!
//! Before a profile switch or a bulk change, Warden checks that it can back up
//! and restore what it is about to change. `gather` reads (never writes the
//! registry; it only creates and deletes one temporary file in Warden's own
//! data folder to prove it is writable). `evaluate` is pure and tested.

use crate::backup::Backup;
use crate::corrections;
use crate::tweaks::{self, Status};
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CheckLevel {
    Ok,
    /// Proceeding is allowed; the user should know.
    Warn,
    /// Warden won't proceed (for the listed tweaks, or at all).
    Block,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PreCheck {
    pub level: CheckLevel,
    pub title: String,
    pub detail: String,
    /// The tweak this is about; None = applies to the whole change.
    pub tweak: Option<&'static str>,
}

/// One planned change.
#[derive(Clone, Debug)]
pub struct PlannedChange {
    pub id: &'static str,
    pub apply: bool,
}

/// Facts read before the change.
#[derive(Clone, Debug)]
pub struct PreflightFacts {
    /// backup.json written by a newer Warden (saving refused).
    pub backup_read_only: bool,
    /// backup.json exists but couldn't be read (saving refused).
    pub backup_unreadable: bool,
    /// backup.json is damaged (a copy was kept; saving refused, audit C6).
    pub backup_damaged: Option<String>,
    /// Why nothing can be put back from Warden's backups, also when it is the
    /// protected one for machine-wide changes ([`Backup::restore_blocker`]).
    pub backup_blocked: Option<String>,
    /// Backup notes listed twice with the same value (loaded once; a warning).
    pub backup_repeated: Vec<String>,
    pub data_dir_writable: Result<(), String>,
    pub per_tweak: Vec<TweakFacts>,
}

#[derive(Clone, Debug)]
pub struct TweakFacts {
    pub id: &'static str,
    pub name: &'static str,
    pub apply: bool,
    pub status: Status,
    pub warden_owned: bool,
    /// Still set where Warden set it: on another adapter or in another plan.
    pub elsewhere: bool,
    /// Only checked for applies (a revert restores recorded values).
    pub originals: Result<(), String>,
    /// The change would be refused when it is made: what is wrong, and the
    /// full reason. Only for applies (a refused undo doesn't stop the others).
    pub refused: Option<Refusal>,
}

pub type Refusal = (&'static str, &'static str);

impl Default for PreflightFacts {
    fn default() -> Self {
        PreflightFacts {
            backup_read_only: false,
            backup_unreadable: false,
            backup_damaged: None,
            backup_blocked: None,
            backup_repeated: Vec::new(),
            data_dir_writable: Ok(()),
            per_tweak: Vec::new(),
        }
    }
}

/// Read everything `evaluate` needs (blocking; run on a worker thread).
pub fn gather(changes: &[PlannedChange]) -> PreflightFacts {
    let b = Backup::load();
    let catalogue = tweaks::all();
    let other_account = util::runs_as_other_account();
    PreflightFacts {
        data_dir_writable: probe_writable(),
        per_tweak: changes
            .iter()
            .filter_map(|c| {
                let t = catalogue.iter().find(|t| t.id == c.id)?;
                let (status, warden_owned) = (tweaks::status(t.id), tweaks::has_backup(t.id));
                Some(TweakFacts {
                    id: t.id,
                    name: t.name,
                    apply: c.apply,
                    status,
                    warden_owned,
                    elsewhere: warden_owned && tweaks::recorded_status(t.id, status).1.is_some(),
                    originals: if c.apply { tweaks::originals_readable(t.id) } else { Ok(()) },
                    refused: if c.apply { refusal(&mut corrections::WinPower, t.id, other_account, &b) } else { None },
                })
            })
            .collect(),
        ..backup_facts(&b)
    }
}

/// What the loaded backup says about itself.
fn backup_facts(b: &Backup) -> PreflightFacts {
    PreflightFacts {
        backup_read_only: b.read_only,
        backup_unreadable: b.unreadable,
        backup_damaged: b.damaged.then(|| crate::backup::damaged_message(&crate::backup::backup_path())),
        backup_blocked: b.restore_blocker(),
        backup_repeated: b.repeated_extras.clone(),
        ..Default::default()
    }
}

/// Would applying `id` be refused although it can be read and backed up?
fn refusal(io: &mut impl corrections::PowerIo, id: &str, other_account: bool, b: &Backup) -> Option<Refusal> {
    if other_account && tweaks::touches_user_hive(id) {
        Some(("Warden runs as another account", util::OTHER_ACCOUNT))
    } else if corrections::recorded_in_other_plan(io, b, id) {
        Some(("changed in another power plan", corrections::OTHER_PLAN))
    } else {
        None
    }
}

/// Pure: the warning for backup notes listed twice with the same value.
fn repeated_detail(keys: &[String]) -> String {
    format!(
        "Warden's backups list {} twice with the same value ({}). Nothing is lost: Warden uses each once, and the \
         extra copy goes the next time Warden saves that backup. Warden never writes a backup like this, so it may \
         have been edited by hand or by another program.",
        if keys.len() == 1 { "one entry".to_string() } else { format!("{} entries", keys.len()) },
        keys.join(", ")
    )
}

fn probe_writable() -> Result<(), String> {
    let p = util::data_dir().join(format!(".warden-write-test-{}", std::process::id()));
    crate::safe_fs::write_new_file(&p, b"ok")
        .map_err(|e| format!("can't write to {}: {e}", util::data_dir().display()))?;
    let _ = crate::safe_fs::delete_plain_file(&p);
    Ok(())
}

/// Pure: the checks, worst first.
pub fn evaluate(f: &PreflightFacts) -> Vec<PreCheck> {
    let mut out = Vec::new();
    let all = |level, title: &str, detail: String| PreCheck { level, title: title.into(), detail, tweak: None };

    if f.backup_read_only {
        out.push(all(
            CheckLevel::Block,
            "Backups belong to a newer Warden",
            "backup.json was written by a newer version of Warden, so this version won't change anything. \
             Update Warden."
                .into(),
        ));
    } else if let Some(why) = &f.backup_damaged {
        out.push(all(CheckLevel::Block, "Warden's backup file is damaged", why.clone()));
    } else if f.backup_unreadable {
        out.push(all(
            CheckLevel::Block,
            "Backup file can't be read",
            "backup.json couldn't be read. Antivirus or backup software may have it locked. Nothing changes \
             until it can be read, so your originals are never overwritten. Try again shortly."
                .into(),
        ));
    } else if let Some(why) = &f.backup_blocked {
        out.push(all(CheckLevel::Block, "Warden's protected backup can't be used", why.clone()));
    } else {
        out.push(all(CheckLevel::Ok, "Backups available", "Warden's backup file can be read and saved.".into()));
        if !f.backup_repeated.is_empty() {
            out.push(all(CheckLevel::Warn, "Backup file has repeated entries", repeated_detail(&f.backup_repeated)));
        }
    }
    match &f.data_dir_writable {
        Ok(()) => {}
        Err(e) => out.push(all(CheckLevel::Block, "Warden's data folder isn't writable", e.clone())),
    }

    for t in &f.per_tweak {
        let one = |level, title: String, detail: String| PreCheck { level, title, detail, tweak: Some(t.id) };
        // Needing administrator rights is never a blocker: those changes go to
        // the administrator helper, and Windows asks (A2).
        if let Some((what, why)) = t.refused {
            out.push(one(CheckLevel::Block, format!("{}: {what}", t.name), why.into()));
            continue;
        }
        if t.apply {
            if let Err(e) = &t.originals {
                out.push(one(
                    CheckLevel::Block,
                    format!("{}: current values can't be backed up", t.name),
                    format!("Warden can't read them exactly, so it won't change them ({e})."),
                ));
                continue;
            }
        }
        // An undo works from Warden's own record: what the setting reads now
        // doesn't block it, and a value changed since is kept.
        match t.status {
            _ if !t.apply => {}
            Status::Unsupported => out.push(one(
                CheckLevel::Block,
                format!("{}: not supported on this PC", t.name),
                tweaks::unsupported_reason(t.id).into(),
            )),
            Status::Unknown => out.push(one(
                CheckLevel::Block,
                format!("{}: current state unreadable", t.name),
                "Warden won't change a setting it can't verify afterwards.".into(),
            )),
            // Set on another adapter: nobody changed it, and each has its record.
            _ if t.elsewhere => {}
            s if t.warden_owned && s != Status::Applied => out.push(one(
                CheckLevel::Warn,
                format!("{}: changed outside Warden", t.name),
                "Changed by something else since Warden applied it. Skipped unless you include changed \
                 settings. Your recorded originals are kept either way."
                    .into(),
            )),
            Status::Partial if !t.warden_owned => out.push(one(
                CheckLevel::Warn,
                format!("{}: partly set by something else", t.name),
                "Another tool may manage this setting.".into(),
            )),
            _ => {}
        }
        if !t.apply && !t.warden_owned {
            out.push(one(
                CheckLevel::Ok,
                format!("{}: left as is", t.name),
                "Warden has no record of changing it, so there is nothing of Warden's to restore.".into(),
            ));
        }
    }
    out.sort_by_key(|c| std::cmp::Reverse(c.level));
    out
}

/// True when nothing blocks the change as a whole (per-tweak blocks only
/// skip that tweak).
pub fn can_proceed(checks: &[PreCheck]) -> bool {
    !checks.iter().any(|c| c.level == CheckLevel::Block && c.tweak.is_none())
}

/// Why a check blocks `id`, if one does.
pub fn block_reason(checks: &[PreCheck], id: &str) -> Option<String> {
    checks.iter().find(|c| c.level == CheckLevel::Block && c.tweak == Some(id)).map(|c| c.detail.clone())
}

/// Tweaks a check blocks.
pub fn blocked_tweaks(checks: &[PreCheck]) -> Vec<&'static str> {
    checks.iter().filter(|c| c.level == CheckLevel::Block).filter_map(|c| c.tweak).collect()
}

// ---------------------------------------------------------------------------
// Optional System Restore point
// ---------------------------------------------------------------------------

/// Create a System Restore point (optional, offered before profile switches).
/// Needs administrator rights and System Protection on for the system drive;
/// Windows also limits how often restore points are created (by default one
/// per 24 hours), in which case it silently skips. Returns a clear message
/// either way; never treated as required.
pub fn create_restore_point(description: &str) -> Result<String, String> {
    if !util::is_admin() {
        return Err("Creating a restore point needs administrator rights.".into());
    }
    let safe: String = description.chars().filter(|c| c.is_ascii_alphanumeric() || *c == ' ').take(60).collect();
    let script = format!(
        "$ErrorActionPreference='Stop'; Checkpoint-Computer -Description 'Warden: {safe}' -RestorePointType \
         MODIFY_SETTINGS; 'ok'"
    );
    match util::powershell_timeout(&script, std::time::Duration::from_secs(120)) {
        Ok(_) => Ok("Restore point requested. If one was created in the last 24 hours, Windows may have skipped \
                     it."
        .into()),
        Err(e) => Err(format!(
            "No restore point was created ({}). System Protection may be off for this drive.",
            util::command_error(&e).trim_end_matches('.')
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tf(id: &'static str, apply: bool, status: Status, owned: bool) -> TweakFacts {
        TweakFacts {
            id,
            name: id,
            apply,
            status,
            warden_owned: owned,
            elsewhere: false,
            originals: Ok(()),
            refused: None,
        }
    }

    #[test]
    fn healthy_change_proceeds() {
        let f =
            PreflightFacts { per_tweak: vec![tf("game_mode", true, Status::NotApplied, false)], ..Default::default() };
        let c = evaluate(&f);
        assert!(can_proceed(&c));
        assert!(blocked_tweaks(&c).is_empty());
    }

    /// The window is never elevated (A2): a change that needs administrator
    /// rights must not be blocked or skipped here; the helper makes it.
    #[test]
    fn admin_changes_are_not_blocked_in_the_unelevated_window() {
        let t = tf("hags", true, Status::NotApplied, false);
        let c = evaluate(&PreflightFacts { per_tweak: vec![t], ..Default::default() });
        assert!(can_proceed(&c), "{c:?}");
        assert!(blocked_tweaks(&c).is_empty(), "{c:?}");
    }

    #[test]
    fn repeated_backup_entries_warn_but_never_block() {
        let f = PreflightFacts { backup_repeated: vec!["power_plan.previous".into()], ..Default::default() };
        let checks = evaluate(&f);
        let w = checks.iter().find(|c| c.title == "Backup file has repeated entries").expect("warned");
        assert_eq!(w.level, CheckLevel::Warn);
        assert!(w.detail.contains("one entry") && w.detail.contains("power_plan.previous"));
        assert!(!checks.iter().any(|c| c.level == CheckLevel::Block));
        // A damaged file blocks and the warning isn't shown on top of it.
        let f = PreflightFacts { backup_damaged: Some("damaged".into()), ..f };
        assert!(!evaluate(&f).iter().any(|c| c.level == CheckLevel::Warn));
        assert!(repeated_detail(&["a".into(), "b".into()]).contains("2 entries"));
    }

    #[test]
    fn unusable_backups_block_everything() {
        for f in [
            PreflightFacts { backup_read_only: true, ..Default::default() },
            PreflightFacts { backup_unreadable: true, ..Default::default() },
            PreflightFacts { backup_damaged: Some("damaged".into()), ..Default::default() },
            PreflightFacts { data_dir_writable: Err("denied".into()), ..Default::default() },
        ] {
            let c = evaluate(&f);
            assert!(!can_proceed(&c), "{f:?}");
            assert_eq!(c[0].level, CheckLevel::Block, "worst first");
        }
    }

    /// The protected backup (machine-wide originals) counts too. One that was
    /// never made isn't a problem: a new PC isn't blocked.
    #[test]
    fn an_unusable_protected_backup_blocks_everything() {
        let b = Backup { machine_blocked: Some("machine-backup.json is damaged".into()), ..Default::default() };
        let c = evaluate(&backup_facts(&b));
        assert!(!can_proceed(&c), "{c:?}");
        assert_eq!(c[0].detail, "machine-backup.json is damaged", "the reason Revert everything gives");
        assert!(can_proceed(&evaluate(&backup_facts(&Backup::default()))));
    }

    /// One change that would be refused is skipped with the reason; the rest goes on.
    fn assert_only_blocks(id: &'static str, refused: Option<Refusal>, why: &str) {
        let t = TweakFacts { refused, ..tf(id, true, Status::NotApplied, false) };
        let per_tweak = vec![t, tf("hags", true, Status::NotApplied, false)];
        let c = evaluate(&PreflightFacts { per_tweak, ..Default::default() });
        assert!(can_proceed(&c), "{c:?}");
        assert_eq!(blocked_tweaks(&c), [id]);
        assert_eq!(block_reason(&c, id).as_deref(), Some(why));
    }

    #[test]
    fn another_accounts_settings_are_skipped_with_the_reason() {
        let (b, mut io) = (Backup::default(), corrections::tests::active_plan(1));
        assert_eq!(refusal(&mut io, "game_mode", false, &b), None);
        assert_eq!(refusal(&mut io, "hags", true, &b), None, "machine-wide");
        assert_only_blocks("game_mode", refusal(&mut io, "game_mode", true, &b), util::OTHER_ACCOUNT);
    }

    #[test]
    fn a_correction_made_in_another_power_plan_is_skipped_with_the_reason() {
        use corrections::{tests::active_plan, BOOST, EPP};
        let mut b = Backup::default();
        corrections::apply(&mut active_plan(1), &mut b, BOOST, |_| Ok(())).unwrap();
        assert_eq!(refusal(&mut active_plan(1), BOOST, false, &b), None, "the plan it was made in");
        assert_eq!(refusal(&mut active_plan(2), EPP, false, &b), None, "never changed by Warden");
        assert_only_blocks(BOOST, refusal(&mut active_plan(2), BOOST, false, &b), corrections::OTHER_PLAN);
    }

    #[test]
    fn per_tweak_blocks_and_warnings() {
        let mut unreadable = tf("nagle_off", true, Status::NotApplied, false);
        unreadable.originals = Err("REG_EXPAND_SZ".into());
        let f = PreflightFacts {
            per_tweak: vec![
                unreadable,
                tf("nic_eee_off", true, Status::Unsupported, false),
                tf("game_dvr_off", true, Status::Unknown, false),
                tf("game_mode", true, Status::NotApplied, true),
                tf("hags", false, Status::Unsupported, true),
                tf("windowed_opt", false, Status::Unknown, true),
                tf("power_plan", false, Status::Applied, false),
            ],
            ..Default::default()
        };
        let c = evaluate(&f);
        assert!(can_proceed(&c), "per-tweak problems skip that tweak only");
        let blocked = blocked_tweaks(&c);
        for id in ["nagle_off", "nic_eee_off", "game_dvr_off"] {
            assert!(blocked.contains(&id), "{id}");
        }
        assert!(c.iter().any(|x| x.tweak == Some("game_mode") && x.level == CheckLevel::Warn), "external change");
        let other = TweakFacts { elsewhere: true, ..tf("nagle_off", true, Status::NotApplied, true) };
        let on_other = evaluate(&PreflightFacts { per_tweak: vec![other], ..Default::default() });
        assert!(on_other.iter().all(|x| x.level == CheckLevel::Ok), "set on another adapter: {on_other:?}");
        for id in ["hags", "windowed_opt"] {
            assert!(!blocked.contains(&id), "{id}: undoing works from Warden's record, whatever it reads now");
        }
        assert!(c.iter().any(|x| x.tweak == Some("power_plan") && x.title.contains("left as is")));
    }
}
