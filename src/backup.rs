//! Backup store for Warden changes plus small registry helpers.
//!
//! Every value Warden writes is recorded here *before* the write, so it can
//! be restored exactly (or deleted if it did not exist). The file lives at
//! `%LOCALAPPDATA%\Warden\backup.json` and is written atomically.

use std::collections::HashMap;
use std::io::ErrorKind;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use winreg::enums::*;
use winreg::RegKey;

use crate::util;

/// A registry value Warden knows how to save and restore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RegValue {
    Dword(u32),
    Sz(String),
}

/// One backed-up registry value. `original == None` means it did not exist.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RegEntry {
    /// "HKCU" or "HKLM".
    pub root: String,
    pub path: String,
    pub name: String,
    pub original: Option<RegValue>,
    /// The value Warden wrote (audit C3). Revert restores the original only
    /// while the value is still this one, so a later change by the user or
    /// another program is kept. `None` when it wasn't noted (backups made
    /// before 0.7, or a note that couldn't be saved): restored as before,
    /// unless [`Origin::Older`]. Older Warden versions ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written: Option<RegValue>,
    /// Where the record came from (review M2). Set on every record this
    /// version makes; records saved before 0.8.0 get it when the protected
    /// store is loaded ([`classify_origin`]) and keep it from the next save.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<Origin>,
    /// Settings kept in a network adapter's driver key only: that adapter's
    /// own id (`NetCfgInstanceId`). Driver keys are numbered (`0007`), and
    /// Windows can give a removed adapter's number to another one, whose
    /// settings must not get this record's value. `None`: not such a setting,
    /// or recorded before 0.9.1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
}

/// Where a backup record came from (review M2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// Saved by Warden 0.7 or earlier without the value Warden wrote. Warden
    /// 0.7.0 moved such records in from an older version's per-user file,
    /// which any program could edit, so they get the migration's checks and
    /// are never restored as they are. Warden 0.7.0 also saved some of its
    /// own records without that value (when a change failed). Nothing in a
    /// record tells the two apart: 0.7.0 moved records in as they were, in
    /// any file format and under any tweak id, so neither the format nor the
    /// tweak id proves who wrote one (review L-N3). They are read as older.
    Older,
    /// Made by this version: restored with full semantics, even when the
    /// note of what Warden wrote couldn't be saved.
    Current,
}

/// Pure: the origin of a record. A record saved before 0.8.0 has no marker;
/// only then is a missing `written` read as a sign of age (the safe reading:
/// such a record gets the migration's checks). Records made by 0.8.0 or later
/// always carry their origin.
pub(crate) fn classify_origin(origin: Option<Origin>, has_written: bool) -> Origin {
    origin.unwrap_or(if has_written { Origin::Current } else { Origin::Older })
}

impl RegEntry {
    /// True if this entry refers to the same registry value (case-insensitive).
    pub fn same_target(&self, root: &str, path: &str, name: &str) -> bool {
        self.root.eq_ignore_ascii_case(root)
            && self.path.eq_ignore_ascii_case(path)
            && self.name.eq_ignore_ascii_case(name)
    }
}

/// Current backup.json format. v0.3 files have no `version` (read as 0).
pub const BACKUP_VERSION: u32 = 2;

/// Unknown top-level keys make the file fail to parse (handled as damaged: a
/// copy kept, nothing saved over it). Every version of Warden wrote only the
/// keys below, so an unknown one in a file of this version or older is a
/// misspelled or damaged section: ignoring it would drop its records on the
/// next save. A newer file is read-only instead, checked before this parse.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Backup {
    /// File format version (0 = written by v0.3 or earlier).
    #[serde(default)]
    pub version: u32,
    /// Loaded from a file written by a newer Warden: saving is refused, so no
    /// change can be made that would overwrite its records.
    #[serde(skip)]
    pub read_only: bool,
    /// The file exists but couldn't be read (e.g. briefly locked by antivirus
    /// or backup software): saving is refused, so an empty backup is never
    /// written over the real one (review W1).
    #[serde(skip)]
    pub unreadable: bool,
    /// The file exists but is damaged (not valid JSON or UTF-8). A copy was kept
    /// (`backup.corrupt-*.json`) and saving is refused: an empty backup saved
    /// over it would make the next change record Warden's own values as the
    /// "originals" (audit C6). Cleared once the user replaces or removes the file.
    #[serde(skip)]
    pub damaged: bool,
    /// The file was read and parsed (not an empty fallback).
    #[serde(skip)]
    pub from_file: bool,
    /// ...and it had no top-level `version`, i.e. it was last saved by v0.3.
    #[serde(skip)]
    pub unversioned: bool,
    /// ...and it holds records written by a Warden version before 0.7.0
    /// (format version below 2). Those are for the clean migration only
    /// (`crate::legacy`): such a file is never saved over.
    #[serde(skip)]
    pub(crate) older_records: bool,
    /// tweak id -> original values of everything that tweak changed. A file
    /// with the same tweak id twice is damaged ([`unique_tweaks`]).
    #[serde(default, deserialize_with = "unique_tweaks")]
    pub tweaks: HashMap<String, Vec<RegEntry>>,
    /// Free-form data (e.g. power plan GUIDs, IFEO bookkeeping). A key given
    /// twice with different values makes the file damaged; twice with the same
    /// value is accepted and reported ([`unique_extras`]).
    #[serde(default, deserialize_with = "unique_extras")]
    pub extras: HashMap<String, String>,
    /// v0.3 only: exe names with a Warden IFEO CPU priority. Converted once into
    /// `priority` (crate::priority::migrate_v03) and then left empty.
    #[serde(default)]
    pub game_priorities: Vec<String>,
    /// v0.4 per-game priority ownership records (crate::priority).
    #[serde(default)]
    pub priority: crate::priority::Book,
    /// Set in the protected machine store's own file. Once that file exists it
    /// is the only source of machine-wide records: copies found in the per-user
    /// file are kept there untouched but never used (security model, A1).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub protected_store: bool,
    /// Machine-wide part as last loaded or saved, to tell whether a save
    /// changes it, and whether another Warden changed it since.
    #[serde(skip)]
    pub(crate) machine_loaded: std::sync::Arc<std::sync::Mutex<Option<serde_json::Value>>>,
    /// The protected store can't be used (untrusted folder, damaged or newer
    /// file): changes to machine-wide records are refused with this message.
    #[serde(skip)]
    pub(crate) machine_blocked: Option<String>,
    /// Machine-wide records found in the per-user file: never used (another
    /// program could have written them), written back unchanged (nothing is
    /// silently discarded). Records of Warden versions before 0.7.0 are set
    /// aside for the clean migration (`crate::legacy`) before this is loaded.
    #[serde(skip)]
    pub(crate) stray: Option<Box<Backup>>,
    /// `extras` keys the file lists more than once with the same value
    /// (sorted). Warden never writes this; the user is told (owner, 2026-12-17).
    #[serde(skip)]
    pub(crate) repeated_extras: Vec<String>,
}

/// Read the `tweaks` map, refusing a tweak id given twice. A plain map keeps
/// the last of the two and silently drops the other's originals; Warden can't
/// know which is right, so the whole file fails to parse and is handled as
/// damaged (a copy kept, nothing saved over it, restores stopped).
fn unique_tweaks<'de, D>(d: D) -> Result<HashMap<String, Vec<RegEntry>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct Unique;
    impl<'de> serde::de::Visitor<'de> for Unique {
        type Value = HashMap<String, Vec<RegEntry>>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a map of tweak ids to backed-up values")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut out = HashMap::new();
            while let Some((id, entries)) = map.next_entry::<String, Vec<RegEntry>>()? {
                if out.contains_key(&id) {
                    return Err(serde::de::Error::custom(format!("tweak id {id:?} is in the backup twice")));
                }
                out.insert(id, entries);
            }
            Ok(out)
        }
    }
    d.deserialize_map(Unique)
}

/// Read the `extras` map entry by entry, before anything can drop a repeat
/// (a plain map keeps the last value silently). The same key with different
/// values: Warden can't know which is the original, so the file fails to
/// parse and is handled as damaged. The same key with the same value: nothing
/// is ambiguous, so it loads (one copy) and [`repeated_extras_in`] reports it.
fn unique_extras<'de, D>(d: D) -> Result<HashMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    d.deserialize_map(ExtrasVisitor { repeated: None })
}

/// [`unique_extras`] for maps kept sorted (the older version's set-aside
/// records, `crate::legacy`): the same rules, then sorted.
pub(crate) fn unique_extras_sorted<'de, D>(d: D) -> Result<std::collections::BTreeMap<String, String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    unique_extras(d).map(|m| m.into_iter().collect())
}

/// Walks an `extras` map in file order. With `repeated`, also collects keys
/// listed twice with the same value.
struct ExtrasVisitor<'a> {
    repeated: Option<&'a mut Vec<String>>,
}

impl<'de> serde::de::Visitor<'de> for ExtrasVisitor<'_> {
    type Value = HashMap<String, String>;

    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("a map of backup notes")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(mut self, mut map: A) -> Result<Self::Value, A::Error> {
        let mut out: HashMap<String, String> = HashMap::new();
        while let Some((k, v)) = map.next_entry::<String, String>()? {
            match out.get(&k) {
                Some(old) if *old != v => {
                    return Err(serde::de::Error::custom(format!(
                        "backup note {k:?} is in the backup twice with different values"
                    )));
                }
                Some(_) => {
                    if let Some(r) = self.repeated.as_deref_mut() {
                        r.push(k);
                    }
                }
                None => {
                    out.insert(k, v);
                }
            }
        }
        Ok(out)
    }
}

/// Pure: the `extras` keys a backup file's text lists twice with the same
/// value, sorted and once each. Only for text that already parsed as a
/// [`Backup`] (so conflicting repeats can't be here).
fn repeated_extras_in(text: &str) -> Vec<String> {
    #[derive(Deserialize)]
    struct Scan {
        #[serde(default, deserialize_with = "scan_extras")]
        extras: Vec<String>,
    }
    fn scan_extras<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
        let mut repeated = Vec::new();
        d.deserialize_map(ExtrasVisitor { repeated: Some(&mut repeated) })?;
        Ok(repeated)
    }
    let mut keys = serde_json::from_str::<Scan>(text).map(|s| s.extras).unwrap_or_default();
    keys.sort();
    keys.dedup();
    keys
}

/// File name of the machine-wide backup in the protected store.
pub(crate) const MACHINE_FILE: &str = "machine-backup.json";

/// Pure: is this tweak's backup about a machine-wide change? Per-app graphics
/// preferences and tweaks whose recorded values are all under HKCU belong to
/// the user; everything else (HKLM values, power plans, processor and page file
/// corrections, which record no registry values) is machine-wide.
pub(crate) fn tweak_is_machine(id: &str, entries: &[RegEntry]) -> bool {
    if crate::gpu_pref::is_id(id) {
        return false;
    }
    entries.is_empty() || entries.iter().any(|e| !e.root.eq_ignore_ascii_case("HKCU"))
}

/// Pure: is this `extras` record machine-wide? Per-user startup switches are
/// the only user records; unknown keys go to the protected store.
pub(crate) fn extra_is_machine(key: &str) -> bool {
    // The original switch, and the note of what Warden set it to.
    match key.strip_prefix("startup_approved:").or_else(|| key.strip_prefix("startup_written:")) {
        Some(rest) => !(rest.starts_with("RunUser|") || rest.starts_with("FolderUser|")),
        None => true,
    }
}

