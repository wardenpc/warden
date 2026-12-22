//! Per-game CPU priority (Experimental) via Image File Execution Options
//! `PerfOptions\CpuPriorityClass`. Windows applies it when the game starts;
//! Warden never opens or inspects game processes.
//!
//! Spec: docs/design/v0.4-features.md section 2.G. Every operation is generic over a
//! `Registry` and a `Store` so all ownership, rollback and cleanup rules are
//! tested in memory; the Windows wrappers at the bottom add the admin check,
//! a process-wide lock and History records.
//!
//! The fixes, by number (see the plan):
//! - F1 an existing `CpuPriorityClass` with no Warden record is refused.
//! - F2 `Debugger` / `UseFilter` on the exe key, or any other value in
//!   `PerfOptions`, is refused.
//! - F3 anything Warden can't read means no change.
//! - F4 change/remove only while the live value is Warden's own write. Like
//!   F8 this is race-minimised, not race-free: Windows has no conditional
//!   write/delete, so another admin process writing in the microseconds between
//!   the check and the write can't be excluded; every write is read back (F6).
//! - F5 any failure while adding rolls back the value, the keys Warden created
//!   and the record.
//! - F6 every write is read back.
//! - F7 the protected list applies to adding (and changing), never to remove
//!   or Forget.
//! - F8 empty-key cleanup through one parent handle (race-minimised).

pub mod arch;
pub mod ownership;
pub mod reg;

use std::sync::Mutex;

use ownership::{classify_entry, exe_key, perf_key, valid_exe_name, CPU_PRIORITY, IFEO, PERF_OPTIONS};
pub use ownership::{Book, Entry, Origin, Prior, Record, State};
use reg::{Registry, Val};

/// The two classes Warden offers. Realtime is never offered or written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GamePriority {
    AboveNormal,
    High,
}

impl GamePriority {
    pub fn value(self) -> u32 {
        match self {
            GamePriority::AboveNormal => ownership::ABOVE_NORMAL,
            GamePriority::High => ownership::HIGH,
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            GamePriority::AboveNormal => "Above normal",
            GamePriority::High => "High",
        }
    }
    pub fn from_value(v: u32) -> Option<GamePriority> {
        match v {
            ownership::HIGH => Some(GamePriority::High),
            ownership::ABOVE_NORMAL => Some(GamePriority::AboveNormal),
            _ => None,
        }
    }
}

/// Where Warden's records live (backup.json in the app; memory in tests).
pub trait Store {
    fn load(&mut self) -> Result<Book, String>;
    fn save(&mut self, book: &Book) -> Result<(), String>;
}

/// One row for the Games page / Revert everything.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub exe: String,
    pub state: State,
    /// `HKLM\...\<exe>\PerfOptions`, shown so the user can inspect it.
    pub registry_path: String,
    pub origin: Option<Origin>,
    /// Warden created the exe and/or PerfOptions key: Forget on a "Removed
    /// outside Warden" entry should delete them if empty (needs admin).
    pub created_keys: bool,
}

impl Listed {
    pub fn priority(&self) -> Option<GamePriority> {
        match self.state {
            State::Managed { value } => GamePriority::from_value(value),
            _ => None,
        }
    }
}

/// What a per-game priority entry means for anti-cheat, shown on the
/// Per-game page and in the confirmation before an entry is added. Factual
/// and calm: nothing claims it is safe with every anti-cheat, and the advice
/// to remove the entry if a game objects stays.
pub const ANTI_CHEAT_NOTE: &str = "Your game is never touched. Warden only sets a standard Windows option, and \
     Windows applies it when the game starts: no game files, memory or anti-cheat software are involved. Warden \
     knows of no bans for priority settings like this. Anti-cheat rules can change, though, so if a game or its \
     anti-cheat ever objects, remove its entry on the Per-game page.";

/// Why `exe` may not be configured, if it is a protected component.
pub fn blocked_reason(exe: &str) -> Option<String> {
    let exe = exe.trim();
    BLOCKED_EXES
        .iter()
        .any(|b| exe.eq_ignore_ascii_case(b))
        .then(|| format!("{exe} is a Windows, security or anti-cheat component. Warden will not change its priority"))
}

