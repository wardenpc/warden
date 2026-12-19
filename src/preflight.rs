//! Pre-optimization safety check (v0.5).
//!
//! Before a profile switch or a bulk change, Warden checks that it can back up
//! and restore what it is about to change. `gather` reads (never writes the
//! registry; it only creates and deletes one temporary file in Warden's own
//! data folder to prove it is writable). `evaluate` is pure and tested.

use crate::backup::Backup;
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
    /// Only checked for applies (a revert restores recorded values).
    pub originals: Result<(), String>,
}

impl Default for PreflightFacts {
    fn default() -> Self {
        PreflightFacts {
            backup_read_only: false,
            backup_unreadable: false,
            backup_damaged: None,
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
    PreflightFacts {
        backup_read_only: b.read_only,
        backup_unreadable: b.unreadable,
        backup_damaged: b.damaged.then(|| crate::backup::damaged_message(&crate::backup::backup_path())),
        backup_repeated: b.repeated_extras.clone(),
        data_dir_writable: probe_writable(),
        per_tweak: changes
            .iter()
            .filter_map(|c| {
                let t = catalogue.iter().find(|t| t.id == c.id)?;
                Some(TweakFacts {
                    id: t.id,
                    name: t.name,
                    apply: c.apply,
                    status: tweaks::status(t.id),
                    warden_owned: tweaks::has_backup(t.id),
                    originals: if c.apply { tweaks::originals_readable(t.id) } else { Ok(()) },
                })
            })
            .collect(),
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
        match t.status {
            Status::Unsupported => out.push(one(
                CheckLevel::Block,
                format!("{}: not supported on this PC", t.name),
                "No hardware here offers this setting.".into(),
            )),
            Status::Unknown => out.push(one(
                CheckLevel::Block,
                format!("{}: current state unreadable", t.name),
                "Warden won't change a setting it can't verify afterwards.".into(),
            )),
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
                "Warden didn't change it, so there is nothing of Warden's to restore.".into(),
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
            e.lines().next().unwrap_or("unknown error").trim()
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tf(id: &'static str, apply: bool, status: Status, owned: bool) -> TweakFacts {
        TweakFacts { id, name: id, apply, status, warden_owned: owned, originals: Ok(()) }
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

    #[test]
    fn per_tweak_blocks_and_warnings() {
        let mut unreadable = tf("nagle_off", true, Status::NotApplied, false);
        unreadable.originals = Err("REG_EXPAND_SZ".into());
        let f = PreflightFacts {
            per_tweak: vec![
                unreadable,
                tf("nic_eee_off", true, Status::Unsupported, false),
                tf("game_dvr_off", true, Status::Unknown, false),
                tf("game_mode", false, Status::NotApplied, true),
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
        assert!(c.iter().any(|x| x.tweak == Some("power_plan") && x.title.contains("left as is")));
    }
}