/// The comparable content of a part (flags and versions excluded).
fn part_value(b: &Backup) -> serde_json::Value {
    serde_json::json!({
        "tweaks": b.tweaks,
        "extras": b.extras,
        "priority": b.priority,
        "game_priorities": b.game_priorities,
    })
}

pub(crate) fn part_is_empty(b: &Backup) -> bool {
    b.tweaks.is_empty() && b.extras.is_empty() && b.game_priorities.is_empty() && b.priority == Default::default()
}

const STORE_NOT_SET_UP: &str = "Warden's protected backup isn't set up yet, so nothing was changed. Close Warden, \
                                start it again and retry.";

const HELPER_PER_USER: &str = "Internal error: the administrator helper tried to save a per-user record, so nothing \
                               was changed.";

const ADMIN_FOR_MACHINE: &str = "Administrator rights are needed to change Warden's protected backup of changes \
                                 that affect the whole PC. Make the change again and allow Windows' prompt.";

pub(crate) fn backup_path() -> PathBuf {
    util::data_dir().join("backup.json")
}

/// Location of backup.json (for history export / backup info).
pub(crate) fn file_path() -> PathBuf {
    backup_path()
}

/// Elevated start-up (app, installer and helper): set up the protected store
/// now if it isn't yet (A1). Best effort: on failure setup is retried the next
/// time something needs it.
pub fn set_up_protected_store() {
    if util::is_admin() && ensure_store().is_ok() {
        crate::tweaks::note_adapters_of_older_records();
    }
}

/// Set up the protected store if it doesn't exist yet. Elevated only.
pub fn ensure_store() -> Result<(), String> {
    ensure_store_with(&backup_path())
}

/// Setup, in one step (`protected::initialize`): the store is created with an
/// empty machine backup. Records of Warden versions before 0.7.0 are never
/// moved in (they are in files any program the user runs can edit): they are
/// first set aside for the clean migration (`crate::legacy::quarantine`), which
/// undoes what they describe only after checking the live system. From the
/// moment the store exists, per-user copies of machine-wide records are never
/// used. On any failure no store exists afterwards and setup is retried.
fn ensure_store_with(user_path: &std::path::Path) -> Result<(), String> {
    if crate::protected::store_state()? {
        return Ok(());
    }
    // The administrator helper sets the store up only before it seals (from
    // its own account's files); after that it never touches them.
    if crate::helper::sealed() {
        return Err(STORE_NOT_SET_UP.into());
    }
    if !crate::protected::may_write() {
        return Err(ADMIN_FOR_MACHINE.into());
    }
    // Older records first: once the store exists, machine-wide records left in
    // the per-user file would only count as stray and never be migrated.
    crate::legacy::quarantine(user_path)?;
    let m = Backup { protected_store: true, version: BACKUP_VERSION, ..Default::default() };
    let json = serde_json::to_vec_pretty(&m).map_err(|e| format!("backup encode: {e}"))?;
    crate::protected::initialize(&[(MACHINE_FILE, json)])?;
    match load_machine() {
        Ok(Some(back)) if part_is_empty(&back) => Ok(()),
        Ok(_) => Err("Warden couldn't confirm its protected backup was set up.".into()),
        Err(e) => Err(e),
    }
}

/// [`Backup::restore_blocker`] of the backup as it is on disk now.
pub(crate) fn restores_blocked() -> Option<String> {
    Backup::load().restore_blocker()
}

/// Location of the machine-wide backup in the protected store.
pub(crate) fn machine_file_path() -> PathBuf {
    crate::protected::store_dir().join(MACHINE_FILE)
}

/// Read the protected machine backup. `Ok(None)`: the store isn't set up yet
/// (there are no machine-wide records). `Err`: it can't be used
/// (untrusted folder, file missing, unreadable, damaged or from a newer
/// Warden); the message says why and what to do. A damaged file is copied
/// aside once (elevated) and never overwritten: machine-wide changes stay
/// paused until it is dealt with, so the originals in it can't be lost.
fn load_machine() -> Result<Option<Backup>, String> {
    let shown = machine_file_path();
    if !crate::protected::store_state()? {
        return Ok(None);
    }
    // The store is always set up with this file in it. Missing means it was
    // removed by an administrator: fail closed rather than fall back to the
    // per-user file.
    let Some(bytes) = crate::protected::read(MACHINE_FILE)? else {
        return Err(format!(
            "Warden's protected backup {} is missing, so changes that affect the whole PC are paused. If an \
             administrator removed it on purpose, also remove the folder it was in, then make a change that needs administrator permission.",
            shown.display()
        ));
    };
    let damaged = |bytes: &[u8]| {
        crate::protected::preserve_damaged(MACHINE_FILE, bytes);
        format!(
            "Warden's protected backup {} is damaged, so changes that affect the whole PC are paused to keep the \
             originals in it safe. A copy was kept next to it (machine-backup.corrupt-...). Restore it from that \
             copy, or delete the file as an administrator to start a new backup.",
            shown.display()
        )
    };
    let text = match String::from_utf8(bytes) {
        Ok(t) => strip_bom(t),
        Err(e) => return Err(damaged(e.as_bytes())),
    };
    if file_version(&text).is_some_and(|v| v > BACKUP_VERSION as u64) {
        return Err("Warden's protected backup was written by a newer version of Warden. This version won't \
                    change it, so changes that affect the whole PC can't be made until the newer version is used."
            .into());
    }
    match serde_json::from_str::<Backup>(&text) {
        Ok(mut b) if b.protected_store => {
            // Records saved before 0.8.0 carry no origin: classified here,
            // before anything compares or adds records, and saved with the
            // next change.
            for e in b.tweaks.values_mut().flatten() {
                e.origin = Some(classify_origin(e.origin, e.written.is_some()));
            }
            if b.priority.damaged {
                crate::protected::preserve_damaged(MACHINE_FILE, text.as_bytes());
            }
            b.repeated_extras = repeated_extras_in(&text);
            Ok(Some(b))
        }
        _ => Err(damaged(text.as_bytes())),
    }
}

/// The machine-wide records in the store right now, in comparable form.
fn stored_machine_value() -> Result<serde_json::Value, String> {
    Ok(match load_machine()? {
        Some(m) => part_value(&m.split().1),
        None => part_value(&Backup::default()),
    })
}

const CHANGED_MEANWHILE: &str = "Another Warden (for example in another account on this PC) changed the protected \
                                 backup at the same moment, so this change wasn't saved there. Try again.";

/// Write the machine part to the protected store, then read it back.
fn save_machine(machine: &Backup) -> Result<(), String> {
    let mut m = machine.clone();
    m.protected_store = true;
    m.version = BACKUP_VERSION;
    // Every record is saved with its origin (review M2), by the same rule
    // the load applies.
    for e in m.tweaks.values_mut().flatten() {
        e.origin = Some(classify_origin(e.origin, e.written.is_some()));
    }
    let json = serde_json::to_string_pretty(&m).map_err(|e| format!("backup encode: {e}"))?;
    crate::protected::write(MACHINE_FILE, json.as_bytes())?;
    match load_machine() {
        Ok(Some(back)) if part_value(&back) == part_value(&m) => Ok(()),
        Ok(_) => Err("Warden couldn't confirm its protected backup was saved, so nothing was changed.".into()),
        Err(e) => Err(e),
    }
}

/// The top-level `"version"` number of a JSON data file, if present and numeric.
pub(crate) fn file_version(text: &str) -> Option<u64> {
    serde_json::from_str::<serde_json::Value>(text).ok()?.get("version")?.as_u64()
}

/// Why nothing can be changed while the per-user backup is damaged, and what
/// to do about it (audit C6).
pub(crate) fn damaged_message(path: &std::path::Path) -> String {
    let folder = path.parent().map(|p| p.display().to_string()).unwrap_or_default();
    format!(
        "Warden's backup file is damaged, so nothing was changed: saving over it would lose the original values \
         of settings Warden changed earlier. A copy was kept as backup.corrupt-*.json in {folder}. To keep \
         your records, put an earlier backup.json there if you have one (for example from a file backup); \
         to start a new backup, delete backup.json in that folder. Settings Warden changed before stay as they \
         are; check them on the Windows and Network pages."
    )
}

/// Keep a copy of a damaged data file next to it, named
/// `<stem>.corrupt-<unix seconds>.json`, never overwriting an earlier copy.
/// Best effort: failures are ignored (the original is not touched here).
pub(crate) fn preserve_damaged(path: &std::path::Path) {
    let secs = crate::util::now();
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
    for n in 0..100u32 {
        let name =
            if n == 0 { format!("{stem}.corrupt-{secs}.json") } else { format!("{stem}.corrupt-{secs}-{n}.json") };
        let dest = path.with_file_name(name);
        if dest.exists() {
            continue;
        }
        // Never follows links (the file may be in a folder other programs can change).
        let _ = crate::safe_fs::copy_to_new(path, &dest);
        return;
    }
}

/// `preserve_damaged`, unless a `<stem>.corrupt-*.json` copy with exactly
/// this content already exists (the file is loaded often while damaged).
/// Returns whether such a copy exists now: only then may the file be replaced.
pub(crate) fn preserve_damaged_once(path: &std::path::Path, bytes: &[u8]) -> bool {
    if damaged_copy_exists(path, bytes) {
        return true;
    }
    preserve_damaged(path);
    damaged_copy_exists(path, bytes)
}

/// Is there a `<stem>.corrupt-*.json` copy next to `path` with exactly `bytes`?
fn damaged_copy_exists(path: &std::path::Path, bytes: &[u8]) -> bool {
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "data".into());
    let prefix = format!("{stem}.corrupt-");
    path.parent().and_then(|d| std::fs::read_dir(d).ok()).is_some_and(|entries| {
        entries.flatten().any(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.starts_with(&prefix)
                && name.ends_with(".json")
                && e.metadata().is_ok_and(|m| m.len() == bytes.len() as u64)
                && std::fs::read(e.path()).is_ok_and(|c| c == bytes)
        })
    })
}

/// What a data file that Warden reads leniently (defaults when it can't be
/// used) holds. See [`read_lenient`].
#[derive(Debug)]
pub(crate) enum Lenient<T> {
    /// No file, or an empty one: a first run, nothing to lose.
    Missing,
    Parsed(T),
    /// Readable but not valid UTF-8 or not the expected JSON. A copy is
    /// kept first (`<stem>.corrupt-*.json`); `kept` says whether one now exists.
    Damaged {
        kept: bool,
    },
    /// The file exists but couldn't be read (locked, access denied, too
    /// large): it must never be replaced.
    Unreadable,
}

/// Read `path` as `T`, accepting a leading byte-order mark. A damaged file is
/// copied aside once ([`preserve_damaged_once`]) before anything can replace it.
pub(crate) fn read_lenient<T: serde::de::DeserializeOwned>(path: &std::path::Path) -> Lenient<T> {
    let bytes = match crate::safe_fs::read_data_file(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Lenient::Missing,
        Err(_) => return Lenient::Unreadable,
    };
    if let Ok(t) = std::str::from_utf8(&bytes) {
        let t = t.strip_prefix('\u{FEFF}').unwrap_or(t);
        if t.trim().is_empty() {
            return Lenient::Missing;
        }
        if let Ok(v) = serde_json::from_str(t) {
            return Lenient::Parsed(v);
        }
    }
    Lenient::Damaged { kept: preserve_damaged_once(path, &bytes) }
}