/// Executables whose priority Warden never sets: core Windows processes,
/// anti-cheat components and Warden itself (unchanged from v0.3).
const BLOCKED_EXES: &[&str] = &[
    "system",
    "smss.exe",
    "csrss.exe",
    "wininit.exe",
    "winlogon.exe",
    "services.exe",
    "lsass.exe",
    "lsaiso.exe",
    "svchost.exe",
    "dwm.exe",
    "explorer.exe",
    "audiodg.exe",
    "fontdrvhost.exe",
    "spoolsv.exe",
    "msmpeng.exe",
    "vgc.exe",
    "vgtray.exe",
    "easyanticheat.exe",
    "easyanticheat_eos.exe",
    "easyanticheat_eos_setup.exe",
    "beservice.exe",
    "beservice_x64.exe",
    "faceitservice.exe",
    "faceitclient.exe",
    "faceit.exe",
    "eseaclient.exe",
    "warden.exe",
];

fn check_name_for_write(exe: &str) -> Result<String, String> {
    let exe = exe.trim();
    if let Some(r) = blocked_reason(exe) {
        return Err(r);
    }
    if !valid_exe_name(exe) {
        return Err(format!("Invalid executable name '{exe}' (expected e.g. game.exe)"));
    }
    Ok(exe.to_string())
}

fn full_path(exe: &str) -> String {
    format!(r"HKLM\{}", perf_key(exe))
}

// ---------------------------------------------------------------------------
// Core operations (generic, tested)
// ---------------------------------------------------------------------------

pub fn list(reg: &impl Registry, store: &mut impl Store) -> Result<Vec<Listed>, String> {
    let book = store.load()?;
    Ok(book
        .entries
        .iter()
        .map(|e| Listed {
            exe: e.exe().to_string(),
            state: classify_entry(e, reg),
            registry_path: full_path(e.exe()),
            origin: match e {
                Entry::Record(r) => Some(r.origin),
                Entry::Unclear { .. } => None,
            },
            created_keys: matches!(
                e,
                Entry::Record(Record { prior: Prior::Absent { exe_key_existed, perf_key_existed }, .. })
                    if !exe_key_existed || !perf_key_existed
            ),
        })
        .collect())
}

/// Outcome of a successful add/change, for History.
#[derive(Debug, PartialEq, Eq)]
pub struct Applied {
    pub exe: String,
    /// "CpuPriorityClass = (not set)" / "CpuPriorityClass = N" (v0.3 format).
    pub original: String,
    /// "CpuPriorityClass = 3 (High)" / "CpuPriorityClass = 6 (Above normal)".
    pub new_value: String,
}

fn value_text(p: GamePriority) -> String {
    format!("{CPU_PRIORITY} = {} ({})", p.value(), p.label())
}

fn prior_text(p: &Prior) -> String {
    match p {
        Prior::Absent { .. } => format!("{CPU_PRIORITY} = (not set)"),
        Prior::Value(v) => format!("{CPU_PRIORITY} = {v}"),
    }
}

/// Add a new entry, or change an existing Managed one.
pub fn set(reg: &mut impl Registry, store: &mut impl Store, exe: &str, prio: GamePriority) -> Result<Applied, String> {
    let exe = check_name_for_write(exe)?; // F7 + shape
    let book = store.load()?;
    match book.find(&exe) {
        None => add(reg, store, book, &exe, prio),
        Some(i) => change(reg, store, book, i, prio),
    }
}

