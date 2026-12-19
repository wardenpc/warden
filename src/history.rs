//! Append-only optimization history (%LOCALAPPDATA%\Warden\history.json).
//!
//! Every change Warden makes (tweaks, DNS, per-game CPU priority, startup
//! switches) is recorded here with human-readable original / new values.
//! History is best-effort: a failure to read or write it never affects the
//! underlying operation. The backups in backup.json / dns_backup.json remain
//! the source of truth for undo; history only points at them.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::backup::Backup;
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryStatus {
    /// Change is in effect.
    Applied,
    /// Change was undone.
    Restored,
    /// An undo was attempted and failed (see `note`).
    RestoreFailed,
    /// Superseded/unknown (e.g. backup no longer present).
    Inactive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ChangeKind {
    Tweak,
    Dns,
    GamePriority,
    Startup,
}

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub id: u64,
    /// Unix seconds.
    pub timestamp: u64,
    pub kind: ChangeKind,
    /// Tweak id, exe name, startup entry id, or "dns".
    pub target_id: String,
    pub name: String,
    pub description: String,
    /// Human-readable original value(s).
    pub original: String,
    /// Human-readable new value(s).
    pub new_value: String,
    pub admin: bool,
    pub status: HistoryStatus,
    /// True while a backup exists that can undo this entry.
    pub restorable: bool,
    /// Last restore error or extra info.
    pub note: Option<String>,
    /// Unix seconds of the restore, if restored.
    pub restored_at: Option<u64>,
}

// ---------------------------------------------------------------------------
// Storage format (private mirror of the public types; tolerant of old/new files)
// ---------------------------------------------------------------------------