/// Before a leniently read data file is replaced: may it be? Missing or
/// readable files may. A damaged one only once a copy of it was kept, so
/// nothing is lost without a copy. A file that exists but couldn't be read
/// is never replaced (it may hold everything the user saved).
pub(crate) fn may_replace_lenient<T: serde::de::DeserializeOwned>(
    path: &std::path::Path,
    what: &str,
) -> Result<(), String> {
    match read_lenient::<T>(path) {
        Lenient::Missing | Lenient::Parsed(_) | Lenient::Damaged { kept: true } => Ok(()),
        Lenient::Damaged { kept: false } => Err(format!(
            "Warden's {what} file is damaged and a copy of it couldn't be kept, so it was left as it is and \
             nothing was saved. Check {}.",
            path.display()
        )),
        Lenient::Unreadable => Err(unreadable_message(path, what)),
    }
}

/// Why a leniently read data file that couldn't be read is left alone.
pub(crate) fn unreadable_message(path: &std::path::Path, what: &str) -> String {
    format!(
        "Warden couldn't read its {what} file (another program may be using it), so it was left as it is and \
         nothing was saved. Try again in a moment. If this keeps happening, check {}.",
        path.display()
    )
}

/// Drop a leading UTF-8 byte-order mark (added by some editors, e.g. older
/// Notepad), which JSON parsers reject (review Y1).
pub(crate) fn strip_bom(t: String) -> String {
    match t.strip_prefix('\u{FEFF}') {
        Some(rest) => rest.to_string(),
        None => t,
    }
}

/// Human-readable form of a (possibly missing) registry value, for history.
pub(crate) fn describe_value(v: Option<&RegValue>) -> String {
    match v {
        None => "(not set)".to_string(),
        Some(RegValue::Dword(d)) if *d > 0xFFFF => format!("0x{d:08X}"),
        Some(RegValue::Dword(d)) => d.to_string(),
        Some(RegValue::Sz(s)) => format!("\"{s}\""),
    }
}

impl Backup {
    /// Load the backup file. Never panics.
    /// - Missing => empty backup.
    /// - Unreadable/corrupt => a timestamped copy (`backup.corrupt-<unix>.json`)
    ///   is kept before anything can overwrite it, and saving is refused until
    ///   the user replaces or removes the file (audit C6).
    /// - Written by a newer Warden => loaded read-only (saves refused).
    pub fn load() -> Backup {
        Self::load_split(&backup_path())
    }

    /// Why nothing may be restored from this backup right now, if so: the
    /// per-user file is damaged, unreadable or from a newer Warden, or the
    /// protected machine backup can't be used (damaged, missing, untrusted
    /// folder, newer). Such a backup loads with some or all of its records
    /// missing, so every restore path (Revert, History's undo and Undo
    /// everything, Overview's Revert everything, `--revert-all`) stops with
    /// this explanation instead of reading it as "nothing to restore", and
    /// nothing is saved over the file.
    pub(crate) fn restore_blocker(&self) -> Option<String> {
        if let Err(e) = self.user_guard(&backup_path()) {
            return Some(e);
        }
        self.machine_blocked.clone()
    }

    /// Split into (per-user part, machine-wide part). The user part keeps this
    /// backup's file flags.
    pub(crate) fn split(&self) -> (Backup, Backup) {
        let mut u = Backup {
            version: self.version,
            read_only: self.read_only,
            unreadable: self.unreadable,
            damaged: self.damaged,
            from_file: self.from_file,
            unversioned: self.unversioned,
            older_records: self.older_records,
            repeated_extras: self.repeated_extras.clone(),
            ..Default::default()
        };
        let mut m = Backup { version: self.version, ..Default::default() };
        for (id, e) in &self.tweaks {
            let to = if tweak_is_machine(id, e) { &mut m } else { &mut u };
            to.tweaks.insert(id.clone(), e.clone());
        }
        for (k, v) in &self.extras {
            let to = if extra_is_machine(k) { &mut m } else { &mut u };
            to.extras.insert(k.clone(), v.clone());
        }
        m.priority = self.priority.clone();
        m.game_priorities = self.game_priorities.clone();
        (u, m)
    }

    /// Add another part's records (ids and keys don't overlap between parts).
    fn absorb(&mut self, other: &Backup) {
        self.tweaks.extend(other.tweaks.iter().map(|(k, v)| (k.clone(), v.clone())));
        self.extras.extend(other.extras.iter().map(|(k, v)| (k.clone(), v.clone())));
        if other.priority != crate::priority::Book::default() {
            self.priority = other.priority.clone();
        }
        self.game_priorities.extend(other.game_priorities.iter().cloned());
    }

    /// The per-user file plus the protected machine store, merged.
    fn load_split(user_path: &std::path::Path) -> Backup {
        let (mut merged, user_machine) = if crate::helper::sealed() {
            // The administrator helper reads only the protected store (A2).
            (Backup::default(), Backup::default())
        } else {
            Self::load_from(user_path).split()
        };
        let empty = part_value(&Backup::default());
        let seen = |v| std::sync::Arc::new(std::sync::Mutex::new(Some(v)));
        match load_machine() {
            Ok(Some(m)) => {
                merged.repeated_extras.extend(m.repeated_extras.iter().cloned());
                merged.repeated_extras.sort();
                merged.repeated_extras.dedup();
                let (_, machine) = m.split();
                merged.machine_loaded = seen(part_value(&machine));
                merged.absorb(&machine);
                if !part_is_empty(&user_machine) {
                    merged.stray = Some(Box::new(user_machine));
                }
            }
            Ok(None) => {
                // Not set up yet: there are no machine-wide records. Any in the
                // per-user file are never used (see `stray`).
                merged.machine_loaded = seen(empty);
                if !part_is_empty(&user_machine) {
                    merged.stray = Some(Box::new(user_machine));
                }
            }
            Err(reason) => {
                merged.machine_blocked = Some(reason);
                merged.machine_loaded = seen(empty);
                if !part_is_empty(&user_machine) {
                    merged.stray = Some(Box::new(user_machine));
                }
            }
        }
        merged
    }

    pub(crate) fn load_from(path: &std::path::Path) -> Backup {
        // Elevated, never through a link (it may be a folder other programs can change).
        let bytes = match crate::safe_fs::read_user_file(path) {
            Ok(b) => b,
            Err(e) if e.kind() == ErrorKind::NotFound => return Backup::default(),
            // A real I/O error (locked, access denied): never save over it.
            Err(_) => return Backup { unreadable: true, ..Backup::default() },
        };
        // Readable but not valid UTF-8: damaged content, handled like any
        // other unparsable file (one copy kept, then replaceable) (review X1).
        let text = match String::from_utf8(bytes) {
            Ok(t) => strip_bom(t),
            Err(e) => {
                preserve_damaged_once(path, e.as_bytes());
                return Backup { damaged: true, ..Backup::default() };
            }
        };
        if text.trim().is_empty() {
            return Backup::default();
        }
        // Checked before the full parse: a newer file may contain things this
        // version can't parse, and must still never be treated as damaged.
        let newer = file_version(&text).is_some_and(|v| v > BACKUP_VERSION as u64);
        match serde_json::from_str::<Backup>(&text) {
            Ok(mut b) => {
                // A priority section from a newer Warden makes the whole file
                // read-only, so no module re-saves it in this version's shape
                // (review V4). Any future Book format change must also bump
                // BACKUP_VERSION.
                b.read_only = newer || b.priority.version > crate::priority::ownership::BOOK_VERSION;
                b.from_file = true;
                b.unversioned = file_version(&text).is_none();
                b.older_records = b.version < BACKUP_VERSION && !part_is_empty(&b);
                b.repeated_extras = repeated_extras_in(&text);
                // Damaged priority records were replaced by "Ownership unclear"
                // entries: keep the original file first (review V3).
                if b.priority.damaged {
                    preserve_damaged_once(path, text.as_bytes());
                }
                b
            }
            Err(_) if newer => Backup { read_only: true, ..Backup::default() },
            Err(_) => {
                preserve_damaged_once(path, text.as_bytes());
                Backup { damaged: true, ..Backup::default() }
            }
        }
    }

    /// Write atomically: temp file in the same directory, then rename over.
    pub fn save(&self) -> Result<(), String> {
        self.save_split(&backup_path(), util::is_admin())
    }

    /// Save per-user records to the user file and machine-wide records to the
    /// protected store. The protected store is written only by an elevated
    /// Warden and only when its records changed. It is written first and read
    /// back; the user file follows. A failure in between leaves the old copy
    /// in the user file, which is then ignored because the store exists.
    /// Refused when the store no longer holds what this backup was loaded
    /// from (another account's Warden saved since): saving would drop its records.
    pub(crate) fn save_split(&self, path: &std::path::Path, elevated: bool) -> Result<(), String> {
        self.user_guard(path)?;
        // Loaded from a file of a Warden version before 0.7.0 that wasn't set
        // aside for the clean migration yet: saving it in this version's shape
        // would hide its records from the migration.
        if self.older_records {
            return Err(crate::legacy::NOT_SET_ASIDE.into());
        }
        let (mut user, machine) = self.split();
        let sealed = crate::helper::sealed();
        if sealed && (!part_is_empty(&user) || self.stray.is_some()) {
            return Err(HELPER_PER_USER.into());
        }
        let mut loaded = self.machine_loaded.lock().unwrap_or_else(|e| e.into_inner());
        let changed = part_value(&machine) != loaded.clone().unwrap_or_else(|| part_value(&Backup::default()));
        let mut stray = self.stray.as_deref();
        if changed {
            if let Some(r) = &self.machine_blocked {
                return Err(r.clone());
            }
            if !elevated {
                return Err(ADMIN_FOR_MACHINE.into());
            }
            // Not set up yet: set up first, then save this change. Setup sets
            // any older records in the per-user file aside for the migration,
            // so they aren't written back here.
            if !crate::protected::store_state()? {
                ensure_store_with(path)?;
                stray = None;
            }
            if loaded.is_some() && *loaded != Some(stored_machine_value()?) {
                return Err(CHANGED_MEANWHILE.into());
            }
            save_machine(&machine)?;
            *loaded = Some(stored_machine_value()?);
        }
        drop(loaded);
        if let Some(s) = stray {
            user.absorb(s);
        }
        if sealed {
            return Ok(());
        }
        user.save_to(path)
    }

    /// The per-user file's own refusals (locked, damaged, or from a newer Warden).
    fn user_guard(&self, path: &std::path::Path) -> Result<(), String> {
        if self.damaged {
            return Err(damaged_message(path));
        }
        if self.unreadable {
            return Err(format!(
                "Warden couldn't read its backup file (another program may be using it), so nothing was changed. \
                 Try again in a moment. If this keeps happening, check {}.",
                path.display()
            ));
        }
        if self.read_only {
            return Err("Warden's backup file was written by a newer version of Warden. This version won't change \
                        it, so no settings can be changed until the newer version is used."
                .into());
        }
        Ok(())
    }