fn add(
    reg: &mut impl Registry,
    store: &mut impl Store,
    mut book: Book,
    exe: &str,
    prio: GamePriority,
) -> Result<Applied, String> {
    let (ek, pk) = (exe_key(exe), perf_key(exe));
    let unreadable = |e: String| format!("{exe}: couldn't read the current settings, so nothing was changed ({e})");

    // F3: every read must succeed. F2: foreign IFEO behaviour is refused.
    let exe_existed = reg.key_exists(&ek).map_err(unreadable)?;
    if exe_existed {
        for name in ["Debugger", "UseFilter"] {
            if reg.read_value(&ek, name).map_err(unreadable)?.is_some() {
                return Err(format!(
                    "{exe} already has a '{name}' setting in Image File Execution Options (set by another program or \
                     by Windows). Warden won't add a priority next to it."
                ));
            }
        }
    }
    let perf_existed = reg.key_exists(&pk).map_err(unreadable)?;
    if perf_existed {
        let names = reg.value_names(&pk).map_err(unreadable)?;
        if names.iter().any(|n| n.eq_ignore_ascii_case(CPU_PRIORITY)) {
            // F1: not Warden's, so Warden neither takes it over nor lists it.
            return Err(format!(
                "{exe} already has a CPU priority set by something other than Warden. Warden won't take it over; \
                 see {}.",
                full_path(exe)
            ));
        }
        if !names.is_empty() {
            return Err(format!(
                "{exe} already has other performance options ({}) set by another program. Warden won't add to them.",
                names.join(", ")
            ));
        }
    }

    // Record first (crash between here and the write = "Removed outside
    // Warden", whose cleanup only deletes keys Warden created when empty).
    let prior = Prior::Absent { exe_key_existed: exe_existed, perf_key_existed: perf_existed };
    let rec =
        Record { exe: exe.to_string(), wrote: prio.value(), pending: None, prior: prior.clone(), origin: Origin::V04 };
    book.entries.push(Entry::Record(rec));
    store.save(&book).map_err(|e| format!("{exe}: couldn't save Warden's record, so nothing was changed ({e})"))?;

    // Which keys this call itself created (a key that appears from elsewhere
    // between the check and the create makes `create_key` fail instead).
    let (mut made_exe, mut made_perf, mut wrote_value) = (false, false, false);
    let write = (|| -> Result<(), String> {
        if !exe_existed {
            reg.create_key(&ek)?;
            made_exe = true;
        }
        if !perf_existed {
            reg.create_key(&pk)?;
            made_perf = true;
        }
        reg.set_dword(&pk, CPU_PRIORITY, prio.value())?;
        wrote_value = true;
        Ok(())
    })();
    let verify = write.and_then(|()| read_back(reg, &pk, prio.value()));

    match verify {
        Ok(()) => Ok(Applied { exe: exe.to_string(), original: prior_text(&prior), new_value: value_text(prio) }),
        Err(e) => {
            // F5: undo exactly what this call did.
            let did = AddDid { value: prio.value(), wrote_value, made_exe, made_perf };
            let rb = rollback_add(reg, store, &mut book, exe, did);
            Err(match rb {
                Ok(()) => format!("{exe}: the change failed and was undone ({e})"),
                Err(rb) => format!(
                    "{exe}: the change failed ({e}) and couldn't be fully undone ({rb}). Warden kept its record; \
                     check Gaming & Display > Per-game settings"
                ),
            })
        }
    }
}

/// F6: the value must read back exactly as written.
fn read_back(reg: &impl Registry, pk: &str, want: u32) -> Result<(), String> {
    match reg.read_value(pk, CPU_PRIORITY) {
        Ok(Some(Val::Dword(v))) if v == want => Ok(()),
        Ok(other) => Err(format!("the value read back wasn't what Warden wrote (found {other:?})")),
        Err(e) => Err(format!("couldn't read the value back ({e})")),
    }
}

/// What one `add` call itself did (rollback undoes exactly this).
struct AddDid {
    value: u32,
    wrote_value: bool,
    made_exe: bool,
    made_perf: bool,
}

fn rollback_add(
    reg: &mut impl Registry,
    store: &mut impl Store,
    book: &mut Book,
    exe: &str,
    did: AddDid,
) -> Result<(), String> {
    let pk = perf_key(exe);
    if did.wrote_value {
        // Delete the value only if it is still exactly what this call wrote.
        // Anything else appeared from elsewhere: it is left alone and the
        // record stays, so the entry shows "Changed outside Warden".
        match reg.read_value(&pk, CPU_PRIORITY)? {
            None => {}
            Some(Val::Dword(v)) if v == did.value => reg.delete_value(&pk, CPU_PRIORITY)?,
            Some(_) => return Err("another program wrote a value at the same time".into()),
        }
    }
    // When this call wrote nothing, whatever value is there now is not
    // Warden's: the value is never touched and the record is always dropped,
    // so it can't be claimed (and later removed) as Warden's (review V1).
    // Only keys this call itself created are cleaned up, and only if empty.
    let cleaned = cleanup_keys(reg, exe, !did.made_exe, !did.made_perf);
    let Some(i) = book.find(exe) else { return cleaned };
    match (&cleaned, did.wrote_value) {
        (Ok(()), _) => {
            book.entries.remove(i);
        }
        // Value deleted but empty keys left: keep the record. It now reads as
        // "Removed outside Warden", whose Forget deletes the keys Warden
        // created once they are empty (review W3).
        (Err(_), true) => return cleaned,
        // Nothing written, keys left: Warden can't claim the value, so the
        // record becomes Unclear (Forget only) (review W3).
        (Err(e), false) => {
            book.entries[i] = Entry::Unclear {
                exe: exe.to_string(),
                reason: format!("Adding failed and Warden couldn't remove the empty keys it had created ({e})."),
            };
        }
    }
    if let Err(e) = store.save(book) {
        if !did.wrote_value {
            // The saved pre-write record would claim a value Warden never
            // wrote (review W2): try once more to mark it Unclear.
            if let Some(i) = book.find(exe) {
                book.entries[i] = Entry::Unclear {
                    exe: exe.to_string(),
                    reason: "Adding failed. Warden wrote nothing, so the current value isn't Warden's.".into(),
                };
            } else {
                book.entries.push(Entry::Unclear {
                    exe: exe.to_string(),
                    reason: "Adding failed. Warden wrote nothing, so the current value isn't Warden's.".into(),
                });
            }
            return match store.save(book) {
                Ok(()) => cleaned.and(Err(format!(
                    "Warden couldn't remove its record ({e}). The entry is shown as Ownership unclear. Warden \
                     didn't write its current value: use Forget"
                ))),
                // The pre-write record is still stored and may look like
                // Warden's: say plainly not to Remove it (review X2).
                Err(e2) => Err(format!(
                    "couldn't update Warden's record ({e}; {e2}). Warden didn't write this game's current value: \
                     don't use Remove for it. Restart Warden. If the entry is still listed, check the value at {} \
                     before doing anything",
                    full_path(exe)
                )),
            };
        }
        return Err(e);
    }
    cleaned
}