/// Keep at most this many entries; the oldest finished ones are dropped first.
const MAX_ENTRIES: usize = 2000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
enum StoredKind {
    #[default]
    Tweak,
    Dns,
    GamePriority,
    Startup,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
enum StoredStatus {
    #[default]
    Applied,
    Restored,
    RestoreFailed,
    Inactive,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct StoredEntry {
    id: u64,
    timestamp: u64,
    kind: StoredKind,
    target_id: String,
    name: String,
    description: String,
    original: String,
    new_value: String,
    admin: bool,
    status: StoredStatus,
    restorable: bool,
    note: Option<String>,
    restored_at: Option<u64>,
}

/// Current history.json format. v0.3 files have no `version` (read as 0).
const HISTORY_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct HistoryFile {
    version: u32,
    /// Written by a newer Warden: never saved over.
    #[serde(skip)]
    read_only: bool,
    /// Exists but couldn't be read (e.g. locked): never saved over.
    #[serde(skip)]
    unreadable: bool,
    next_id: u64,
    /// Oldest first (append order).
    entries: Vec<StoredEntry>,
}

impl From<ChangeKind> for StoredKind {
    fn from(k: ChangeKind) -> Self {
        match k {
            ChangeKind::Tweak => StoredKind::Tweak,
            ChangeKind::Dns => StoredKind::Dns,
            ChangeKind::GamePriority => StoredKind::GamePriority,
            ChangeKind::Startup => StoredKind::Startup,
        }
    }
}

impl From<StoredKind> for ChangeKind {
    fn from(k: StoredKind) -> Self {
        match k {
            StoredKind::Tweak => ChangeKind::Tweak,
            StoredKind::Dns => ChangeKind::Dns,
            StoredKind::GamePriority => ChangeKind::GamePriority,
            StoredKind::Startup => ChangeKind::Startup,
        }
    }
}

impl From<StoredStatus> for HistoryStatus {
    fn from(s: StoredStatus) -> Self {
        match s {
            StoredStatus::Applied => HistoryStatus::Applied,
            StoredStatus::Restored => HistoryStatus::Restored,
            StoredStatus::RestoreFailed => HistoryStatus::RestoreFailed,
            StoredStatus::Inactive => HistoryStatus::Inactive,
        }
    }
}

/// Serializes load-modify-save cycles inside this process.
static LOCK: Mutex<()> = Mutex::new(());

fn with_lock<R>(f: impl FnOnce() -> R) -> R {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    f()
}

fn now_unix() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn history_path() -> PathBuf {
    util::data_dir().join("history.json")
}

/// The DNS backup in use: the protected copy once the protected store is set
/// up, else Warden 0.6's per-user copy.
fn dns_backup_path() -> PathBuf {
    if !matches!(crate::protected::store_state(), Ok(false)) {
        crate::protected::store_dir().join(crate::net_dns::DNS_FILE)
    } else {
        crate::net_dns::legacy_backup_path()
    }
}

/// Load the history. Never panics.
/// - Missing => empty.
/// - Corrupt => a timestamped `history.corrupt-<unix>.json` copy is kept
///   (never overwriting an earlier copy) and an empty history is returned.
/// - Written by a newer Warden => read-only (saves refused), even if this
///   version can't parse all of it.
fn load_from(path: &Path) -> HistoryFile {
    let bytes = match crate::safe_fs::read_data_file(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return HistoryFile::default(),
        // Locked or access denied: an empty history must never be saved over
        // the real one (same rule as backup.json).
        Err(_) => return HistoryFile { unreadable: true, ..HistoryFile::default() },
    };
    let text = match String::from_utf8(bytes) {
        Ok(t) => crate::backup::strip_bom(t),
        Err(e) => {
            crate::backup::preserve_damaged_once(path, e.as_bytes());
            return HistoryFile::default();
        }
    };
    if text.trim().is_empty() {
        return HistoryFile::default();
    }
    let newer = crate::backup::file_version(&text).is_some_and(|v| v > HISTORY_VERSION as u64);
    match serde_json::from_str::<HistoryFile>(&text) {
        Ok(mut h) => {
            // Repair the id counter if the file was edited by hand.
            let max = h.entries.iter().map(|e| e.id).max().unwrap_or(0);
            if h.next_id <= max {
                h.next_id = max.saturating_add(1);
            }
            h.read_only = newer;
            h
        }
        Err(_) if newer => HistoryFile { read_only: true, ..HistoryFile::default() },
        Err(_) => {
            crate::backup::preserve_damaged_once(path, text.as_bytes());
            HistoryFile::default()
        }
    }
}

/// Atomic write: temp file in the same directory, then rename over.
fn save_to(path: &Path, h: &HistoryFile) -> Result<(), String> {
    if h.unreadable {
        return Err(format!(
            "Warden couldn't read its history file (another program may be using it), so it wasn't changed. \
             Check {} if this keeps happening",
            path.display()
        ));
    }
    if h.read_only {
        return Err("History was written by a newer version of Warden and won't be overwritten".into());
    }
    let mut out = h.clone();
    out.version = out.version.max(HISTORY_VERSION);
    let json = serde_json::to_string_pretty(&out).map_err(|e| format!("history encode: {e}"))?;
    crate::safe_fs::replace_file(path, json.as_bytes()).map_err(|e| format!("history save: {e}"))
}

fn same_target(e: &StoredEntry, kind: StoredKind, target: &str) -> bool {
    e.kind == kind && e.target_id.eq_ignore_ascii_case(target)
}

fn is_active(s: StoredStatus) -> bool {
    matches!(s, StoredStatus::Applied | StoredStatus::RestoreFailed)
}

/// Pure: append an Applied entry; older active entries for the same target are
/// marked Inactive (superseded). Returns the new id.
#[allow(clippy::too_many_arguments)]
fn push_applied(
    h: &mut HistoryFile,
    now: u64,
    kind: ChangeKind,
    target_id: &str,
    name: &str,
    description: &str,
    original: &str,
    new_value: &str,
    admin: bool,
    restorable: bool,
) -> u64 {
    if crate::helper::sealed() {
        crate::helper::sink(crate::helper::HistoryEvent::Applied {
            kind,
            target_id: target_id.into(),
            name: name.into(),
            description: description.into(),
            original: original.into(),
            new_value: new_value.into(),
            admin,
            restorable,
        });
        return 0;
    }
    let kind = StoredKind::from(kind);
    let id = h.next_id.max(1);
    h.next_id = id.saturating_add(1);
    for e in h.entries.iter_mut() {
        if same_target(e, kind, target_id) && is_active(e.status) {
            e.status = StoredStatus::Inactive;
            e.note = Some(format!("Superseded by change #{id}"));
        }
    }
    h.entries.push(StoredEntry {
        id,
        timestamp: now,
        kind,
        target_id: target_id.to_string(),
        name: name.to_string(),
        description: description.to_string(),
        original: original.to_string(),
        new_value: new_value.to_string(),
        admin,
        status: StoredStatus::Applied,
        restorable,
        note: None,
        restored_at: None,
    });
    // Trim: drop the oldest finished entries first, never active ones.
    while h.entries.len() > MAX_ENTRIES {
        match h.entries.iter().position(|e| !is_active(e.status)) {
            Some(i) => {
                h.entries.remove(i);
            }
            None => break,
        }
    }
    id
}

/// Pure: apply a restore result to the newest active entry for the target.
/// On success every active entry for the target is marked Restored (the undo
/// returns to the original state, which covers all of them).
fn apply_restore(h: &mut HistoryFile, now: u64, kind: ChangeKind, target_id: &str, result: &Result<(), String>) {
    let kind = StoredKind::from(kind);
    match result {
        Ok(()) => {
            for e in h.entries.iter_mut().filter(|e| same_target(e, kind, target_id) && is_active(e.status)) {
                e.status = StoredStatus::Restored;
                e.restored_at = Some(now);
                e.note = None;
            }
        }
        Err(err) => {
            if let Some(e) = h.entries.iter_mut().rev().find(|e| same_target(e, kind, target_id) && is_active(e.status))
            {
                e.status = StoredStatus::RestoreFailed;
                e.note = Some(err.clone());
            }
        }
    }
}

/// Record a change that is now in effect. Returns the entry id (0 if history
/// could not be saved; the change itself is unaffected).
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_applied(
    kind: ChangeKind,
    target_id: &str,
    name: &str,
    description: &str,
    original: &str,
    new_value: &str,
    admin: bool,
    restorable: bool,
) -> u64 {
    with_lock(|| {
        let path = history_path();
        let mut h = load_from(&path);
        let id = push_applied(
            &mut h,
            now_unix(),
            kind,
            target_id,
            name,
            description,
            original,
            new_value,
            admin,
            restorable,
        );
        match save_to(&path, &h) {
            Ok(()) => id,
            Err(_) => 0,
        }
    })
}

/// Record the outcome of an undo for (kind, target). No-op if there is no
/// active history entry for it. Never fails.
pub(crate) fn record_restore(kind: ChangeKind, target_id: &str, result: &Result<(), String>) {
    if crate::helper::sealed() {
        crate::helper::sink(crate::helper::HistoryEvent::Restore {
            kind,
            target_id: target_id.into(),
            result: result.clone(),
        });
        return;
    }
    with_lock(|| {
        let path = history_path();
        let mut h = load_from(&path);
        let before = h.clone();
        apply_restore(&mut h, now_unix(), kind, target_id, result);
        if h != before {
            let _ = save_to(&path, &h);
        }
    })
}

/// Description of the entries the clean migration records (`crate::legacy`).
const MIGRATION_DESCRIPTION: &str = "Change made by an older version of Warden, checked when updating.";

/// Pure: append a finished entry (never restorable) with `status` and `note`.
/// With `supersede_until`, active entries for the same target made at or
/// before that time are marked Inactive first, pointing at the new entry
/// (the migration's own entries are never marked: a failed one must stay
/// failed until a retry records its new result).
#[allow(clippy::too_many_arguments)]
fn push_finished(
    h: &mut HistoryFile,
    now: u64,
    kind: ChangeKind,
    target_id: &str,
    name: &str,
    original: &str,
    new_value: &str,
    status: HistoryStatus,
    note: &str,
    supersede_until: Option<u64>,
) -> u64 {
    let kind = StoredKind::from(kind);
    let id = h.next_id.max(1);
    h.next_id = id.saturating_add(1);
    if let Some(until) = supersede_until {
        for e in h.entries.iter_mut() {
            if same_target(e, kind, target_id)
                && is_active(e.status)
                && e.timestamp <= until
                && e.description != MIGRATION_DESCRIPTION
            {
                e.status = StoredStatus::Inactive;
                e.note = Some(format!("Handled when updating from an older version of Warden (see #{id})"));
            }
        }
    }
    let status = match status {
        HistoryStatus::Restored => StoredStatus::Restored,
        HistoryStatus::RestoreFailed => StoredStatus::RestoreFailed,
        HistoryStatus::Applied | HistoryStatus::Inactive => StoredStatus::Inactive,
    };
    h.entries.push(StoredEntry {
        id,
        timestamp: now,
        kind,
        target_id: target_id.to_string(),
        name: name.to_string(),
        description: MIGRATION_DESCRIPTION.to_string(),
        original: original.to_string(),
        new_value: new_value.to_string(),
        admin: false,
        status,
        restorable: false,
        note: (!note.is_empty()).then(|| note.to_string()),
        restored_at: (status == StoredStatus::Restored).then_some(now),
    });
    while h.entries.len() > MAX_ENTRIES {
        match h.entries.iter().position(|e| !is_active(e.status)) {
            Some(i) => {
                h.entries.remove(i);
            }
            None => break,
        }
    }
    id
}

/// An informational History entry (finished, never restorable). In the
/// administrator helper it goes to the reply like every History record.
pub(crate) fn record_note(kind: ChangeKind, target_id: &str, name: &str, note: &str) {
    if crate::helper::sealed() {
        crate::helper::sink(crate::helper::HistoryEvent::Note {
            kind,
            target_id: target_id.into(),
            name: name.into(),
            note: note.into(),
        });
        return;
    }
    with_lock(|| {
        let path = history_path();
        let mut h = load_from(&path);
        push_finished(&mut h, now_unix(), kind, target_id, name, "", "", HistoryStatus::Inactive, note, None);
        let _ = save_to(&path, &h);
    })
}

/// The clean migration's result for one record of an older Warden version
/// (`crate::legacy`): restored, left (with why) or failed. Earlier active
/// entries for the same target made before the records were set aside
/// (`set_aside_at`) are marked as handled, since their backups are gone.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record_migration(
    kind: ChangeKind,
    target_id: &str,
    name: &str,
    original: &str,
    result: &str,
    status: HistoryStatus,
    set_aside_at: u64,
) {
    if crate::helper::sealed() {
        return;
    }
    with_lock(|| {
        let path = history_path();
        let mut h = load_from(&path);
        let new_value = if status == HistoryStatus::Restored { result } else { "" };
        push_finished(
            &mut h,
            now_unix(),
            kind,
            target_id,
            name,
            original,
            new_value,
            status,
            result,
            Some(set_aside_at),
        );
        let _ = save_to(&path, &h);
    })
}

/// Pure: the latest result the clean migration recorded for this record
/// (same kind, target and name, at or after `set_aside_at`) says it is done:
/// restored, left by rule or nothing to undo. A failed one is not.
fn migration_resolved_in(h: &HistoryFile, kind: ChangeKind, target_id: &str, name: &str, set_aside_at: u64) -> bool {
    let kind = StoredKind::from(kind);
    h.entries
        .iter()
        .rev()
        .find(|e| {
            same_target(e, kind, target_id)
                && e.name == name
                && e.description == MIGRATION_DESCRIPTION
                && e.timestamp >= set_aside_at
        })
        .is_some_and(|e| e.status != StoredStatus::RestoreFailed)
}

/// The clean migration already recorded a final result for this record
/// (review F2: its removal from `legacy-backup.json` may not have been saved).
/// An unreadable History file counts as no: the record is then checked again
/// against the live system, which never writes an untrusted value.
pub(crate) fn migration_resolved(kind: ChangeKind, target_id: &str, name: &str, set_aside_at: u64) -> bool {
    with_lock(|| migration_resolved_in(&load_from(&history_path()), kind, target_id, name, set_aside_at))
}

/// Read-only: every GamePriority entry plus the id counter, as evidence for
/// the v0.3 → v0.4 priority migration (plan 2.G). A missing or damaged file
/// yields no entries (→ "Ownership unclear", never a wrong owner).
pub(crate) fn priority_evidence() -> crate::priority::ownership::HistoryEvidence {
    evidence_from(&with_lock(|| load_from(&history_path())))
}

fn evidence_from(h: &HistoryFile) -> crate::priority::ownership::HistoryEvidence {
    use crate::priority::ownership::{Evidence, HistStatus, HistoryEvidence};
    HistoryEvidence {
        next_id: h.next_id,
        entries: h
            .entries
            .iter()
            .filter(|e| e.kind == StoredKind::GamePriority)
            .map(|e| Evidence {
                id: e.id,
                target: e.target_id.clone(),
                status: match e.status {
                    StoredStatus::Applied => HistStatus::Applied,
                    StoredStatus::Restored => HistStatus::Restored,
                    StoredStatus::RestoreFailed => HistStatus::RestoreFailed,
                    StoredStatus::Inactive => HistStatus::Inactive,
                },
                original: e.original.clone(),
                new_value: e.new_value.clone(),
            })
            .collect(),
    }
}

// ---------------------------------------------------------------------------
// Backup presence (decides whether an entry can still be undone)
// ---------------------------------------------------------------------------

#[derive(Default)]
struct BackupState {
    /// Lowercased tweak ids with a backup.
    tweaks: HashSet<String>,
    dns: bool,
    /// Lowercased exe names with a Warden priority entry.
    priorities: HashSet<String>,
    /// Startup entry ids (lowercased) with a backed-up StartupApproved value.
    startup: HashSet<String>,
    /// The backup can't be read whole right now (`Backup::restore_blocker`):
    /// a missing record means nothing, so active entries stay as they are.
    blocked: Option<String>,
}

impl BackupState {
    fn read() -> Self {
        let b = Backup::load();
        BackupState {
            blocked: b.restore_blocker(),
            tweaks: b.tweaks.keys().map(|k| k.to_ascii_lowercase()).collect(),
            dns: crate::net_dns::has_dns_backup(),
            priorities: crate::priority::managed_exes(&b).into_iter().collect(),
            startup: crate::startup::backed_up_ids(&b).into_iter().map(|s| s.to_lowercase()).collect(),
        }
    }