    pub(crate) fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        self.user_guard(path)?;
        let mut out = self.clone();
        out.version = out.version.max(BACKUP_VERSION);
        let json = serde_json::to_string_pretty(&out).map_err(|e| format!("backup encode: {e}"))?;
        crate::safe_fs::replace_file(path, json.as_bytes()).map_err(|e| format!("backup save: {e}"))
    }

    pub fn has(&self, id: &str) -> bool {
        self.tweaks.contains_key(id)
    }

    /// Record the current value of each target for `id` through `read` (the
    /// registry in Warden, a map in tests). Values already backed up for `id`
    /// are never re-read or overwritten, so the true original is kept (first
    /// write wins).
    pub(crate) fn record_with(
        &mut self,
        id: &str,
        targets: &[(&str, &str, &str)],
        mut read: impl FnMut(&str, &str, &str) -> Result<Option<RegValue>, String>,
    ) -> Result<(), String> {
        let mut new_entries = Vec::new();
        {
            let existing = self.tweaks.get(id);
            for &(root, path, name) in targets {
                let known = existing.map(|v| v.iter().any(|e| e.same_target(root, path, name))).unwrap_or(false);
                if known || new_entries.iter().any(|e: &RegEntry| e.same_target(root, path, name)) {
                    continue;
                }
                let original = read(root, path, name)?;
                new_entries.push(RegEntry {
                    root: root.to_string(),
                    path: path.to_string(),
                    name: name.to_string(),
                    original,
                    written: None,
                    origin: Some(Origin::Current),
                    device: None,
                });
            }
        }
        self.tweaks.entry(id.to_string()).or_default().extend(new_entries);
        Ok(())
    }

    /// Drop the entries of `id` whose registry key no longer exists (a removed
    /// service or adapter took it along): nothing is left to put back, and
    /// Warden never recreates it. Returns those keys; keys that can't be read
    /// are left for the restore.
    pub(crate) fn drop_missing_keys(
        &mut self,
        id: &str,
        mut exists: impl FnMut(&str, &str) -> Result<bool, String>,
    ) -> Vec<String> {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return Vec::new();
        };
        let mut gone = Vec::new();
        entries.retain(|e| {
            let missing = exists(&e.root, &e.path) == Ok(false);
            if missing {
                gone.push(format!("{}\\{}\\{}", e.root, e.path, e.name));
            }
            !missing
        });
        if entries.is_empty() {
            self.tweaks.remove(id);
        }
        gone
    }

    /// Follow a network adapter whose driver key got another number: `moved`
    /// gives an entry's new key (None: it's where it was, or can't be found).
    pub(crate) fn follow_devices(&mut self, id: &str, moved: impl FnMut(&RegEntry) -> Option<String>) {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return;
        };
        // All looked up first: two adapters may have swapped numbers.
        let new: Vec<Option<String>> = entries.iter().map(moved).collect();
        for (e, path) in entries.iter_mut().zip(new) {
            e.path = path.unwrap_or_else(|| std::mem::take(&mut e.path));
        }
    }

    /// Drop the entries of `id` that belong to a network adapter whose driver
    /// key is gone or now belongs to another adapter: there is nothing left
    /// to put back. Returns those keys. `device` reads the adapter id in a
    /// key (`Ok(None)`: none there); entries without an adapter id, and keys
    /// that can't be read, are left as they are.
    pub(crate) fn drop_other_devices(
        &mut self,
        id: &str,
        mut device: impl FnMut(&RegEntry) -> Result<Option<String>, String>,
    ) -> Vec<String> {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return Vec::new();
        };
        let mut gone = Vec::new();
        entries.retain(|e| {
            let Some(own) = &e.device else {
                return true;
            };
            match device(e) {
                Ok(now) if !now.as_deref().is_some_and(|n| n.eq_ignore_ascii_case(own)) => {
                    gone.push(format!("{}\\{}\\{}", e.root, e.path, e.name));
                    false
                }
                _ => true,
            }
        });
        if entries.is_empty() {
            self.tweaks.remove(id);
        }
        gone
    }

    /// [`Backup::note_written`] just before the write, for values without a
    /// note: one of an earlier write is still true until the new one is made.
    pub(crate) fn note_planned(&mut self, id: &str, planned: &[(&str, &str, &str, &RegValue)]) {
        for e in self.tweaks.get_mut(id).into_iter().flatten().filter(|e| e.written.is_none()) {
            if let Some((.., v)) = planned.iter().find(|(r, p, n, _)| e.same_target(r, p, n)) {
                e.written = Some((*v).clone());
            }
        }
    }

    /// Note the values Warden wrote for `id` (audit C3), so Revert can tell
    /// whether they were changed since.
    pub(crate) fn note_written(&mut self, id: &str, written: &[(&str, &str, &str, &RegValue)]) {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return;
        };
        for e in entries.iter_mut() {
            if let Some((.., v)) = written.iter().find(|(r, p, n, _)| e.same_target(r, p, n)) {
                e.written = Some((*v).clone());
            }
        }
    }

    /// Before a Revert (audit C3): drop the entries of `id` whose value is no
    /// longer what Warden wrote. That later choice is kept and Warden stops
    /// managing it. Returns the names of those values. Entries whose value is
    /// the original again (or never changed), entries with no recorded write,
    /// entries `allowed` rejects (reported by the restore instead), and
    /// values that can't be read are left for the restore, as before; a value
    /// of a kind Warden never writes was changed.
    pub(crate) fn drop_changed_since_write(
        &mut self,
        id: &str,
        allowed: impl Fn(&str, &str, &str) -> bool,
        mut read: impl FnMut(&str, &str, &str) -> Result<Option<RegValue>, String>,
    ) -> Vec<String> {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return Vec::new();
        };
        let mut changed = Vec::new();
        entries.retain(|e| {
            let Some(w) = &e.written else {
                return true;
            };
            if !allowed(&e.root, &e.path, &e.name) {
                return true;
            }
            let same = match read(&e.root, &e.path, &e.name) {
                Ok(now) => now.as_ref() == Some(w) || now == e.original,
                Err(why) => !why.contains(OTHER_FORM),
            };
            if !same {
                changed.push(format!("{}\\{}\\{}", e.root, e.path, e.name));
            }
            same
        });
        if entries.is_empty() {
            self.tweaks.remove(id);
        }
        changed
    }

    /// Restore every original value of `id`. Successfully restored entries are
    /// dropped; failed ones stay so a later revert can retry. Does not save.
    pub fn restore(&mut self, id: &str) -> Result<(), String> {
        self.restore_allowed_with(
            id,
            |root, path, name| crate::tweaks::restore_target_allowed(id, root, path, name),
            write_value,
            delete_value,
        )
    }

    /// `restore_with`, restricted to the entries `allowed` accepts: the
    /// registry values that tweak can ever write. Anything else in the file
    /// (an entry added by another program or a hand edit) is never written,
    /// stays in the file untouched, and makes the result an error that names
    /// it (security audit S1: backup.json is writable without admin rights,
    /// but Revert may run elevated).
    pub(crate) fn restore_allowed_with(
        &mut self,
        id: &str,
        allowed: impl Fn(&str, &str, &str) -> bool,
        write: impl FnMut(&str, &str, &str, &RegValue) -> Result<(), String>,
        delete: impl FnMut(&str, &str, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(entries) = self.tweaks.get_mut(id) else {
            return Ok(());
        };
        let (ok, foreign): (Vec<RegEntry>, Vec<RegEntry>) =
            std::mem::take(entries).into_iter().partition(|e| allowed(&e.root, &e.path, &e.name));
        *entries = ok;
        let r = self.restore_with(id, write, delete);
        if foreign.is_empty() {
            return r;
        }
        let names: Vec<String> = foreign.iter().map(|e| format!("{}\\{}\\{}", e.root, e.path, e.name)).collect();
        self.tweaks.entry(id.to_string()).or_default().extend(foreign);
        let msg = format!(
            "Warden's backup file lists values this change never touches, so Warden didn't restore them (the file \
             may have been edited by another program): {}",
            names.join("; ")
        );
        Err(match r {
            Ok(()) => msg,
            Err(e) => format!("{e}; {msg}"),
        })
    }

    /// `restore` with injectable registry writes (pure; used by tests). An
    /// original value is written back with its own type and data; a value
    /// that didn't exist before Warden is deleted. Repeating it is safe: a
    /// fully restored tweak has no entries left.
    pub(crate) fn restore_with(
        &mut self,
        id: &str,
        mut write: impl FnMut(&str, &str, &str, &RegValue) -> Result<(), String>,
        mut delete: impl FnMut(&str, &str, &str) -> Result<(), String>,
    ) -> Result<(), String> {
        let Some(entries) = self.tweaks.remove(id) else {
            return Ok(());
        };
        let mut failed = Vec::new();
        let mut errors = Vec::new();
        for e in entries {
            let r = match &e.original {
                Some(v) => write(&e.root, &e.path, &e.name, v),
                None => delete(&e.root, &e.path, &e.name),
            };
            if let Err(err) = r {
                errors.push(format!("{}\\{}\\{}: {err}", e.root, e.path, e.name));
                failed.push(e);
            }
        }
        if failed.is_empty() {
            Ok(())
        } else {
            self.tweaks.insert(id.to_string(), failed);
            Err(errors.join("; "))
        }
    }
}

// ---------------------------------------------------------------------------
// Registry helpers (always the native 64-bit view for HKLM)
// ---------------------------------------------------------------------------

pub fn root_key(root: &str) -> Result<RegKey, String> {
    match root {
        "HKCU" => Ok(RegKey::predef(HKEY_CURRENT_USER)),
        "HKLM" => Ok(RegKey::predef(HKEY_LOCAL_MACHINE)),
        other => Err(format!("unsupported registry root {other}")),
    }
}

/// Open a key for reading. `Ok(None)` if it does not exist.
pub fn open_read(root: &str, path: &str) -> Result<Option<RegKey>, String> {
    match root_key(root)?.open_subkey_with_flags(path, KEY_READ | KEY_WOW64_64KEY) {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{root}\\{path}: {e}")),
    }
}

/// `read_value` for backups: refuses REG_EXPAND_SZ too, because Warden would
/// restore it as REG_SZ and so change its type. Nothing is applied then.
/// Also used for the values a failed apply puts back (tweaks::apply_registry).
pub(crate) fn read_value_exact(root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
    read_raw(root, path, name)?.map(|raw| decode_value(root, path, name, &raw, true)).transpose()
}

/// Read a value. `Ok(None)` if the key or value does not exist.
/// Errors on access problems or value types Warden cannot restore.
/// REG_EXPAND_SZ is read as a string (for display); backups use
/// `read_value_exact`, which refuses it.
pub fn read_value(root: &str, path: &str, name: &str) -> Result<Option<RegValue>, String> {
    read_raw(root, path, name)?.map(|raw| decode_value(root, path, name, &raw, false)).transpose()
}