/// F8: delete keys Warden created, only if they are now completely empty.
fn cleanup_keys(reg: &mut impl Registry, exe: &str, exe_existed: bool, perf_existed: bool) -> Result<(), String> {
    if !perf_existed {
        reg.delete_key_if_empty(&exe_key(exe), PERF_OPTIONS)?;
    }
    if !exe_existed {
        reg.delete_key_if_empty(IFEO, exe)?;
    }
    Ok(())
}

/// Record at `i` if it is Managed (F4), with a finished `pending` folded in.
fn managed_record(reg: &impl Registry, book: &Book, i: usize) -> Result<(Record, u32), String> {
    let e = &book.entries[i];
    let exe = e.exe();
    match (e, classify_entry(e, reg)) {
        (Entry::Record(r), State::Managed { value }) => Ok((r.clone(), value)),
        (_, State::ChangedOutside { current }) => Err(format!(
            "{exe}: the priority was changed outside Warden (now {current}), so Warden won't change or remove it. \
             Use Forget to drop Warden's record."
        )),
        (_, State::RemovedOutside) => {
            Err(format!("{exe}: the priority was removed outside Warden. Use Forget to drop Warden's record."))
        }
        (_, State::Unclear { reason }) => {
            Err(format!("{exe}: Warden can't confirm it owns this setting ({reason}). Only Forget is available."))
        }
        (Entry::Unclear { .. }, State::Managed { .. }) => unreachable!("Unclear entries are never Managed"),
    }
}

fn change(
    reg: &mut impl Registry,
    store: &mut impl Store,
    mut book: Book,
    i: usize,
    prio: GamePriority,
) -> Result<Applied, String> {
    let (mut rec, live) = managed_record(reg, &book, i)?;
    let exe = rec.exe.clone();
    let pk = perf_key(&exe);
    // A change interrupted earlier but completed in the registry.
    rec.wrote = live;
    rec.pending = None;
    let original = prior_text(&rec.prior);
    if live == prio.value() {
        book.entries[i] = Entry::Record(rec);
        store.save(&book)?;
        return Ok(Applied { exe, original, new_value: value_text(prio) });
    }

    rec.pending = Some(prio.value());
    book.entries[i] = Entry::Record(rec.clone());
    store.save(&book).map_err(|e| format!("{exe}: couldn't save Warden's record, so nothing was changed ({e})"))?;

    let written = reg.set_dword(&pk, CPU_PRIORITY, prio.value());
    let result = written.clone().and_then(|()| read_back(reg, &pk, prio.value()));
    match (&written, &result) {
        // Confirmed: the new value is Warden's.
        (_, Ok(())) => {
            rec.wrote = prio.value();
            rec.pending = None;
        }
        // Nothing was written: only the old value is Warden's.
        (Err(_), _) => rec.pending = None,
        // Written but not confirmed (read-back error or mismatch): keep
        // `pending` so whichever of the two values is live stays Warden's and
        // can still be removed (review M1). A foreign third value shows as
        // "Changed outside Warden".
        (Ok(()), Err(_)) => {}
    }
    book.entries[i] = Entry::Record(rec);
    let saved = store.save(&book);
    match (result, saved) {
        (Ok(()), Ok(())) => Ok(Applied { exe, original, new_value: value_text(prio) }),
        // Registry changed; the saved `pending` still marks it as Warden's.
        (Ok(()), Err(e)) => Err(format!("{exe}: changed, but Warden's record couldn't be updated ({e})")),
        (Err(e), _) if written.is_err() => {
            Err(format!("{exe}: the change failed ({e}). The previous value is unchanged"))
        }
        (Err(e), _) => Err(format!(
            "{exe}: the new value couldn't be confirmed ({e}). Check Gaming & Display > Per-game settings."
        )),
    }
}