    fn has(&self, kind: StoredKind, target: &str) -> bool {
        match kind {
            StoredKind::Tweak => self.tweaks.contains(&target.to_ascii_lowercase()),
            StoredKind::Dns => self.dns,
            StoredKind::GamePriority => self.priorities.contains(&target.to_ascii_lowercase()),
            StoredKind::Startup => self.startup.contains(&target.to_lowercase()),
        }
    }
}

/// Pure: public view of a stored entry given which backups still exist.
/// Active entries whose backup is gone become Inactive (not restorable).
fn effective(e: &StoredEntry, state: &BackupState) -> HistoryEntry {
    let mut status = HistoryStatus::from(e.status);
    let mut note = e.note.clone();
    let mut restorable = false;
    if is_active(e.status) && crate::repair::is_history_id(&e.target_id) {
        // Repairs are one-way: there is never a backup, and that's expected.
        note = Some(note.unwrap_or_else(|| "Can't be undone.".into()));
    } else if is_active(e.status) && crate::display_modes::is_history_id(&e.target_id) {
        note = Some(note.unwrap_or_else(|| "Change it back on Gaming & Display > Resolution.".into()));
    } else if is_active(e.status) && crate::debloat::is_app_id(&e.target_id) {
        note = Some(note.unwrap_or_else(|| "Reinstall it from the Microsoft Store to get it back.".into()));
    } else if is_active(e.status) && e.restorable && state.blocked.is_some() {
        // Not "no longer present": the backup can't be read whole. The entry
        // stays as it is; Restore is offered and refuses with the reason.
        restorable = true;
        let paused = "Warden's backup can't be read right now, so this can't be undone yet (Restore shows why)";
        note = Some(match note {
            Some(n) => format!("{n} ({paused})"),
            None => format!("{paused}."),
        });
    } else if is_active(e.status) {
        if e.restorable && state.has(e.kind, &e.target_id) {
            restorable = true;
        } else {
            status = HistoryStatus::Inactive;
            note = Some(match note {
                Some(n) => format!("{n} (backup no longer present)"),
                None => "Backup no longer present. The change may have been undone elsewhere".into(),
            });
        }
    }
    HistoryEntry {
        id: e.id,
        timestamp: e.timestamp,
        kind: e.kind.into(),
        target_id: e.target_id.clone(),
        name: e.name.clone(),
        description: e.description.clone(),
        original: e.original.clone(),
        new_value: e.new_value.clone(),
        admin: e.admin,
        status,
        restorable,
        note,
        restored_at: e.restored_at,
    }
}

fn list_with(h: &HistoryFile, state: &BackupState) -> Vec<HistoryEntry> {
    h.entries.iter().rev().map(|e| effective(e, state)).collect()
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/// Newest first.
pub fn list() -> Vec<HistoryEntry> {
    let h = with_lock(|| load_from(&history_path()));
    list_with(&h, &BackupState::read())
}

fn can_revert(e: &HistoryEntry) -> bool {
    e.restorable && matches!(e.status, HistoryStatus::Applied | HistoryStatus::RestoreFailed)
}

/// Undo one entry (dispatches to tweaks / net_dns / game priority / startup).
pub fn revert(entry_id: u64) -> Result<(), String> {
    let entry =
        list().into_iter().find(|e| e.id == entry_id).ok_or_else(|| format!("History entry #{entry_id} not found"))?;
    // A backup that can't be read whole: stop and say why (never "no backup").
    if let Some(reason) = crate::backup::restores_blocked() {
        return Err(reason);
    }
    if !can_revert(&entry) {
        return Err(match entry.status {
            HistoryStatus::Restored => "This change was already undone".into(),
            _ => "This change can no longer be undone (no backup available)".into(),
        });
    }
    dispatch_revert(&entry)
}

/// The undo functions record their own outcome in history.
fn dispatch_revert(e: &HistoryEntry) -> Result<(), String> {
    match e.kind {
        ChangeKind::Tweak => crate::elevated::revert_tweak(&e.target_id),
        ChangeKind::Dns => crate::elevated::restore_dns(),
        ChangeKind::GamePriority => crate::elevated::remove_game_priority(&e.target_id),
        ChangeKind::Startup => crate::elevated::restore_startup(&e.target_id),
    }
}

/// Undo every entry still Applied & restorable. (label, result) per entry.
/// A backup that can't be read whole stops it with one error, never an empty
/// "nothing to restore".
pub fn revert_all() -> Vec<(String, Result<(), String>)> {
    if let Some(reason) = crate::backup::restores_blocked() {
        return vec![("Warden's backup".into(), Err(reason))];
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for e in list().into_iter().filter(can_revert) {
        // One undo per target (the newest entry).
        if !seen.insert((StoredKind::from(e.kind), e.target_id.to_lowercase())) {
            continue;
        }
        let r = dispatch_revert(&e);
        out.push((e.name.clone(), r));
    }
    out
}

/// Pure: does this JSON text have the same key twice in any one object
/// (compared after unescaping)? Text that isn't JSON: false.
fn has_repeated_keys(text: &str) -> bool {
    use serde::de::{Deserializer, MapAccess, SeqAccess, Visitor};
    struct Any;
    impl<'de> Visitor<'de> for Any {
        type Value = bool;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("any JSON value")
        }
        fn visit_bool<E>(self, _: bool) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_i64<E>(self, _: i64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_u64<E>(self, _: u64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_f64<E>(self, _: f64) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_str<E>(self, _: &str) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_unit<E>(self) -> Result<bool, E> {
            Ok(false)
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut s: A) -> Result<bool, A::Error> {
            let mut found = false;
            while let Some(v) = s.next_element_seed(Seed)? {
                found |= v;
            }
            Ok(found)
        }
        fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<bool, A::Error> {
            let mut seen = std::collections::HashSet::new();
            let mut found = false;
            while let Some(k) = m.next_key::<String>()? {
                found |= !seen.insert(k);
                found |= m.next_value_seed(Seed)?;
            }
            Ok(found)
        }
    }
    struct Seed;
    impl<'de> serde::de::DeserializeSeed<'de> for Seed {
        type Value = bool;
        fn deserialize<D: Deserializer<'de>>(self, d: D) -> Result<bool, D::Error> {
            d.deserialize_any(Any)
        }
    }
    let mut de = serde_json::Deserializer::from_str(text);
    de.deserialize_any(Any).unwrap_or(false)
}

/// The History export (audit V1): history and the backup files as JSON, with
/// personal details replaced in every string (keys included): the user
/// profile part of paths, GUIDs (adapter and device ids, numbered so the same
/// GUID keeps the same number) and local network addresses. Returns the text
/// and a suggested file name; the caller asks where to save it.
pub fn export_document() -> Result<(String, String), String> {
    let h = with_lock(|| load_from(&history_path()));
    let t = local_time();
    let read_json = |p: PathBuf| -> serde_json::Value {
        match std::fs::read_to_string(&p) {
            // A key twice in one object would collapse to one value as JSON,
            // hiding what the file says: export such a file as its text.
            Ok(s) if has_repeated_keys(&s) => serde_json::Value::String(s),
            Ok(s) => serde_json::from_str(&s).unwrap_or(serde_json::Value::String(s)),
            Err(_) => serde_json::Value::Null,
        }
    };
    let mut doc = serde_json::json!({
        "generated_at": format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            t.year, t.month, t.day, t.hour, t.minute, t.second
        ),
        "generated_at_unix": now_unix(),
        "app": "Warden",
        "version": env!("CARGO_PKG_VERSION"),
        "note": "Personal details are replaced: the user profile folder by %USERPROFILE%, GUIDs by {guid-N} \
                 and local network addresses by (local address). This file can't be imported back.",
        "history": h.entries,
        "backup": read_json(crate::backup::file_path()),
        "machine_backup": read_json(crate::backup::machine_file_path()),
        "dns_backup": read_json(dns_backup_path()),
    });
    let profile = std::env::var("USERPROFILE").ok();
    let mut guids = Vec::new();
    redact_value(&mut doc, profile.as_deref(), &mut guids);
    let json = serde_json::to_string_pretty(&doc).map_err(|e| format!("Could not encode export: {e}"))?;
    let name = format!(
        "Warden-history-{:04}{:02}{:02}-{:02}{:02}{:02}.json",
        t.year, t.month, t.day, t.hour, t.minute, t.second
    );
    Ok((json, name))
}

fn redact_value(v: &mut serde_json::Value, profile: Option<&str>, guids: &mut Vec<String>) {
    use serde_json::Value;
    match v {
        Value::String(s) => *s = redact_text(s, profile, guids),
        Value::Array(a) => a.iter_mut().for_each(|x| redact_value(x, profile, guids)),
        Value::Object(o) => {
            let old = std::mem::take(o);
            for (k, mut x) in old {
                redact_value(&mut x, profile, guids);
                o.insert(redact_text(&k, profile, guids), x);
            }
        }
        _ => {}
    }
}

/// Pure (tested): one string with personal details replaced.
fn redact_text(s: &str, profile: Option<&str>, guids: &mut Vec<String>) -> String {
    let mut s = s.to_string();
    // 1. This user's profile folder, any case.
    if let Some(p) = profile.map(|p| p.trim_end_matches('\\')).filter(|p| p.len() > 3) {
        s = replace_ci(&s, p, "%USERPROFILE%");
    }
    // 2. Any other "\Users\<name>\" folder (another account, a short path).
    s = replace_users_segment(&s);
    // 3. GUIDs, numbered per export.
    s = replace_guids(&s, guids);
    // 4. Local network addresses.
    crate::net_history::mask_local_addresses(&s)
}

fn replace_ci(s: &str, needle: &str, with: &str) -> String {
    let (ls, ln) = (s.to_ascii_lowercase(), needle.to_ascii_lowercase());
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(pos) = ls[i..].find(&ln) {
        out.push_str(&s[i..i + pos]);
        out.push_str(with);
        i += pos + ln.len();
    }
    out.push_str(&s[i..]);
    out
}

fn replace_users_segment(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while let Some(pos) = lower[i..].find("\\users\\") {
        let name_start = i + pos + "\\users\\".len();
        let name_len = s[name_start..].find(['\\', '"', '/']).unwrap_or(s.len() - name_start);
        let name = &s[name_start..name_start + name_len];
        out.push_str(&s[i..name_start]);
        let public = ["public", "default", "all users"].contains(&name.to_ascii_lowercase().as_str());
        out.push_str(if public || name.is_empty() { name } else { "(user)" });
        i = name_start + name_len;
    }
    out.push_str(&s[i..]);
    out
}

fn replace_guids(s: &str, guids: &mut Vec<String>) -> String {
    const SHAPE: [usize; 5] = [8, 4, 4, 4, 12];
    let b = s.as_bytes();
    let mut out = String::with_capacity(s.len());
    let (mut i, mut copied) = (0, 0);
    while i + 36 <= b.len() {
        let mut pos = i;
        let ok = SHAPE.iter().enumerate().all(|(n, len)| {
            let part = b[pos..pos + len].iter().all(u8::is_ascii_hexdigit);
            pos += len;
            let dash = n == 4 || b.get(pos) == Some(&b'-');
            pos += usize::from(n < 4);
            part && dash
        });
        let bounded = (i == 0 || !b[i - 1].is_ascii_hexdigit()) && b.get(i + 36).is_none_or(|c| !c.is_ascii_hexdigit());
        if ok && bounded {
            let g = s[i..i + 36].to_ascii_lowercase();
            let n = guids.iter().position(|x| *x == g).unwrap_or_else(|| {
                guids.push(g);
                guids.len() - 1
            });
            out.push_str(&s[copied..i]);
            out.push_str(&format!("guid-{}", n + 1));
            i += 36;
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[copied..]);
    out
}

/// (label, value) rows describing backup files: paths, sizes, entry counts.
pub fn backup_info() -> Vec<(String, String)> {
    let mut rows = Vec::new();
    rows.push(("Data folder".to_string(), util::data_dir().display().to_string()));

    // backup.json
    let bp = crate::backup::file_path();
    rows.push(("backup.json".into(), file_summary(&bp)));
    if bp.exists() || crate::backup::machine_file_path().exists() {
        let b = Backup::load();
        let reg_values: usize = b.tweaks.values().map(Vec::len).sum();
        rows.push((
            "  Tweaks backed up".into(),
            format!("{} tweak(s), {} registry value(s)", b.tweaks.len(), reg_values),
        ));
        rows.push(("  Game priorities".into(), b.priority.entries.len().to_string()));
        rows.push(("  Startup switches backed up".into(), crate::startup::backed_up_ids(&b).len().to_string()));
    }

    // protected store (machine-wide changes)
    rows.push(("Protected folder".to_string(), crate::protected::store_dir().display().to_string()));
    rows.push(("machine-backup.json".into(), file_summary(&crate::backup::machine_file_path())));

    // dns_backup.json
    let dp = dns_backup_path();
    rows.push(("DNS backup".into(), file_summary(&dp)));
    if let Some(old) = crate::net_dns::ignored_legacy_backup() {
        rows.push((
            "Old DNS backup".into(),
            format!(
                "{} (from an older version of Warden; not used, because another program could have changed it)",
                old.display()
            ),
        ));
    }
    if dp.exists() {
        let adapters = std::fs::read_to_string(&dp)
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| v.as_array().map(Vec::len));
        rows.push((
            "  Adapters backed up".into(),
            adapters.map(|n| n.to_string()).unwrap_or_else(|| "unreadable".into()),
        ));
    }

    // history.json
    let hp = history_path();
    rows.push(("history.json".into(), file_summary(&hp)));
    if hp.exists() {
        let h = with_lock(|| load_from(&hp));
        let active = h.entries.iter().filter(|e| is_active(e.status)).count();
        rows.push(("  History entries".into(), format!("{} total, {} in effect", h.entries.len(), active)));
    }
    rows
}

fn file_summary(p: &Path) -> String {
    match std::fs::metadata(p) {
        Ok(m) => {
            let modified = m
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| format_local_unix(d.as_secs()))
                .unwrap_or_else(|| "unknown".into());
            format!("{} ({} bytes, modified {modified})", p.display(), m.len())
        }
        Err(_) => format!("{} (not present)", p.display()),
    }
}

// ---------------------------------------------------------------------------
// Time / folders (no chrono)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Civil {
    year: i64,
    month: u32,
    day: u32,
    hour: u32,
    minute: u32,
    second: u32,
}