/// The raw data and type of a value. `Ok(None)` if the key or value does not exist.
fn read_raw(root: &str, path: &str, name: &str) -> Result<Option<winreg::RegValue>, String> {
    let Some(key) = open_read(root, path)? else {
        return Ok(None);
    };
    match key.get_raw_value(name) {
        Ok(r) => Ok(Some(r)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{root}\\{path}\\{name}: {e}")),
    }
}

/// In the error of a value that was read but isn't of a kind Warden writes.
pub(crate) const OTHER_FORM: &str = "not modifying";

/// Pure: a raw registry value as one Warden can write back exactly, or why
/// not. A DWORD must be exactly 4 bytes: a longer one would be restored
/// shortened, so its data would change. `exact` (backups, and the values a
/// failed apply puts back) also refuses REG_EXPAND_SZ, which Warden would
/// restore as REG_SZ. Strings are UTF-16, ending at the first NUL.
pub(crate) fn decode_value(
    root: &str,
    path: &str,
    name: &str,
    raw: &winreg::RegValue,
    exact: bool,
) -> Result<RegValue, String> {
    match &raw.vtype {
        REG_DWORD if raw.bytes.len() == 4 => {
            let b = &raw.bytes;
            Ok(RegValue::Dword(u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
        }
        REG_DWORD => Err(format!("{root}\\{path}\\{name}: malformed DWORD; {OTHER_FORM}")),
        REG_EXPAND_SZ if exact => Err(format!(
            "{root}\\{path}\\{name}: is an expandable string, which Warden can't restore exactly; {OTHER_FORM}"
        )),
        REG_SZ | REG_EXPAND_SZ => {
            // As winreg's String decoding (UTF-16, trailing NULs dropped), but
            // without its cast of the byte buffer to u16, which is misaligned
            // for an empty value.
            let words: Vec<u16> = raw.bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
            let mut s = String::from_utf16_lossy(&words);
            while s.ends_with('\u{0}') {
                s.pop();
            }
            Ok(RegValue::Sz(s))
        }
        other => Err(format!("{root}\\{path}\\{name}: unexpected value type {other:?}; {OTHER_FORM}")),
    }
}

/// Write a value, creating the key if needed.
pub fn write_value(root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
    let (key, _) = root_key(root)?
        .create_subkey_with_flags(path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
        .map_err(|e| format!("{root}\\{path}: {e}"))?;
    let r = match value {
        RegValue::Dword(d) => key.set_value(name, d),
        RegValue::Sz(s) => key.set_value(name, s),
    };
    r.map_err(|e| format!("{root}\\{path}\\{name}: {e}"))
}

/// `write_value` into a key that must already exist (audit C8). A missing key
/// means the device it belonged to is gone: nothing is created.
pub fn write_existing_value(root: &str, path: &str, name: &str, value: &RegValue) -> Result<(), String> {
    let key = match root_key(root)?.open_subkey_with_flags(path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(format!(
                "{root}\\{path}: no longer exists (the network adapter was removed or replaced), so Warden didn't \
                 recreate it"
            ))
        }
        Err(e) => return Err(format!("{root}\\{path}: {e}")),
    };
    let r = match value {
        RegValue::Dword(d) => key.set_value(name, d),
        RegValue::Sz(s) => key.set_value(name, s),
    };
    r.map_err(|e| format!("{root}\\{path}\\{name}: {e}"))
}

/// Does this registry key exist?
pub fn key_exists(root: &str, path: &str) -> Result<bool, String> {
    open_read(root, path).map(|k| k.is_some())
}

/// Delete a value. Missing key/value is not an error.
pub fn delete_value(root: &str, path: &str, name: &str) -> Result<(), String> {
    let key = match root_key(root)?.open_subkey_with_flags(path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{root}\\{path}: {e}")),
    };
    match key.delete_value(name) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("{root}\\{path}\\{name}: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::proptest_dir as temp_dir;

    #[test]
    fn record_is_first_write_wins() {
        let mut b = Backup::default();
        let targets = [("HKCU", r"Software\X", "A"), ("HKCU", r"Software\X", "B")];
        // First apply: A=1, B missing.
        b.record_with("t", &targets, |_, _, n| Ok(if n == "A" { Some(RegValue::Dword(1)) } else { None })).unwrap();
        // Second apply sees Warden's own values; they must not replace the originals.
        b.record_with("t", &targets, |_, _, _| Ok(Some(RegValue::Dword(0)))).unwrap();
        // Same target with different case is still the same value.
        b.record_with("t", &[("hkcu", r"software\x", "a")], |_, _, _| Ok(Some(RegValue::Dword(9)))).unwrap();
        let e = &b.tweaks["t"];
        assert_eq!(e.len(), 2);
        assert_eq!(e[0].original, Some(RegValue::Dword(1)));
        assert_eq!(e[1].original, None);
    }

    #[test]
    fn record_dedupes_within_one_call_and_propagates_errors() {
        let mut b = Backup::default();
        let t = [("HKLM", "P", "N"), ("HKLM", "p", "n")];
        b.record_with("x", &t, |_, _, _| Ok(None)).unwrap();
        assert_eq!(b.tweaks["x"].len(), 1);
        let mut b2 = Backup::default();
        assert!(b2.record_with("y", &t, |_, _, _| Err("denied".into())).is_err());
        assert!(!b2.has("y"));
    }

    /// The five MMCSS values Warden 0.3 wrote, as a 0.3 backup would hold them.
    fn legacy_mmcss_backup() -> Backup {
        let e = |name: &str, original: Option<RegValue>| RegEntry {
            device: None,
            root: "HKLM".into(),
            path: "Games".into(),
            name: name.into(),
            original,
            written: None,
            origin: None,
        };
        let mut b = Backup::default();
        b.tweaks.insert(
            "mmcss_games".into(),
            vec![
                e("SystemResponsiveness", Some(RegValue::Dword(20))),
                e("GPU Priority", Some(RegValue::Dword(8))),
                e("Priority", Some(RegValue::Dword(2))),
                e("Scheduling Category", Some(RegValue::Sz("Medium".into()))),
                e("SFIO Priority", None),
            ],
        );
        b.tweaks.insert("game_mode".into(), vec![e("Other", None)]);
        b
    }

    #[test]
    fn retired_restore_uses_original_types_deletes_new_values_and_repeats_safely() {
        let mut b = legacy_mmcss_backup();
        let mut writes = Vec::new();
        let mut deletes = Vec::new();
        b.restore_with(
            "mmcss_games",
            |_, _, n, v| {
                writes.push((n.to_string(), v.clone()));
                Ok(())
            },
            |_, _, n| {
                deletes.push(n.to_string());
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(writes.len(), 4);
        assert!(writes.contains(&("Scheduling Category".into(), RegValue::Sz("Medium".into()))), "REG_SZ kept");
        assert!(writes.contains(&("SystemResponsiveness".into(), RegValue::Dword(20))), "DWORD kept");
        assert_eq!(deletes, ["SFIO Priority"], "a value that didn't exist is removed");
        assert!(!b.has("mmcss_games"));
        assert!(b.has("game_mode"), "other backups untouched");
        // Repeating it is a no-op.
        b.restore_with("mmcss_games", |_, _, _, _| panic!("no write"), |_, _, _| panic!("no delete")).unwrap();
    }

    #[test]
    fn retired_restore_failure_keeps_the_original_backup() {
        let mut b = legacy_mmcss_backup();
        let r = b.restore_with(
            "mmcss_games",
            |_, _, n, _| if n == "Priority" { Err("denied".into()) } else { Ok(()) },
            |_, _, _| Ok(()),
        );
        assert!(r.is_err());
        let left = &b.tweaks["mmcss_games"];
        assert_eq!(left.len(), 1, "only the failed value stays, for a retry");
        assert_eq!((left[0].name.as_str(), &left[0].original), ("Priority", &Some(RegValue::Dword(2))));
    }

    #[test]
    fn v03_backup_loads_and_upgrades_version_on_save() {
        let dir = temp_dir("v03");
        let p = dir.join("backup.json");
        // Exact shape written by v0.3.0 (no version field).
        std::fs::write(
            &p,
            r#"{"tweaks":{"game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]},
               "extras":{"ifeo_created:game.exe":"1"},"game_priorities":["game.exe"]}"#,
        )
        .unwrap();
        let b = Backup::load_from(&p);
        assert_eq!(b.version, 0);
        assert!(!b.read_only);
        assert_eq!(b.tweaks["game_mode"][0].original, Some(RegValue::Dword(0)));
        assert_eq!(b.game_priorities, vec!["game.exe".to_string()]);
        assert_eq!(b.extras["ifeo_created:game.exe"], "1");
        b.save_to(&p).unwrap();
        let again = Backup::load_from(&p);
        assert_eq!(again.version, BACKUP_VERSION);
        assert_eq!(again.game_priorities, b.game_priorities, "nothing lost on re-save");
        assert_eq!(again.tweaks["game_mode"][0].original, Some(RegValue::Dword(0)));
    }

    #[test]
    fn corrupt_backup_is_preserved_before_anything_can_overwrite_it() {
        let dir = temp_dir("corrupt");
        let p = dir.join("backup.json");
        std::fs::write(&p, "{ this is not json").unwrap();
        let b = Backup::load_from(&p);
        assert!(b.tweaks.is_empty());
        // Load again: the same damaged content is kept once, never overwritten.
        let _ = Backup::load_from(&p);
        let copies: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1, "one copy per distinct damaged content");
        for c in copies {
            assert_eq!(std::fs::read_to_string(c.path()).unwrap(), "{ this is not json");
        }
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ this is not json", "original untouched by load");
        // Different damaged content gets its own copy; the first is kept.
        std::fs::write(&p, "{ also broken").unwrap();
        let _ = Backup::load_from(&p);
        let n = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
            .count();
        assert_eq!(n, 2);
        // Audit C6: while damaged, nothing is saved over it (an empty backup
        // would make the next change record Warden's own values as originals).
        let b = Backup::load_from(&p);
        assert!(b.damaged);
        assert!(b.save_to(&p).unwrap_err().contains("damaged"));
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "{ also broken", "never saved over");
        // The user removes it to start a new backup: saving works again.
        std::fs::remove_file(&p).unwrap();
        let b = Backup::load_from(&p);
        assert!(!b.damaged);
        b.save_to(&p).unwrap();
    }

    #[test]
    fn damaged_priority_record_keeps_one_copy_and_the_rest_loads() {
        let dir = temp_dir("prio-damaged");
        let p = dir.join("backup.json");
        let text = r#"{"version":1,"extras":{"k":"v"},"priority":{"version":1,"migrated_v03":true,
            "entries":[{"Record":{"exe":"bad.exe","wrote":"3"}}]}}"#;
        std::fs::write(&p, text).unwrap();
        for _ in 0..3 {
            let b = Backup::load_from(&p);
            assert_eq!(b.extras["k"], "v", "everything else still loads");
            assert!(!b.read_only);
            assert!(matches!(&b.priority.entries[0], crate::priority::Entry::Unclear { exe, .. } if exe == "bad.exe"));
        }
        let copies: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1, "one copy of the original, not one per load");
        assert_eq!(std::fs::read_to_string(copies[0].path()).unwrap(), text);
    }

    /// A backup.json in the exact shape v0.3 wrote (no "version"), holding the
    /// retired MMCSS tweak, plus the same content as v0.4 writes it.
    const V03_MMCSS_BACKUP: &str = r#"{
  "tweaks": {
    "mmcss_games": [
      { "root": "HKLM", "path": "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile", "name": "SystemResponsiveness", "original": { "Dword": 20 } },
      { "root": "HKLM", "path": "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile\\Tasks\\Games", "name": "GPU Priority", "original": { "Dword": 8 } },
      { "root": "HKLM", "path": "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile\\Tasks\\Games", "name": "Priority", "original": { "Dword": 2 } },
      { "root": "HKLM", "path": "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile\\Tasks\\Games", "name": "Scheduling Category", "original": { "Sz": "Medium" } },
      { "root": "HKLM", "path": "SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Multimedia\\SystemProfile\\Tasks\\Games", "name": "SFIO Priority", "original": null }
    ],
    "game_mode": [
      { "root": "HKCU", "path": "Software\\Microsoft\\GameBar", "name": "AutoGameModeEnabled", "original": { "Dword": 0 } }
    ]
  },
  "extras": { "power_plan.previous": "381b4222-f694-41f0-9685-ff5bb260df2e" },
  "game_priorities": []
}"#;

    fn check_mmcss_entries(b: &Backup) {
        let e = &b.tweaks["mmcss_games"];
        assert_eq!(e.len(), 5);
        let orig = |n: &str| e.iter().find(|x| x.name == n).unwrap().original.clone();
        assert_eq!(orig("SystemResponsiveness"), Some(RegValue::Dword(20)));
        assert_eq!(orig("Priority"), Some(RegValue::Dword(2)));
        assert_eq!(orig("Scheduling Category"), Some(RegValue::Sz("Medium".into())));
        assert_eq!(orig("SFIO Priority"), None, "absent-before stays absent");
        assert!(b.has("game_mode"));
        assert_eq!(
            b.extras.get("power_plan.previous").map(String::as_str),
            Some("381b4222-f694-41f0-9685-ff5bb260df2e")
        );
    }

    #[test]
    fn v03_and_v04_backups_with_retired_mmcss_load_survive_saving_and_restore() {
        let dir = temp_dir("compat");
        let p = dir.join("backup.json");
        let v04 = V03_MMCSS_BACKUP.replacen('{', "{\n  \"version\": 1,", 1);
        let with_bom = format!("\u{feff}{V03_MMCSS_BACKUP}");
        for (label, text) in [("v0.3", V03_MMCSS_BACKUP.to_string()), ("v0.4", v04), ("v0.3 + BOM", with_bom)] {
            std::fs::write(&p, &text).unwrap();
            let b = Backup::load_from(&p);
            assert!(b.from_file && !b.read_only && !b.unreadable, "{label}");
            check_mmcss_entries(&b);
            // Saving (as any v0.4 change does) keeps the retired backup intact.
            b.save_to(&p).unwrap();
            let mut b = Backup::load_from(&p);
            assert!(b.from_file && !b.unversioned, "{label}: re-saved with a version");
            check_mmcss_entries(&b);
            // Restoring it uses the stored types and leaves everything else.
            let (mut w, mut d) = (Vec::new(), Vec::new());
            b.restore_with(
                "mmcss_games",
                |_, _, n, v| {
                    w.push((n.to_string(), v.clone()));
                    Ok(())
                },
                |_, _, n| {
                    d.push(n.to_string());
                    Ok(())
                },
            )
            .unwrap();
            assert_eq!(w.len(), 4, "{label}");
            assert!(w.contains(&("Scheduling Category".into(), RegValue::Sz("Medium".into()))));
            assert_eq!(d, ["SFIO Priority"]);
            b.save_to(&p).unwrap();
            let b = Backup::load_from(&p);
            assert!(!b.has("mmcss_games") && b.has("game_mode"), "{label}");
        }
        assert!(
            !std::fs::read_dir(&dir.0)
                .unwrap()
                .filter_map(|e| e.ok())
                .any(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-")),
            "no valid file was treated as damaged"
        );
    }

    #[test]
    fn load_outcome_flags() {
        let dir = temp_dir("flags");
        let p = dir.join("backup.json");
        let b = Backup::load_from(&p);
        assert!(!b.from_file && !b.unversioned && !b.unreadable, "missing file");
        std::fs::write(&p, "{ not json").unwrap();
        let b = Backup::load_from(&p);
        assert!(!b.from_file && !b.unversioned, "unparsable file");
        std::fs::write(&p, r#"{"extras":{}}"#).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.from_file && b.unversioned, "saved by v0.3");
        std::fs::write(&p, r#"{"version":1}"#).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.from_file && !b.unversioned);
    }

    #[test]
    fn invalid_utf8_backup_is_preserved_once_and_never_saved_over() {
        let dir = temp_dir("utf8");
        let p = dir.join("backup.json");
        std::fs::write(&p, [0xFFu8, 0xFE, 0x00]).unwrap();
        for _ in 0..3 {
            let b = Backup::load_from(&p);
            assert!(!b.unreadable && !b.from_file && b.damaged);
        }
        let copies: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with("backup.corrupt-"))
            .collect();
        assert_eq!(copies.len(), 1);
        assert_eq!(std::fs::read(copies[0].path()).unwrap(), vec![0xFFu8, 0xFE, 0x00]);
        assert!(Backup::load_from(&p).save_to(&p).is_err(), "never saved over (audit C6)");
        assert_eq!(std::fs::read(&p).unwrap(), vec![0xFFu8, 0xFE, 0x00]);
    }

    #[test]
    fn backup_with_a_bom_loads_normally() {
        let dir = temp_dir("bom");
        let p = dir.join("backup.json");
        std::fs::write(&p, "\u{FEFF}{\"version\":1,\"extras\":{\"k\":\"v\"}}").unwrap();
        let b = Backup::load_from(&p);
        assert!(b.from_file && !b.unversioned);
        assert_eq!(b.extras["k"], "v");
        assert!(std::fs::read_dir(&dir.0).unwrap().count() == 1, "no corrupt copy");
    }

    #[test]
    fn unreadable_backup_is_never_saved_over() {
        let dir = temp_dir("unreadable");
        let p = dir.join("backup.json");
        // A directory with the file's name: exists, but read_to_string fails.
        std::fs::create_dir_all(&p).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.unreadable && !b.from_file);
        assert!(b.save_to(&p).is_err());
        assert!(p.is_dir(), "untouched");
    }

    #[test]
    fn newer_priority_section_makes_the_file_read_only() {
        let dir = temp_dir("prio-newer");
        let p = dir.join("backup.json");
        let text = r#"{"version":1,"priority":{"version":99,"entries":[]}}"#;
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.read_only);
        assert!(b.save_to(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
    }

    #[test]
    fn newer_backup_is_never_overwritten() {
        let dir = temp_dir("newer");
        let p = dir.join("backup.json");
        let text = r#"{"version":99,"tweaks":{},"future":{"x":1}}"#;
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.read_only);
        assert!(b.save_to(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        // A newer file this version can't even parse: still read-only, never
        // treated as damaged.
        let text = r#"{"version":7,"tweaks":{"t":[{"root":"HKCU","path":"P","name":"N","original":{"Qword":1}}]}}"#;
        std::fs::write(&p, text).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.read_only);
        assert!(b.save_to(&p).is_err());
        assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "no corrupt copy for a newer file");
    }

    #[test]
    fn missing_or_empty_backup_is_empty_without_copies() {
        let dir = temp_dir("missing");
        let p = dir.join("backup.json");
        assert!(Backup::load_from(&p).tweaks.is_empty());
        std::fs::write(&p, "  ").unwrap();
        assert!(Backup::load_from(&p).tweaks.is_empty());
        assert_eq!(std::fs::read_dir(&dir.0).unwrap().count(), 1, "no corrupt copy for empty/missing");
    }

    #[test]
    fn value_description() {
        assert_eq!(describe_value(None), "(not set)");
        assert_eq!(describe_value(Some(&RegValue::Dword(1))), "1");
        assert_eq!(describe_value(Some(&RegValue::Dword(0xFFFF_FFFF))), "0xFFFFFFFF");
        assert_eq!(describe_value(Some(&RegValue::Sz("High".into()))), "\"High\"");
    }
}