/// Remove a Managed entry: restore the prior state (F4/F6/F8). A previous
/// value from a converted v0.3 record is never written: Normal instead.
pub fn remove(reg: &mut impl Registry, store: &mut impl Store, exe: &str) -> Result<(), String> {
    let mut book = store.load()?;
    let i = book.find(exe).ok_or_else(|| format!("{} has no Warden priority entry", exe.trim()))?;
    let (rec, _) = managed_record(reg, &book, i)?;
    let exe = rec.exe.clone();
    let pk = perf_key(&exe);

    match rec.prior {
        // Only the conversion of v0.3 records makes a previous value (v0.4
        // and later refuse an existing one, F1). Those came from a per-user
        // file any program could edit, which Warden 0.7.0 moved into the
        // protected store as it was, so the value is never written: a
        // planted Idle or Below normal would slow the game down. Normal is
        // restored by deleting the value (Windows' default), only while it is
        // still Warden's (checked above); the keys existed before, so they stay.
        Prior::Value(_) => {
            reg.delete_value(&pk, CPU_PRIORITY)?;
            if let Some(v) = reg.read_value(&pk, CPU_PRIORITY)? {
                return Err(format!("{exe}: the value is still present after removal ({v:?})"));
            }
        }
        Prior::Absent { exe_key_existed, perf_key_existed } => {
            reg.delete_value(&pk, CPU_PRIORITY)?;
            if let Some(v) = reg.read_value(&pk, CPU_PRIORITY)? {
                return Err(format!("{exe}: the value is still present after removal ({v:?})"));
            }
            // If cleanup fails the record stays ("Removed outside Warden" →
            // Forget retries the cleanup).
            cleanup_keys(reg, &exe, exe_key_existed, perf_key_existed)
                .map_err(|e| format!("{exe}: priority removed, but an empty registry key couldn't be deleted ({e})"))?;
        }
    }
    book.entries.remove(i);
    store.save(&book).map_err(|e| format!("{exe}: priority removed, but Warden's record couldn't be updated ({e})"))
}

/// Drop Warden's record without changing the setting. Refused while the
/// entry is Managed (use Remove). With `cleanup_empty_keys`, an entry that was
/// "Removed outside Warden" also deletes keys Warden created, only if empty.
pub fn forget(
    reg: &mut impl Registry,
    store: &mut impl Store,
    exe: &str,
    cleanup_empty_keys: bool,
) -> Result<(), String> {
    let mut book = store.load()?;
    let i = book.find(exe).ok_or_else(|| format!("{} has no Warden priority entry", exe.trim()))?;
    let state = classify_entry(&book.entries[i], reg);
    if let State::Managed { .. } = state {
        return Err(format!("{}: Warden's setting is still in place. Use Remove to undo it.", book.entries[i].exe()));
    }
    if cleanup_empty_keys && state == State::RemovedOutside {
        if let Entry::Record(Record { exe, prior: Prior::Absent { exe_key_existed, perf_key_existed }, .. }) =
            &book.entries[i]
        {
            cleanup_keys(reg, &exe.clone(), *exe_key_existed, *perf_key_existed)?;
        }
    }
    book.entries.remove(i);
    store.save(&book)
}

// ---------------------------------------------------------------------------
// Windows wrappers (admin check, lock, backup.json, History)
// ---------------------------------------------------------------------------

static LOCK: Mutex<()> = Mutex::new(());

fn locked<R>(f: impl FnOnce() -> R) -> R {
    let _g = LOCK.lock().unwrap_or_else(|p| p.into_inner());
    f()
}

/// backup.json's `priority` section.
pub struct BackupStore;

impl Store for BackupStore {
    fn load(&mut self) -> Result<Book, String> {
        let b = crate::backup::Backup::load();
        if b.read_only {
            return Err("Warden's backup file was written by a newer version of Warden. Priorities can't be \
                        changed by this version."
                .into());
        }
        if b.priority.version > ownership::BOOK_VERSION {
            return Err("Warden's priority records were written by a newer version of Warden. This version won't \
                        change them."
                .into());
        }
        Ok(b.priority)
    }
    fn save(&mut self, book: &Book) -> Result<(), String> {
        let mut b = crate::backup::Backup::load();
        b.priority = book.clone();
        b.priority.version = ownership::BOOK_VERSION;
        b.save()?;
        write_ledger(&b.priority);
        Ok(())
    }
}