fn from_systemtime(st: &windows_sys::Win32::Foundation::SYSTEMTIME) -> Civil {
    Civil {
        year: st.wYear as i64,
        month: st.wMonth as u32,
        day: st.wDay as u32,
        hour: st.wHour as u32,
        minute: st.wMinute as u32,
        second: st.wSecond as u32,
    }
}

fn local_time() -> Civil {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: plain out-struct.
    let st = unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    };
    from_systemtime(&st)
}

/// Current local-time offset from UTC in seconds (rounded to 15 minutes).
fn utc_offset_secs() -> i64 {
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    // SAFETY: plain out-structs.
    let (l, u) = unsafe {
        let mut l = std::mem::zeroed();
        let mut u = std::mem::zeroed();
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        (from_systemtime(&l), from_systemtime(&u))
    };
    let diff = civil_to_unix(&l) - civil_to_unix(&u);
    (diff as f64 / 900.0).round() as i64 * 900
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Howard Hinnant).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_to_unix(c: &Civil) -> i64 {
    days_from_civil(c.year, c.month, c.day) * 86_400 + c.hour as i64 * 3600 + c.minute as i64 * 60 + c.second as i64
}

fn civil_from_unix(secs: i64) -> Civil {
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    Civil {
        year: y,
        month: m,
        day: d,
        hour: (rem / 3600) as u32,
        minute: (rem % 3600 / 60) as u32,
        second: (rem % 60) as u32,
    }
}