#[cfg(test)]
mod restore_guard_tests {
    use super::*;

    fn entry(root: &str, path: &str, name: &str, v: Option<RegValue>) -> RegEntry {
        RegEntry {
            device: None,
            root: root.into(),
            path: path.into(),
            name: name.into(),
            original: v,
            written: None,
            origin: None,
        }
    }

    #[test]
    fn entries_outside_the_tweak_are_never_written_and_stay_in_the_file() {
        let mut b = Backup::default();
        b.tweaks.insert(
            "game_mode".into(),
            vec![
                entry("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled", Some(RegValue::Dword(0))),
                // Planted: an IFEO debugger for an accessibility tool.
                entry(
                    "HKLM",
                    r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Image File Execution Options\sethc.exe",
                    "Debugger",
                    Some(RegValue::Sz(r"C:\evil.exe".into())),
                ),
            ],
        );
        let mut written = Vec::new();
        let r = b.restore_allowed_with(
            "game_mode",
            |root, path, name| crate::tweaks::restore_target_allowed("game_mode", root, path, name),
            |root, path, name, _| {
                written.push(format!("{root}\\{path}\\{name}"));
                Ok(())
            },
            |_, _, _| Ok(()),
        );
        assert_eq!(written, vec![r"HKCU\Software\Microsoft\GameBar\AutoGameModeEnabled".to_string()]);
        let e = r.unwrap_err();
        assert!(e.contains("Debugger") && e.contains("never touches"), "{e}");
        let left = &b.tweaks["game_mode"];
        assert_eq!(left.len(), 1, "the planted entry stays for inspection");
        assert_eq!(left[0].name, "Debugger");
    }

    #[test]
    fn unknown_ids_restore_nothing() {
        let mut b = Backup::default();
        b.tweaks.insert(
            "made_up".into(),
            vec![entry("HKLM", r"SYSTEM\CurrentControlSet\Services\X", "ImagePath", Some(RegValue::Sz("x".into())))],
        );
        let r = b.restore_allowed_with(
            "made_up",
            |root, path, name| crate::tweaks::restore_target_allowed("made_up", root, path, name),
            |_, _, _, _| panic!("no write"),
            |_, _, _| panic!("no delete"),
        );
        assert!(r.is_err());
        assert!(b.has("made_up"));
    }

    #[test]
    fn durable_save_round_trips() {
        let _dir = util::scratch_data_dir("durable-backup");
        // A per-user record, saved unelevated: the result must not depend on
        // whether the test runner has admin rights (an unknown key counts as
        // machine-wide and would need them).
        let key = "startup_approved:RunUser|durable";
        assert!(!extra_is_machine(key));
        let mut b = Backup::default();
        b.extras.insert(key.into(), "v".into());
        b.save_split(&backup_path(), false).unwrap();
        assert_eq!(Backup::load().extras.get(key).map(String::as_str), Some("v"));
        assert!(!backup_path().with_extension("json.tmp").exists(), "no temp file left behind");
    }
}

#[cfg(test)]
mod protected_store_tests {
    //! The per-user / protected split (A1), on throwaway folders only. The
    //! `elevated` flag is passed in; the folder permissions themselves are
    //! tested in crate::protected.
    use super::*;

    fn dword(root: &str, path: &str, name: &str, v: u32) -> RegEntry {
        RegEntry {
            device: None,
            root: root.into(),
            path: path.into(),
            name: name.into(),
            original: Some(RegValue::Dword(v)),
            written: None,
            origin: None,
        }
    }
    const HAGS: (&str, &str, &str) = ("HKLM", r"SYSTEM\CurrentControlSet\Control\GraphicsDrivers", "HwSchMode");
    const GAME: (&str, &str, &str) = ("HKCU", r"Software\Microsoft\GameBar", "AutoGameModeEnabled");

    /// Machine-wide and per-user records together, in this version's format
    /// (as a program planting records in the per-user file would write them).
    /// Files of Warden versions before 0.7.0 are tested in `crate::legacy`.
    fn mixed_records() -> Backup {
        let mut b = Backup { version: BACKUP_VERSION, ..Default::default() };
        b.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        b.tweaks.insert("game_mode".into(), vec![dword(GAME.0, GAME.1, GAME.2, 0)]);
        b.extras.insert("correction.fix_cpu_boost".into(), "{}".into());
        b.extras.insert("startup_approved:RunUser|Spotify".into(), "absent".into());
        b.extras.insert("startup_approved:RunMachine|Vendor".into(), "absent".into());
        b
    }

    /// The same records saved by this version, elevated (sets the store up).
    fn saved_records() {
        mixed_records().save_split(&backup_path(), true).unwrap();
    }

    fn write_user_file(b: &Backup) {
        std::fs::write(backup_path(), serde_json::to_string_pretty(b).unwrap()).unwrap();
    }

    fn user_file() -> Backup {
        serde_json::from_str(&std::fs::read_to_string(backup_path()).unwrap()).unwrap()
    }