fn require_admin() -> Result<(), String> {
    if crate::util::is_admin() {
        Ok(())
    } else {
        Err("Administrator rights required".into())
    }
}

/// Entries with their live state. Read-only; works without admin.
pub fn list_entries() -> Vec<Listed> {
    list_checked().unwrap_or_default()
}

/// [`list_entries`], or why Warden's records can't be read (an empty list
/// would then look like no games).
pub fn list_checked() -> Result<Vec<Listed>, String> {
    locked(|| list_from(crate::backup::Backup::load(), &reg::WinRegistry))
}

fn list_from(b: crate::backup::Backup, reg: &impl Registry) -> Result<Vec<Listed>, String> {
    match b.machine_blocked {
        Some(why) => Err(why),
        None => list(reg, &mut ReadOnlyStore(b.priority)),
    }
}

struct ReadOnlyStore(Book);
impl Store for ReadOnlyStore {
    fn load(&mut self) -> Result<Book, String> {
        Ok(self.0.clone())
    }
    fn save(&mut self, _: &Book) -> Result<(), String> {
        Err("read-only".into())
    }
}

/// Set the priority for the executable the user chose. Only a verified x64
/// program is accepted (maintainer decision: unverified architectures are never
/// enabled). The file's header is read; the program is never run.
///
/// Note: Windows applies IFEO by file name, so the entry also affects any
/// other program with the same file name; the Games page says so.
pub fn set_game_priority_for_file(path: &std::path::Path, prio: GamePriority) -> Result<(), String> {
    let exe = check_file(path)?;
    set_game_priority(&exe, prio)
}

/// The PC is supported and the chosen file is a verified x64 program: its
/// file name. The header is read; the program is never run. (The window does
/// this; the administrator helper is only ever given the name.)
pub fn check_file(path: &std::path::Path) -> Result<String, String> {
    if let Some(why) = arch::host_problem() {
        return Err(why);
    }
    let exe = path.file_name().map(|n| n.to_string_lossy().into_owned()).ok_or("No file was chosen")?;
    let a = arch::exe_architecture(path).map_err(|e| format!("{exe}: {e}"))?;
    if !a.supported() {
        return Err(format!(
            "{exe} is a {} program. Warden only manages CPU priority for 64-bit (x64) programs, the only kind \
             it has verified.",
            a.label()
        ));
    }
    Ok(exe)
}

pub use arch::host_problem;

pub(crate) fn set_game_priority(exe: &str, prio: GamePriority) -> Result<(), String> {
    require_admin()?;
    let applied = locked(|| set(&mut reg::WinRegistry, &mut BackupStore, exe, prio))?;
    crate::history::record_applied(
        crate::history::ChangeKind::GamePriority,
        &applied.exe,
        &format!("CPU priority for {}", applied.exe),
        "Image File Execution Options PerfOptions: Windows starts this game with a higher CPU priority class. \
         No process handles are opened.",
        &applied.original,
        &applied.new_value,
        true,
        true,
    );
    Ok(())
}

pub fn remove_game_priority(exe: &str) -> Result<(), String> {
    let r = require_admin()
        .and_then(|()| crate::backup::restores_blocked().map_or(Ok(()), Err))
        .and_then(|()| locked(|| remove(&mut reg::WinRegistry, &mut BackupStore, exe)));
    crate::history::record_restore(crate::history::ChangeKind::GamePriority, exe.trim(), &r);
    r
}

pub fn forget_game_priority(exe: &str, cleanup_empty_keys: bool) -> Result<(), String> {
    // Forget without cleanup writes only Warden's own file; cleanup needs admin.
    if cleanup_empty_keys {
        require_admin()?;
    }
    locked(|| forget(&mut reg::WinRegistry, &mut BackupStore, exe, cleanup_empty_keys))
}

/// Exe names (lowercased) whose entry is Managed right now: only these can be
/// undone from History. Others offer Forget on the Games page instead.
pub fn managed_exes(b: &crate::backup::Backup) -> Vec<String> {
    let mut mem = ReadOnlyStore(b.priority.clone());
    list(&reg::WinRegistry, &mut mem)
        .unwrap_or_default()
        .into_iter()
        .filter(|l| matches!(l.state, State::Managed { .. }))
        .map(|l| l.exe.to_ascii_lowercase())
        .collect()
}

// ---------------------------------------------------------------------------
// One-time v0.3 migration (read-only on the registry)
// ---------------------------------------------------------------------------

/// What migration did, for a start-up note.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    pub converted: usize,
    pub unclear: usize,
}