/// "YYYY-MM-DD HH:MM" in local time (uses today's UTC offset).
/// Unix seconds from an ISO 8601 UTC time ("2026-12-04T04:15:18.51Z", as the event log writes it).
pub(crate) fn unix_from_iso_utc(s: &str) -> Option<u64> {
    let n = |a: usize, b: usize| s.get(a..b)?.parse::<u32>().ok();
    let c = Civil {
        year: n(0, 4)? as i64,
        month: n(5, 7)?,
        day: n(8, 10)?,
        hour: n(11, 13)?,
        minute: n(14, 16)?,
        second: n(17, 19)?,
    };
    (s.as_bytes().get(4) == Some(&b'-') && s.as_bytes().get(10) == Some(&b'T'))
        .then(|| civil_to_unix(&c))
        .and_then(|u| u64::try_from(u).ok())
}

pub(crate) fn format_local_unix(secs: u64) -> String {
    let c = civil_from_unix(secs as i64 + utc_offset_secs());
    format!("{:04}-{:02}-{:02} {:02}:{:02}", c.year, c.month, c.day, c.hour, c.minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeated_keys_are_found_at_any_depth() {
        assert!(has_repeated_keys(r#"{"extras":{"k":"1","k":"2"}}"#));
        assert!(has_repeated_keys(r#"{"extras":{"k":"1","k":"1"}}"#), "compared after unescaping");
        assert!(has_repeated_keys(r#"[{"a":1},{"b":[{"c":1,"c":1}]}]"#));
        assert!(has_repeated_keys(r#"{"a":1,"a":{}}"#));
        assert!(!has_repeated_keys(r#"{"a":{"k":1},"b":{"k":1}}"#), "same key in different objects is fine");
        assert!(!has_repeated_keys("not json"));
    }

    #[test]
    fn export_text_hides_personal_details() {
        let mut g = Vec::new();
        let profile = Some(r"C:\Users\Jane Doe");
        let r = |s: &str, g: &mut Vec<String>| redact_text(s, profile, g);
        // This user's profile, any case; another account's folder; public folders stay.
        assert_eq!(r(r"c:\users\jane doe\Games\x.exe", &mut g), r"%USERPROFILE%\Games\x.exe");
        assert_eq!(r(r"D:\Users\Other\app.exe", &mut g), r"D:\Users\(user)\app.exe");
        assert_eq!(r(r"C:\Users\Public\Desktop", &mut g), r"C:\Users\Public\Desktop");
        // GUIDs: numbered per export, the same GUID keeps its number, any case.
        let a = "{4D36E972-E325-11CE-BFC1-08002BE10318}";
        let b = "8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c";
        assert_eq!(r(&format!(r"Class\{a}\0001"), &mut g), r"Class\{guid-1}\0001");
        assert_eq!(r(b, &mut g), "guid-2");
        assert_eq!(r(&a.to_lowercase(), &mut g), "{guid-1}");
        // Not a GUID: longer hex runs, wrong dashes.
        assert_eq!(r("4D36E972-E325-11CE-BFC1-08002BE103181", &mut g), "4D36E972-E325-11CE-BFC1-08002BE103181");
        // Local addresses masked; public resolvers kept.
        assert_eq!(r("DNS 192.168.1.1, 1.1.1.1", &mut g), "DNS (local address), 1.1.1.1");
        // Ordinary text untouched.
        assert_eq!(r("Game Mode on (value 1)", &mut g), "Game Mode on (value 1)");
    }

    #[test]
    fn export_redacts_keys_and_nested_values() {
        let mut v = serde_json::json!({
            r"C:\Users\Jane\a.exe": { "path": r"C:\Users\Jane\b.exe", "list": ["10.0.0.2", 5] }
        });
        redact_value(&mut v, Some(r"C:\Users\Jane"), &mut Vec::new());
        let text = v.to_string();
        assert!(!text.contains("Jane") && !text.contains("10.0.0.2"), "{text}");
        assert!(text.contains("%USERPROFILE%") && text.contains("(local address)"));
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "warden-history-test-{tag}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn sample(h: &mut HistoryFile, kind: ChangeKind, target: &str) -> u64 {
        push_applied(h, 100, kind, target, "Name", "Desc", "A = 1", "A = 0", false, true)
    }

    #[test]
    fn json_roundtrip_in_temp_dir() {
        let dir = temp_dir("rt");
        let path = dir.join("history.json");
        let mut h = HistoryFile::default();
        let id1 = sample(&mut h, ChangeKind::Tweak, "game_dvr_off");
        let id2 = sample(&mut h, ChangeKind::Dns, "dns");
        assert!(id2 > id1 && id1 >= 1);
        apply_restore(&mut h, 200, ChangeKind::Dns, "dns", &Ok(()));
        save_to(&path, &h).unwrap();
        assert!(!path.with_extension("json.tmp").exists());
        let back = load_from(&path);
        assert_eq!(back.version, HISTORY_VERSION, "version written on save");
        assert_eq!(back, HistoryFile { version: HISTORY_VERSION, ..h.clone() });
        assert_eq!(back.entries[1].status, StoredStatus::Restored);
        assert_eq!(back.entries[1].restored_at, Some(200));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_fields_use_defaults() {
        let h: HistoryFile = serde_json::from_str(r#"{"entries":[{"id":7,"kind":"Dns","target_id":"dns"}]}"#).unwrap();
        assert_eq!(h.entries[0].status, StoredStatus::Applied);
        assert!(!h.entries[0].restorable);
        let dir = temp_dir("defaults");
        let path = dir.join("history.json");
        std::fs::write(&path, r#"{"entries":[{"id":7}]}"#).unwrap();
        assert_eq!(load_from(&path).next_id, 8, "id counter repaired");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_file_kept_and_empty_history_used() {
        let dir = temp_dir("corrupt");
        let path = dir.join("history.json");
        std::fs::write(&path, "{ this is not json").unwrap();
        let h = load_from(&path);
        assert!(h.entries.is_empty());
        let _ = load_from(&path);
        let copies: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("history.corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1, "one copy per distinct damaged content");
        for c in copies {
            assert_eq!(std::fs::read_to_string(c.path()).unwrap(), "{ this is not json");
        }
        // Missing file is simply empty.
        assert!(load_from(&dir.join("nope.json")).entries.is_empty());
        // A file that exists but can't be read is never saved over.
        let locked = dir.join("locked.json");
        std::fs::create_dir_all(&locked).unwrap();
        let h = load_from(&locked);
        assert!(save_to(&locked, &h).is_err());
        assert!(locked.is_dir());
        // A leading BOM is accepted.
        let bom = dir.join("bom.json");
        std::fs::write(&bom, "\u{FEFF}{\"next_id\":1,\"entries\":[]}").unwrap();
        let _ = load_from(&bom);
        let n = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("bom.corrupt-"))
            .count();
        assert_eq!(n, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn v03_history_loads_and_newer_is_never_overwritten() {
        let dir = temp_dir("versions");
        let path = dir.join("history.json");
        // v0.3 shape: no version field.
        std::fs::write(
            &path,
            r#"{"next_id":3,"entries":[{"id":2,"timestamp":1,"kind":"GamePriority","target_id":"g.exe",
               "new_value":"CpuPriorityClass = 3 (High)","status":"Applied","restorable":true}]}"#,
        )
        .unwrap();
        let h = load_from(&path);
        assert!(!h.read_only);
        assert_eq!(h.entries[0].new_value, "CpuPriorityClass = 3 (High)");
        save_to(&path, &h).unwrap();
        assert_eq!(load_from(&path).entries, h.entries, "nothing lost on re-save");

        // Newer file, including one with an entry kind this version doesn't know.
        for text in [
            r#"{"version":9,"next_id":2,"entries":[]}"#,
            r#"{"version":9,"next_id":2,"entries":[{"id":1,"kind":"FutureKind"}]}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            let h = load_from(&path);
            assert!(h.read_only);
            assert!(save_to(&path, &h).is_err());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        }
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "no corrupt copies for newer files");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn supersede_and_restore_rules() {
        let mut h = HistoryFile::default();
        let a = sample(&mut h, ChangeKind::Tweak, "hags");
        let other = sample(&mut h, ChangeKind::Tweak, "game_mode");
        let b = sample(&mut h, ChangeKind::Tweak, "HAGS");
        let st = |h: &HistoryFile, id| h.entries.iter().find(|e| e.id == id).unwrap().status;
        assert_eq!(st(&h, a), StoredStatus::Inactive);
        assert_eq!(st(&h, b), StoredStatus::Applied);

        apply_restore(&mut h, 5, ChangeKind::Tweak, "hags", &Err("Administrator rights required".into()));
        assert_eq!(st(&h, b), StoredStatus::RestoreFailed);
        assert_eq!(h.entries[2].note.as_deref(), Some("Administrator rights required"));

        apply_restore(&mut h, 6, ChangeKind::Tweak, "hags", &Ok(()));
        assert_eq!(st(&h, b), StoredStatus::Restored);
        assert_eq!(st(&h, other), StoredStatus::Applied);
        // A restore with no active entry is a no-op.
        let before = h.clone();
        apply_restore(&mut h, 7, ChangeKind::Dns, "dns", &Ok(()));
        assert_eq!(before, h);
    }

    #[test]
    fn repairs_are_one_way_entries() {
        let mut h = HistoryFile::default();
        push_applied(
            &mut h,
            5,
            ChangeKind::Tweak,
            "repair:files",
            "Repair system files",
            "",
            "Damaged files found",
            "Damaged files repaired",
            true,
            false,
        );
        let e = &list_with(&h, &BackupState::default())[0];
        assert_eq!(e.status, HistoryStatus::Applied, "not shown as a lost backup");
        assert!(!e.restorable && !can_revert(e));
        assert_eq!(e.note.as_deref(), Some("Can't be undone."));
    }

    #[test]
    fn app_removals_point_to_the_store_not_a_lost_backup() {
        let mut h = HistoryFile::default();
        push_applied(
            &mut h,
            6,
            ChangeKind::Tweak,
            "app_news",
            "Microsoft News",
            "",
            "Installed",
            "Removed",
            false,
            false,
        );
        let e = &list_with(&h, &BackupState::default())[0];
        assert_eq!(e.status, HistoryStatus::Applied, "not shown as a lost backup");
        assert!(!e.restorable && !can_revert(e));
        assert!(e.note.as_deref().unwrap_or("").contains("Microsoft Store"));
    }

    /// A backup that can't be read whole is not "no longer present": the
    /// entry stays Applied and Restore is offered, so it can say why.
    #[test]
    fn a_blocked_backup_never_marks_entries_inactive() {
        let mut h = HistoryFile::default();
        sample(&mut h, ChangeKind::Tweak, "hags");
        let state = BackupState { blocked: Some("damaged".into()), ..Default::default() };
        let e = &list_with(&h, &state)[0];
        assert_eq!(e.status, HistoryStatus::Applied);
        assert!(can_revert(e));
        assert!(!e.note.as_deref().unwrap_or("").contains("no longer present"), "{:?}", e.note);
    }

    /// History's undo and Undo everything with a damaged protected backup:
    /// refused with the reason, nothing saved over the file.
    #[test]
    fn undo_and_undo_everything_refuse_with_a_damaged_backup() {
        let _d = util::scratch_data_dir("history-damaged-machine");
        crate::backup::ensure_store().unwrap();
        let cut = r#"{ "version": 2, "protected_store": true, "tweaks": { "hags": [ { "root"#;
        std::fs::write(crate::backup::machine_file_path(), cut).unwrap();
        let id = with_lock(|| {
            let mut h = load_from(&history_path());
            let id = sample(&mut h, ChangeKind::Tweak, "hags");
            save_to(&history_path(), &h).unwrap();
            id
        });

        let e = list().into_iter().find(|e| e.id == id).unwrap();
        assert_eq!(e.status, HistoryStatus::Applied, "never shown as a lost backup");
        let err = revert(id).unwrap_err();
        assert!(err.contains("damaged"), "{err}");
        let all = revert_all();
        assert_eq!(all.len(), 1);
        assert!(all[0].1.as_ref().unwrap_err().contains("damaged"), "{all:?}");
        assert_eq!(std::fs::read_to_string(crate::backup::machine_file_path()).unwrap(), cut);
    }

    #[test]
    fn listing_marks_entries_without_backup_inactive() {
        let mut h = HistoryFile::default();
        sample(&mut h, ChangeKind::Tweak, "game_mode");
        sample(&mut h, ChangeKind::GamePriority, "cs2.exe");
        let mut state = BackupState::default();
        state.tweaks.insert("game_mode".into());
        let l = list_with(&h, &state);
        // Newest first.
        assert_eq!(l[0].kind, ChangeKind::GamePriority);
        assert_eq!(l[0].status, HistoryStatus::Inactive);
        assert!(!l[0].restorable);
        assert_eq!(l[1].status, HistoryStatus::Applied);
        assert!(l[1].restorable);
        assert!(can_revert(&l[1]) && !can_revert(&l[0]));
    }

    #[test]
    fn civil_time_math() {
        let c = civil_from_unix(1_700_000_000);
        assert_eq!((c.year, c.month, c.day, c.hour, c.minute, c.second), (2023, 11, 14, 22, 13, 20));
        assert_eq!(civil_to_unix(&c), 1_700_000_000);
        let leap = civil_from_unix(days_from_civil(2024, 2, 29) * 86_400);
        assert_eq!((leap.year, leap.month, leap.day), (2024, 2, 29));
    }
}

/// Property tests (security review before 1.0): a damaged History file is
/// kept as a copy before it can be replaced, and save → load round-trips.
/// Every case uses its own folder under the system temp folder.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    fn copy_kept(dir: &Path, bytes: &[u8]) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("history.corrupt-")
                && std::fs::read(e.path()).is_ok_and(|c| c == bytes)
        })
    }

    fn entry() -> impl Strategy<Value = StoredEntry> {
        let kind = prop_oneof![
            Just(StoredKind::Tweak),
            Just(StoredKind::Dns),
            Just(StoredKind::GamePriority),
            Just(StoredKind::Startup)
        ];
        let status = prop_oneof![
            Just(StoredStatus::Applied),
            Just(StoredStatus::Restored),
            Just(StoredStatus::RestoreFailed),
            Just(StoredStatus::Inactive)
        ];
        (
            (any::<u64>(), any::<u64>(), kind, status, any::<(bool, bool)>()),
            (any::<String>(), any::<String>(), any::<String>(), any::<String>()),
            (proptest::option::of(any::<String>()), proptest::option::of(any::<u64>())),
        )
            .prop_map(
                |(
                    (id, timestamp, kind, status, (admin, restorable)),
                    (target_id, name, description, v),
                    (note, restored_at),
                )| {
                    StoredEntry {
                        id,
                        timestamp,
                        kind,
                        target_id,
                        name,
                        description,
                        original: v.clone(),
                        new_value: v,
                        admin,
                        status,
                        restorable,
                        note,
                        restored_at,
                    }
                },
            )
    }

    /// A history as Warden saves it (the id counter past every id).
    fn history() -> impl Strategy<Value = HistoryFile> {
        (proptest::collection::vec(entry(), 0..6), 0u64..3).prop_map(|(entries, extra)| {
            let max = entries.iter().map(|e| e.id).max().unwrap_or(0);
            HistoryFile {
                version: HISTORY_VERSION,
                next_id: max.saturating_add(1).saturating_add(extra),
                entries,
                ..Default::default()
            }
        })
    }

    fn damaged_file() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..256),
            (history(), any::<proptest::sample::Index>(), any::<u8>(), any::<bool>()).prop_map(|(h, at, byte, cut)| {
                let mut v = serde_json::to_vec_pretty(&h).unwrap();
                let i = at.index(v.len());
                if cut {
                    v.truncate(i);
                } else {
                    v[i] = byte;
                }
                v
            }),
        ]
    }

    proptest! {
        #![proptest_config(crate::util::proptest_config(128))]

        /// Loading never changes the file. A file that doesn't parse (and isn't
        /// from a newer Warden) loads empty only once a copy of it is kept.
        #[test]
        fn a_damaged_history_is_kept_before_it_can_be_replaced(bytes in damaged_file()) {
            let dir = crate::util::proptest_dir("history");
            let p = dir.0.join("history.json");
            std::fs::write(&p, &bytes).unwrap();
            let h = load_from(&p);
            prop_assert_eq!(std::fs::read(&p).unwrap(), bytes.clone(), "loading never changes the file");
            let parses = std::str::from_utf8(&bytes).ok().map(|t| {
                let t = t.strip_prefix('\u{FEFF}').unwrap_or(t);
                t.trim().is_empty() || serde_json::from_str::<HistoryFile>(t).is_ok()
            });
            if parses != Some(true) && !h.read_only {
                prop_assert!(h.entries.is_empty());
                prop_assert!(copy_kept(&dir.0, &bytes), "a copy is kept before the empty history can be saved");
            }
        }

        #[test]
        fn save_then_load_round_trips(h in history()) {
            let dir = crate::util::proptest_dir("history-rt");
            let p = dir.0.join("history.json");
            save_to(&p, &h).unwrap();
            prop_assert_eq!(load_from(&p), h);
        }

        /// The export's redaction and the duplicate-key check take any text.
        #[test]
        fn export_helpers_take_any_text(s in "(?s).{0,200}", profile in proptest::option::of("(?s).{0,20}")) {
            let mut guids = Vec::new();
            let _ = redact_text(&s, profile.as_deref(), &mut guids);
            let _ = has_repeated_keys(&s);
            let mut v = serde_json::json!({ "a": s.clone(), "b": [s.clone(), { "c": s }] });
            redact_value(&mut v, profile.as_deref(), &mut guids);
        }
    }
}