    /// The second fallback closed in A1 verification: a store that exists but
    /// whose machine-backup.json is gone never makes per-user records count.
    /// Machine-wide changes pause instead.
    #[test]
    fn a_store_missing_its_backup_file_pauses_and_never_falls_back() {
        let _d = util::scratch_data_dir("a1-missing-file");
        ensure_store().unwrap();
        std::fs::remove_file(machine_file_path()).unwrap();
        write_user_file(&mixed_records());
        let b = Backup::load();
        assert!(b.machine_blocked.as_deref().unwrap_or("").contains("missing"), "{:?}", b.machine_blocked);
        assert!(!b.has("hags"), "a planted HKLM record is never used");
        assert!(b.has("game_mode"), "per-user records still work");
        b.save_split(&backup_path(), true).unwrap();
        assert!(user_file().tweaks.contains_key("hags"), "written back untouched, never discarded");
        assert!(!machine_file_path().exists(), "never recreated from the per-user file");
    }

    /// Setting up on a fresh install (no 0.6 data): the store exists with an
    /// empty machine backup, and later planted per-user records don't count.
    #[test]
    fn setup_on_a_fresh_install_closes_the_window_for_planted_records() {
        let _d = util::scratch_data_dir("a1-fresh");
        ensure_store().unwrap();
        assert!(machine_file_path().exists());
        write_user_file(&mixed_records());
        let b = Backup::load();
        assert!(!b.has("hags"));
        assert!(b.stray.is_some(), "kept and written back, never used");
    }

    /// Unelevated readers (status, History, the uninstaller check) never
    /// create the store or change either file.
    #[test]
    fn unelevated_loads_change_nothing() {
        let _d = util::scratch_data_dir("a1-readonly");
        write_user_file(&mixed_records());
        let before = std::fs::read(backup_path()).unwrap();
        crate::protected::set_test_elevated(Some(false));
        set_up_protected_store();
        let b = Backup::load();
        assert!(!b.has("hags"), "machine-wide records in the per-user file are never used, even before setup");
        assert!(b.has("game_mode"));
        assert!(ensure_store().is_err());
        let _ = crate::legacy::pending();
        let _ = crate::net_dns::has_dns_backup();
        let _ = crate::history::backup_info();
        crate::protected::set_test_elevated(None);
        assert_eq!(crate::protected::store_state(), Ok(false), "no store created");
        assert_eq!(std::fs::read(backup_path()).unwrap(), before, "user file untouched");
    }

    fn machine_file() -> Option<Backup> {
        std::fs::read_to_string(machine_file_path()).ok().map(|t| serde_json::from_str(&t).unwrap())
    }

    #[test]
    fn classification() {
        assert!(tweak_is_machine("hags", &[dword(HAGS.0, HAGS.1, HAGS.2, 1)]));
        assert!(!tweak_is_machine("game_mode", &[dword(GAME.0, GAME.1, GAME.2, 1)]));
        assert!(tweak_is_machine("power_plan", &[]), "no registry values: power plan or correction");
        assert!(!tweak_is_machine(&crate::gpu_pref::id_for(r"C:\g.exe"), &[]));
        // A user id with one HKLM entry is machine-wide (and is then subject to
        // the restore checks like any other).
        assert!(tweak_is_machine("game_mode", &[dword(GAME.0, GAME.1, GAME.2, 1), dword(HAGS.0, HAGS.1, HAGS.2, 1)]));
        assert!(!extra_is_machine("startup_approved:RunUser|X"));
        assert!(!extra_is_machine("startup_approved:FolderUser|X"));
        assert!(!extra_is_machine("startup_written:RunUser|X"));
        assert!(!extra_is_machine("startup_written:FolderUser|X"));
        assert!(extra_is_machine("startup_written:RunMachine|X"));
        assert!(extra_is_machine("startup_approved:RunMachine|X"));
        assert!(extra_is_machine("startup_approved:FolderCommon|X"));
        assert!(extra_is_machine("power_plan.created"));
        assert!(extra_is_machine("ifeo_orig:game.exe"));
        assert!(extra_is_machine("anything_else"));
    }

    /// Two people signed in, each with Warden open: the second save of the
    /// two is refused instead of dropping the first one's records.
    #[test]
    fn a_save_never_drops_what_another_warden_saved_since() {
        let _d = util::scratch_data_dir("two-wardens");
        saved_records();
        let hags = |v| vec![dword(HAGS.0, HAGS.1, "Other", v)];
        let (mut a, mut b) = (Backup::load(), Backup::load());
        a.tweaks.insert("fix_trim".into(), hags(1));
        a.save_split(&backup_path(), true).unwrap();
        b.tweaks.insert("network_throttling".into(), hags(2));
        let e = b.save_split(&backup_path(), true).unwrap_err();
        assert!(e.contains("Try again"), "{e}");
        let now = machine_file().unwrap();
        assert!(now.has("fix_trim") && now.has("hags") && !now.has("network_throttling"));
        // The same Warden saves twice in one change (originals, then what it wrote).
        a.tweaks.insert("nagle_off".into(), hags(3));
        a.save_split(&backup_path(), true).unwrap();
        // Trying again starts from what is there now.
        let mut b = Backup::load();
        b.tweaks.insert("network_throttling".into(), hags(2));
        b.save_split(&backup_path(), true).unwrap();
        let now = machine_file().unwrap();
        assert!(["fix_trim", "hags", "nagle_off", "network_throttling"].iter().all(|id| now.has(id)));
        // Per-user changes don't depend on it.
        let mut c = Backup::load();
        b.tweaks.remove("nagle_off");
        b.save_split(&backup_path(), true).unwrap();
        c.tweaks.remove("game_mode");
        c.save_split(&backup_path(), false).unwrap();
    }

    /// A saved change splits into the two files: machine-wide records only in
    /// the protected store, per-user ones only in the per-user file.
    #[test]
    fn a_save_splits_records_between_the_two_files() {
        let _d = util::scratch_data_dir("a1-split");
        saved_records();
        let m = machine_file().expect("protected store written");
        assert!(m.protected_store);
        assert!(m.has("hags") && !m.has("game_mode"));
        assert!(m.extras.contains_key("correction.fix_cpu_boost"));
        assert!(m.extras.contains_key("startup_approved:RunMachine|Vendor"));
        let u = user_file();
        assert!(u.has("game_mode") && !u.has("hags"));
        assert!(u.extras.contains_key("startup_approved:RunUser|Spotify"));
        assert!(!u.extras.contains_key("correction.fix_cpu_boost"));
        let b = Backup::load();
        assert!(b.stray.is_none());
        assert!(b.has("hags") && b.has("game_mode"));
        assert_eq!(b.tweaks["hags"][0].original, Some(RegValue::Dword(1)));
    }

    /// Machine-wide records in the per-user file while the store isn't set up
    /// (a Warden 0.7.0 that never got administrator rights kept its 0.6
    /// records there) are never used; the first elevated save sets them aside
    /// for the clean migration and doesn't write them back.
    #[test]
    fn machine_records_in_the_user_file_before_setup_are_set_aside_not_moved() {
        let _d = util::scratch_data_dir("a1-before-setup");
        write_user_file(&mixed_records());
        let b = Backup::load();
        assert!(!b.has("hags") && b.has("game_mode") && b.stray.is_some());
        // Unelevated per-user save: everything written back as it was.
        b.save_split(&backup_path(), false).unwrap();
        assert!(machine_file().is_none());
        assert!(user_file().has("hags"));
        // Elevated machine-wide change: store set up empty, older records set aside.
        let mut b = Backup::load();
        b.tweaks.insert("network_throttling".into(), vec![dword("HKLM", r"SOFTWARE\x", "NetworkThrottlingIndex", 10)]);
        b.save_split(&backup_path(), true).unwrap();
        let m = machine_file().unwrap();
        assert!(m.has("network_throttling") && !m.has("hags"), "nothing moved in");
        assert!(!user_file().has("hags") && user_file().has("game_mode"));
        let aside = std::fs::read_to_string(backup_path().with_file_name(crate::legacy::LEGACY_FILE)).unwrap();
        assert!(aside.contains("HwSchMode") && aside.contains("RunMachine|Vendor"), "{aside}");
    }