/// Run once at start-up, before anything else touches priorities.
/// Never writes the registry. Errors leave everything as it was; migration
/// is retried on the next start.
pub fn migrate_v03() -> Result<Option<MigrationReport>, String> {
    locked(|| {
        let path = crate::backup::file_path();
        let mut b = crate::backup::Backup::load();
        if b.read_only || !needs_migration(&b) {
            return Ok(None);
        }
        // 1. Classify in memory (registry read-only). A failure here changes
        //    nothing and leaves no files behind (review V2).
        let evidence = Ok(crate::history::priority_evidence());
        let report = apply_migration(&mut b, &evidence, &reg::WinRegistry)?;
        // 2. Keep the v0.3 file (never overwritten).
        let keep = free_copy_name(&path);
        crate::safe_fs::copy_to_new(&path, &keep).map_err(|e| format!("couldn't keep a copy of backup.json: {e}"))?;
        // 3. One atomic save.
        b.save()?;
        write_ledger(&b.priority);
        Ok(Some(report))
    })
}

// ---------------------------------------------------------------------------
// Downgrade detection (maintainer decision: v0.4 -> v0.3 is unsupported; detect and
// warn, never touch the registry)
// ---------------------------------------------------------------------------

/// Side copy of the priority records, written after every successful save.
/// Warden 0.3 doesn't know this file, so it survives a downgrade even though
/// 0.3 drops the `priority` section from backup.json when it saves.
const LEDGER_FILE: &str = "priority-ledger.json";

fn ledger_path() -> std::path::PathBuf {
    crate::util::data_dir().join(LEDGER_FILE)
}

/// Best effort (a failure only weakens downgrade detection). Never in the
/// administrator helper: the window writes it after the helper's change.
fn write_ledger(book: &Book) {
    // Tests never write the real data folder (they run with the real LOCALAPPDATA).
    if cfg!(test) || crate::helper::sealed() {
        return;
    }
    let path = ledger_path();
    let Ok(json) = serde_json::to_string_pretty(book) else { return };
    let _ = crate::safe_fs::replace_file(&path, json.as_bytes());
}

/// After a change made by the administrator helper: update the side copy
/// from the protected store (readable without administrator rights).
pub fn refresh_ledger() {
    write_ledger(&crate::backup::Backup::load().priority);
}

fn read_ledger() -> Option<Book> {
    serde_json::from_str(&std::fs::read_to_string(ledger_path()).ok()?).ok()
}

/// True if backup.json was last saved by Warden 0.3 (no `version`) although
/// this version had written priority records (the ledger lists some). Must be
/// read before the v0.3 conversion, which saves backup.json with a version.
fn rewritten_by_older(b: &crate::backup::Backup, ledger: &Option<Book>) -> bool {
    // Only a file that was actually read and parsed and has no version counts.
    // A missing, unreadable or damaged file is never taken for a downgrade
    // (review W1).
    b.from_file && b.unversioned && !b.read_only && ledger.as_ref().is_some_and(|l| !l.entries.is_empty())
}

/// Pure (tested): after an older Warden rewrote the data, records it dropped
/// come back as "Ownership unclear" (Forget only; the registry is never
/// touched). Entries already present (e.g. converted from v0.3's own records
/// just before) win. Returns how many were restored.
fn reconcile_downgrade(b: &mut crate::backup::Backup, ledger: Option<Book>, rewritten: bool) -> usize {
    let Some(ledger) = ledger else { return 0 };
    // Re-checked on this load: never add to (and so never save) a fallback.
    if !rewritten || b.read_only || b.unreadable || !b.from_file {
        return 0;
    }
    let mut n = 0;
    for e in ledger.entries {
        if b.priority.find(e.exe()).is_some() {
            continue;
        }
        b.priority.entries.push(Entry::Unclear {
            exe: e.exe().to_string(),
            reason: "An older version of Warden rewrote Warden's data after this entry was made, so Warden can't \
                     confirm the current value is still its own."
                .into(),
        });
        n += 1;
    }
    if n > 0 {
        b.priority.version = ownership::BOOK_VERSION;
    }
    n
}

fn check_downgrade(rewritten: bool, ledger: Option<Book>) -> Result<usize, String> {
    locked(|| {
        let mut b = crate::backup::Backup::load();
        let n = reconcile_downgrade(&mut b, ledger, rewritten);
        if n > 0 {
            b.save()?;
            write_ledger(&b.priority);
        }
        Ok(n)
    })
}

static STARTUP_NOTE: Mutex<Option<(bool, String)>> = Mutex::new(None);

/// Start-up and uninstaller entry point: converts v0.3 records, then checks
/// for a downgrade. Neither writes the registry.
pub fn prepare() {
    migrate_at_startup();
}