    #[test]
    fn machine_records_planted_in_the_user_file_later_are_never_used() {
        let _d = util::scratch_data_dir("a1-planted");
        saved_records();

        // Another program (no admin rights) rewrites hags' original and adds
        // a machine-wide record of its own in the per-user file.
        let mut u = user_file();
        u.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 0xBAD)]);
        u.tweaks.insert("network_throttling".into(), vec![dword("HKLM", "x", "y", 1)]);
        write_user_file(&u);

        let b = Backup::load();
        assert_eq!(b.tweaks["hags"][0].original, Some(RegValue::Dword(1)), "the protected copy wins");
        assert!(!b.has("network_throttling"), "planted machine record ignored");
        assert!(b.stray.is_some());

        // A user-only save writes the planted data back untouched (nothing is
        // silently discarded) and never moves it into the protected store.
        let mut b = Backup::load();
        b.tweaks.get_mut("game_mode").unwrap()[0].original = Some(RegValue::Dword(1));
        b.save_split(&backup_path(), true).unwrap();
        assert!(user_file().has("network_throttling"));
        let m = machine_file().unwrap();
        assert!(!m.has("network_throttling"));
        assert_eq!(m.tweaks["hags"][0].original, Some(RegValue::Dword(1)));
    }

    #[test]
    fn unelevated_changes_to_machine_records_are_refused_and_change_nothing() {
        let _d = util::scratch_data_dir("a1-unelevated");
        saved_records();
        let before = std::fs::read(machine_file_path()).unwrap();

        let mut b = Backup::load();
        b.tweaks.remove("hags");
        let e = b.save_split(&backup_path(), false).unwrap_err();
        assert!(e.contains("Administrator rights"), "{e}");
        assert_eq!(std::fs::read(machine_file_path()).unwrap(), before);

        // Per-user changes still work unelevated.
        let mut b = Backup::load();
        b.tweaks.remove("game_mode");
        b.save_split(&backup_path(), false).unwrap();
        assert!(!user_file().has("game_mode"));
        assert_eq!(std::fs::read(machine_file_path()).unwrap(), before);

        // Before the store is set up, an unelevated machine change is refused too.
        let _d2 = util::scratch_data_dir("a1-unelevated-nostore");
        let mut b = Backup::load();
        b.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        assert!(b.save_split(&backup_path(), false).unwrap_err().contains("Administrator rights"));
        assert!(machine_file().is_none());
    }

    #[test]
    fn a_damaged_protected_backup_pauses_machine_changes_and_is_never_overwritten() {
        let _d = util::scratch_data_dir("a1-damaged");
        saved_records();
        // Cut off mid-file (as a failing disk might leave it).
        let full = std::fs::read(machine_file_path()).unwrap();
        let cut = &full[..full.len() / 2];
        std::fs::write(machine_file_path(), cut).unwrap();

        let b = Backup::load();
        let reason = b.machine_blocked.clone().expect("blocked");
        assert!(reason.contains("damaged"), "{reason}");
        assert!(!b.has("hags"), "nothing is read from a damaged file");
        let dir = machine_file_path().parent().unwrap().to_path_buf();
        let kept = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("machine-backup.corrupt-"));
        assert!(kept, "a copy of the damaged file is kept");

        // A machine-wide change is refused, even elevated; the file stays as it is.
        let mut b = Backup::load();
        b.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        assert!(b.save_split(&backup_path(), true).unwrap_err().contains("damaged"));
        assert_eq!(std::fs::read(machine_file_path()).unwrap(), cut);

        // Per-user changes still work.
        let mut b = Backup::load();
        b.tweaks.remove("game_mode");
        b.save_split(&backup_path(), true).unwrap();
        assert_eq!(std::fs::read(machine_file_path()).unwrap(), cut);
    }

    /// Duplicate `extras` keys in the protected machine backup (owner,
    /// 2026-12-17): different values pause machine changes like any damage
    /// (copy kept, never saved over); the same value loads once and reaches
    /// the merged backup's warning, as do repeats in the per-user file.
    #[test]
    fn duplicate_extras_in_the_protected_backup() {
        let _d = util::scratch_data_dir("dup-extras-machine");
        saved_records();
        let conflict = format!(
            r#"{{"version":{BACKUP_VERSION},"protected_store":true,"extras":{{"power_plan.previous":"A","power_plan.previous":"B"}}}}"#
        );
        std::fs::write(machine_file_path(), &conflict).unwrap();
        let b = Backup::load();
        assert!(b.machine_blocked.as_deref().unwrap_or("").contains("damaged"), "{:?}", b.machine_blocked);
        assert!(!b.extras.contains_key("power_plan.previous"), "nothing is read from it");
        let dir = machine_file_path().parent().unwrap().to_path_buf();
        assert!(std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().starts_with("machine-backup.corrupt-")));
        let mut changed = Backup::load();
        changed.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        assert!(changed.save_split(&backup_path(), true).is_err(), "machine changes refused, even elevated");
        assert_eq!(std::fs::read_to_string(machine_file_path()).unwrap(), conflict, "never saved over");

        let _d = util::scratch_data_dir("dup-extras-machine-same");
        saved_records();
        std::fs::write(
            machine_file_path(),
            format!(
                r#"{{"version":{BACKUP_VERSION},"protected_store":true,"extras":{{"power_plan.previous":"G","power_plan.previous":"G"}}}}"#
            ),
        )
        .unwrap();
        std::fs::write(
            backup_path(),
            format!(
                r#"{{"version":{BACKUP_VERSION},"extras":{{"startup_approved:RunUser|App":"absent","startup_approved:RunUser|App":"absent"}}}}"#
            ),
        )
        .unwrap();
        let b = Backup::load();
        assert!(b.machine_blocked.is_none() && !b.damaged);
        assert_eq!(b.extras["power_plan.previous"], "G");
        assert_eq!(
            b.repeated_extras,
            vec!["power_plan.previous".to_string(), "startup_approved:RunUser|App".to_string()],
            "both files' repeats are reported"
        );
    }

    #[test]
    fn a_newer_protected_backup_is_left_alone() {
        let _d = util::scratch_data_dir("a1-newer");
        std::fs::create_dir_all(machine_file_path().parent().unwrap()).unwrap();
        std::fs::write(machine_file_path(), r#"{"version": 99, "protected_store": true, "future": 1}"#).unwrap();
        let mut b = Backup::load();
        assert!(b.machine_blocked.as_deref().unwrap().contains("newer version"));
        b.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        assert!(b.save_split(&backup_path(), true).is_err());
        assert!(std::fs::read_to_string(machine_file_path()).unwrap().contains("future"));
    }

    /// Crash (or a failing user-file write) right after the protected store was
    /// written: no record is lost and the protected copy is the one used.
    #[test]
    fn interruption_between_the_two_files_loses_nothing() {
        let _d = util::scratch_data_dir("a1-interrupt");
        // A per-user record saved first (unelevated, no store yet).
        let mut b = Backup::default();
        b.tweaks.insert("game_mode".into(), vec![dword(GAME.0, GAME.1, GAME.2, 0)]);
        b.save_split(&backup_path(), false).unwrap();
        let before = std::fs::read(backup_path()).unwrap();
        // Then a machine-wide change, with the user-file save failing after
        // the protected store is written: a folder squats the temp name, so
        // the user file can't be replaced.
        let mut b = Backup::load();
        b.tweaks.insert("hags".into(), vec![dword(HAGS.0, HAGS.1, HAGS.2, 1)]);
        std::fs::create_dir_all(backup_path().with_extension("json.tmp")).unwrap();
        assert!(b.save_split(&backup_path(), true).is_err());
        std::fs::remove_dir_all(backup_path().with_extension("json.tmp")).unwrap();
        assert!(machine_file().unwrap().has("hags"), "protected copy written");
        assert_eq!(std::fs::read(backup_path()).unwrap(), before, "old user file untouched");
        let b = Backup::load();
        assert!(b.has("hags") && b.has("game_mode"));
        assert!(b.stray.is_none());
        b.save_split(&backup_path(), true).unwrap();
        assert!(Backup::load().has("hags"));
    }

    /// A restore that partly fails keeps the failed entries, in the protected
    /// store, for a later retry.
    #[test]
    fn a_partly_failed_restore_keeps_its_records_in_the_protected_store() {
        let _d = util::scratch_data_dir("a1-restore-fail");
        let mut b = Backup::default();
        b.tweaks.insert(
            "nagle_off".into(),
            vec![
                dword("HKLM", r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{00000000-0000-0000-0000-000000000001}", "TcpAckFrequency", 2),
                dword("HKLM", r"SYSTEM\CurrentControlSet\Services\Tcpip\Parameters\Interfaces\{00000000-0000-0000-0000-000000000001}", "TCPNoDelay", 0),
            ],
        );
        b.save_split(&backup_path(), true).unwrap();
        let mut b = Backup::load();
        let r = b.restore_allowed_with(
            "nagle_off",
            |root, path, name| crate::tweaks::restore_target_allowed("nagle_off", root, path, name),
            |_, _, name, _| if name == "TCPNoDelay" { Err("access denied".into()) } else { Ok(()) },
            |_, _, _| Ok(()),
        );
        assert!(r.is_err());
        b.save_split(&backup_path(), true).unwrap();
        let m = machine_file().unwrap();
        assert_eq!(m.tweaks["nagle_off"].len(), 1);
        assert_eq!(m.tweaks["nagle_off"][0].name, "TCPNoDelay");
    }
}

#[cfg(test)]
mod adversarial_tests;

/// Property tests (security review before 1.0): a damaged backup file is kept
/// (on disk and as a copy) and never saved over; save → load round-trips.
/// Every case uses its own folder under the system temp folder.
#[cfg(test)]
mod proptests {
    use super::*;
    use proptest::prelude::*;

    /// Is there a `backup.corrupt-*.json` copy holding exactly `bytes`?
    fn copy_kept(dir: &std::path::Path, bytes: &[u8]) -> bool {
        std::fs::read_dir(dir).unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with("backup.corrupt-")
                && std::fs::read(e.path()).is_ok_and(|c| c == bytes)
        })
    }

    /// Blank once a byte-order mark is dropped: a first run, nothing to keep.
    fn blank(bytes: &[u8]) -> bool {
        std::str::from_utf8(bytes).is_ok_and(|t| t.strip_prefix('\u{FEFF}').unwrap_or(t).trim().is_empty())
    }

    fn reg_value() -> impl Strategy<Value = RegValue> {
        prop_oneof![any::<u32>().prop_map(RegValue::Dword), any::<String>().prop_map(RegValue::Sz)]
    }

    fn reg_entry() -> impl Strategy<Value = RegEntry> {
        (
            prop_oneof![Just("HKCU"), Just("HKLM")],
            any::<String>(),
            any::<String>(),
            proptest::option::of(reg_value()),
            proptest::option::of(reg_value()),
        )
            .prop_map(|(root, path, name, original, written)| RegEntry {
                device: None,
                root: root.into(),
                path,
                name,
                original,
                written,
                origin: None,
            })
    }

    fn backup() -> impl Strategy<Value = Backup> {
        (
            proptest::collection::hash_map(any::<String>(), proptest::collection::vec(reg_entry(), 0..3), 0..4),
            proptest::collection::hash_map(any::<String>(), any::<String>(), 0..4),
        )
            .prop_map(|(tweaks, extras)| Backup {
                version: BACKUP_VERSION,
                tweaks,
                extras,
                ..Backup::default()
            })
    }

    /// Damage to check: random bytes, or a valid file cut short or with one byte changed.
    fn damaged_file() -> impl Strategy<Value = Vec<u8>> {
        prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..256),
            (backup(), any::<proptest::sample::Index>(), any::<u8>(), any::<bool>()).prop_map(|(b, at, byte, cut)| {
                let mut v = serde_json::to_vec_pretty(&b).unwrap();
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

        /// Whatever the file holds: loading never changes it; a file that
        /// isn't a usable backup gets a copy and is never saved over.
        #[test]
        fn a_damaged_backup_is_kept_and_never_saved_over(bytes in damaged_file()) {
            let dir = crate::util::proptest_dir("backup");
            let p = dir.0.join("backup.json");
            std::fs::write(&p, &bytes).unwrap();
            let b = Backup::load_from(&p);
            prop_assert_eq!(std::fs::read(&p).unwrap(), bytes.clone(), "loading never changes the file");
            if b.damaged {
                prop_assert!(copy_kept(&dir.0, &bytes), "a damaged file is copied first");
            }
            if !b.from_file && !blank(&bytes) {
                prop_assert!(b.save_to(&p).is_err(), "an unusable file is never saved over");
                prop_assert_eq!(std::fs::read(&p).unwrap(), bytes);
            }
        }

        #[test]
        fn save_then_load_round_trips(b in backup()) {
            let dir = crate::util::proptest_dir("backup-rt");
            let p = dir.0.join("backup.json");
            b.save_to(&p).unwrap();
            let back = Backup::load_from(&p);
            prop_assert!(back.from_file && !back.damaged && !back.read_only);
            prop_assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&b).unwrap());
        }
    }
}

/// Found by the property tests (security review before 1.0).
#[cfg(test)]
mod proptest_findings {
    use super::*;

    /// One changed letter in a section name ("tweaks" → "tweakz", by a hand
    /// edit or a damaged disk) used to load as a valid backup with no tweak
    /// records, and the next save wrote the file without them. Now the file is
    /// damaged: a copy is kept and it is never saved over.
    #[test]
    fn a_misspelled_section_name_never_drops_records() {
        let dir = crate::util::proptest_dir("backup-key");
        let p = dir.0.join("backup.json");
        std::fs::write(
            &p,
            r#"{"version":2,"tweakz":{"game_mode":[{"root":"HKCU","path":"Software\\Microsoft\\GameBar","name":"AutoGameModeEnabled","original":{"Dword":0}}]}}"#,
        )
        .unwrap();
        let before = std::fs::read(&p).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.damaged && !b.from_file, "an unknown section makes the file damaged");
        assert!(b.save_to(&p).is_err(), "a damaged file is never saved over");
        assert_eq!(std::fs::read(&p).unwrap(), before, "the file is left as it was");
        assert!(
            std::fs::read_dir(&dir.0).unwrap().flatten().any(|e| e.file_name().to_string_lossy().contains("corrupt")),
            "a copy is kept"
        );
    }

    /// The same for the "extras" section, and for a key Warden never writes.
    #[test]
    fn other_unknown_top_level_keys_make_the_file_damaged() {
        for text in [r#"{"version":2,"extra":{"plan":"x"}}"#, r#"{"version":2,"read_only":true}"#] {
            let dir = crate::util::proptest_dir("backup-key2");
            let p = dir.0.join("backup.json");
            std::fs::write(&p, text).unwrap();
            let b = Backup::load_from(&p);
            assert!(b.damaged, "{text}");
            assert!(b.save_to(&p).is_err(), "{text}");
        }
    }

    /// A newer Warden may add sections: its file stays read-only, not damaged.
    #[test]
    fn an_unknown_section_in_a_newer_file_is_read_only_not_damaged() {
        let dir = crate::util::proptest_dir("backup-key3");
        let p = dir.0.join("backup.json");
        std::fs::write(&p, r#"{"version":99,"tweaks":{},"newsection":{"a":1}}"#).unwrap();
        let b = Backup::load_from(&p);
        assert!(b.read_only && !b.damaged);
        assert!(b.save_to(&p).is_err());
    }
}