/// Start-up entry point: runs the migration and keeps a note for the UI.
pub fn migrate_at_startup() {
    // 1. Was the data rewritten by an older Warden? (read before step 2)
    let ledger = read_ledger();
    let rewritten = locked(|| rewritten_by_older(&crate::backup::Backup::load(), &ledger));
    // 2. Convert v0.3 records (including any the older version added).
    let migrated = migrate_v03();
    // 3. Bring back records the older version dropped, as Ownership unclear.
    let downgrade = match check_downgrade(rewritten, ledger) {
        Ok(0) => None,
        Ok(n) => Some(format!(
            "An older version of Warden was used after this one and rewrote Warden's data. {n} game priority \
             record(s) can no longer be confirmed and won't be changed (see Gaming & Display > Per-game settings). \
             Downgrading isn't supported."
        )),
        Err(e) => Some(format!("Warden couldn't check its game priority records ({e}). Nothing was changed.")),
    };
    let note = match migrated {
        Ok(None) => None,
        Ok(Some(r)) if r.unclear == 0 => Some((true, format!("Converted {} game priority record(s) from an older version of Warden.", r.converted))),
        Ok(Some(r)) => Some((
            false,
            format!(
                "Converted {} game priority record(s) from an older version of Warden; {} couldn't be confirmed as Warden's and \
                 won't be changed (see Gaming & Display > Per-game settings).",
                r.converted, r.unclear
            ),
        )),
        Err(e) => Some((false, format!("Game priority records from an older version of Warden weren't converted yet ({e}). Nothing was changed. Warden will try again next start."))),
    };
    let note = match (downgrade, note) {
        (Some(d), Some((_, m))) => Some((false, format!("{d} {m}"))),
        (Some(d), None) => Some((false, d)),
        (None, n) => n,
    };
    *STARTUP_NOTE.lock().unwrap_or_else(|p| p.into_inner()) = note;
}

/// The migration note, once (ok, text).
pub fn take_startup_note() -> Option<(bool, String)> {
    STARTUP_NOTE.lock().unwrap_or_else(|p| p.into_inner()).take()
}

/// `backup.v0.3.json`, or `backup.v0.3-<unix>[-n].json` if that already
/// exists (e.g. migration ran again after a downgrade). Never overwrites.
fn free_copy_name(path: &std::path::Path) -> std::path::PathBuf {
    let first = path.with_file_name("backup.v0.3.json");
    if !first.exists() {
        return first;
    }
    let secs = crate::util::now();
    (0..1000u32)
        .map(|n| {
            path.with_file_name(if n == 0 {
                format!("backup.v0.3-{secs}.json")
            } else {
                format!("backup.v0.3-{secs}-{n}.json")
            })
        })
        .find(|p| !p.exists())
        .unwrap_or_else(|| path.with_file_name(format!("backup.v0.3-{secs}-last.json")))
}

/// True if v0.3 priority data is waiting to be converted.
pub fn legacy_pending() -> bool {
    needs_migration(&crate::backup::Backup::load())
}

fn needs_migration(b: &crate::backup::Backup) -> bool {
    !b.priority.migrated_v03 && (!b.game_priorities.is_empty() || b.extras.keys().any(|k| k.starts_with("ifeo_")))
}

/// Pure part of the migration (tested): converts and clears the legacy data.
fn apply_migration(
    b: &mut crate::backup::Backup,
    history: &Result<ownership::HistoryEvidence, String>,
    reg: &impl Registry,
) -> Result<MigrationReport, String> {
    let legacy = ownership::Legacy { game_priorities: b.game_priorities.clone(), extras: b.extras.clone() };
    let mut report = MigrationReport::default();
    for e in ownership::migrate(&legacy, history, reg)? {
        if b.priority.find(e.exe()).is_some() {
            continue; // already known to v0.4: never duplicated
        }
        match e {
            Entry::Record(_) => report.converted += 1,
            Entry::Unclear { .. } => report.unclear += 1,
        }
        b.priority.entries.push(e);
    }
    b.game_priorities.clear();
    b.extras.retain(|k, _| !k.starts_with("ifeo_"));
    b.priority.migrated_v03 = true;
    b.priority.version = ownership::BOOK_VERSION;
    Ok(report)
}

/// Admin round-trip test only: a made-up exe name with no file to check.
#[cfg(test)]
pub(crate) fn set_game_priority_by_name_for_test(exe: &str, prio: GamePriority) -> Result<(), String> {
    set_game_priority(exe, prio)
}

#[cfg(test)]
mod probe;
#[cfg(test)]
mod tests;
