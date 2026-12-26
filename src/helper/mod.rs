//! Warden's administrator helper (A2).
//!
//! The window always runs as the signed-in user. When a change needs
//! administrator rights, the window starts `warden.exe --helper` through the
//! normal UAC prompt ([`client`]) and sends it requests over a private pipe
//! ([`pipe`]). The helper ends when the window closes or after
//! [`IDLE_EXIT`] without a request.
//!
//! **The helper trusts no request.** Microsoft doesn't treat UAC as a
//! security boundary, so another program running as the user could take over
//! the window and send requests. Every request is therefore one of a closed
//! list of Warden's own operations ([`Request`]), with no paths, commands,
//! registry locations or addresses from the caller, and is checked again
//! here before the same backend code (with its own checks) runs:
//!
//! - tweaks: catalogue ids only, never per-user ones (those belong to the
//!   window's own account);
//! - DNS: a preset name from Warden's list; the addresses come from the list;
//! - the DNS cache: emptied with one fixed command, no input;
//! - game priority: an executable name (the backend's name rules and blocked
//!   list apply) and one of the two classes Warden offers;
//! - startup: all-users entries only, the backend re-reads the entry and
//!   refuses protected ones;
//! - repairs: checks always; a repair only after this helper's own check
//!   found it needed (never from a file the user can change);
//! - restore points: description filtered by the backend;
//! - the clean migration from Warden versions before 0.7.0
//!   ([`crate::legacy::LegacyOp`]): a catalogue registry value (HKLM only)
//!   restored only while it still holds Warden's value and only to a value in
//!   the catalogue's allowed set for it (never one that slows the PC down or
//!   weakens its security); an adapter set to automatic DNS only while it still
//!   uses one of Warden's presets; a power plan switched back only while
//!   Warden's plan is active; an older per-game CPU priority removed only
//!   while it is still the value that version wrote; never over a record
//!   this version keeps for the same setting. The window sends these only
//!   after the user chose them. Every check runs here, on the live system;
//!   nothing in the request is trusted for a value to write.
//! - PresentMon (0.9 auto-benchmarking, test builds only): the path of the
//!   file the user chose. It must be a plain local path; the file is read once
//!   (no link followed, no write or delete sharing) and copied into Warden's
//!   protected folder only if its SHA-256 is an exact tested Intel build and
//!   its signature is Intel's ([`pmtrust`]). Nothing from it is sent back
//!   but the verdict.
//!
//! **The helper never reads or writes the user's files** ("sealed", see
//! [`seal`]; the PresentMon source above is the one read-only exception):
//! backups come only from the protected store, per-user data paths lead
//! nowhere, and History entries are sent back to the window, which records
//! them in its own account (with a standard user typing an administrator's
//! password, the helper runs as that administrator).
#![deny(clippy::undocumented_unsafe_blocks)]

pub mod client;
#[cfg(any(test, feature = "e2e-window"))]
pub mod e2e;
pub mod pipe;
// 0.9 auto-benchmarking: PresentMon's protected copy and its only launch.
// Hidden: tests and test-instance builds, like bench::presentmon.
#[cfg(any(test, feature = "test-instance"))]
pub mod pmtrust;

use serde::{Deserialize, Serialize};

use crate::history::ChangeKind;
use crate::repair::{Finished, Job, Saved};

/// Bumped on any change to [`Request`] or [`Reply`]; both ends are the same
/// executable, so a mismatch means a broken install.
pub const PROTOCOL: u32 = 4;

/// The helper exits after this long without a request.
pub const IDLE_EXIT: std::time::Duration = std::time::Duration::from_secs(5 * 60);

/// The helper exits after this long in all, between requests, however often
/// it is used (audit A2-04: keep-alive requests or a duplicated pipe handle
/// can't keep an elevated process around). Windows asks again next time.
pub const MAX_LIFETIME: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Longest string field a request may carry.
const MAX_FIELD: usize = 260;

/// Longest file path a request may carry (PresentMon's source).
#[cfg(any(test, feature = "test-instance"))]
const MAX_PATH_FIELD: usize = 1024;

/// One request: protocol version plus the operation.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Envelope {
    pub v: u32,
    pub req: Request,
}

/// Everything the helper can do. Nothing else. (`LegacyRestore`: one machine-wide
/// restore of the clean migration; the answer's Ok text is the
/// [`crate::legacy::Outcome`] as JSON. `StagePresentMon`: copy the PresentMon
/// file the user chose into Warden's protected folder, only an exact tested
/// Intel build; refused in builds without auto-benchmarking.)
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    ApplyTweak { id: String },
    RevertTweak { id: String },
    SetDnsPreset { preset: String },
    RestoreDns,
    FlushDnsCache,
    SetGamePriority { exe: String, high: bool },
    RemoveGamePriority { exe: String },
    ForgetGamePriority { exe: String, cleanup: bool },
    SetStartup { id: String, enabled: bool },
    RestoreStartup { id: String },
    Repair { job: Job },
    CreateRestorePoint { description: String },
    LegacyRestore { op: crate::legacy::LegacyOp },
    StagePresentMon { source: String },
}
/// A History record made in the helper, for the window to write.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum HistoryEvent {
    Applied {
        kind: ChangeKind,
        target_id: String,
        name: String,
        description: String,
        original: String,
        new_value: String,
        admin: bool,
        restorable: bool,
    },
    Restore {
        kind: ChangeKind,
        target_id: String,
        result: Result<(), String>,
    },
    /// An informational entry ([`crate::history::record_note`]).
    Note {
        kind: ChangeKind,
        target_id: String,
        name: String,
        note: String,
    },
}

/// The helper's answer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    /// Ok carries a message where the operation has one (restore points).
    pub result: Result<String, String>,
    pub history: Vec<HistoryEvent>,
    /// For repairs and checks: the outcome and the helper's check results.
    pub repair: Option<(Option<Finished>, Saved)>,
}

impl Reply {
    fn err(e: impl Into<String>) -> Reply {
        Reply { result: Err(e.into()), history: Vec::new(), repair: None }
    }
}

// ---------------------------------------------------------------------------
// Sealed mode: no per-user files in the helper
// ---------------------------------------------------------------------------

#[cfg(not(test))]
static SEALED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
#[cfg(not(test))]
static SINK: std::sync::Mutex<Vec<HistoryEvent>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    static SEALED_T: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SINK_T: std::cell::RefCell<Vec<HistoryEvent>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// True in the helper once it has set up the store: from then on it never
/// touches the user's files.
pub fn sealed() -> bool {
    #[cfg(not(test))]
    return SEALED.load(std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    SEALED_T.with(|s| s.get())
}

/// Audit A2-03: while the helper reads Warden 0.6's per-user files (before it
/// seals), it never creates the per-user data folder: a folder that doesn't
/// exist holds nothing to move, and creating it would follow whatever the
/// path leads to.
static PRE_SEAL: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// True in the helper while it reads the old per-user files.
pub fn pre_seal() -> bool {
    PRE_SEAL.load(std::sync::atomic::Ordering::SeqCst)
}

fn seal(on: bool) {
    #[cfg(not(test))]
    SEALED.store(on, std::sync::atomic::Ordering::SeqCst);
    #[cfg(test)]
    SEALED_T.with(|s| s.set(on));
}

/// History, from inside the helper: kept for the reply instead of written.
pub(crate) fn sink(ev: HistoryEvent) {
    #[cfg(not(test))]
    if let Ok(mut s) = SINK.lock() {
        s.push(ev);
    }
    #[cfg(test)]
    SINK_T.with(|s| s.borrow_mut().push(ev));
}

fn take_sink() -> Vec<HistoryEvent> {
    #[cfg(not(test))]
    return SINK.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
    #[cfg(test)]
    SINK_T.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

/// Where per-user paths lead while sealed: the Null device, which keeps no
/// files. A per-user read finds nothing and a write is discarded (or fails),
/// so nothing lands in another account's profile. Saves that matter are
/// refused before they get here (backup, priority ledger, repair results),
/// and History goes to the sink.
pub const SEALED_DATA_DIR: &str = r"\\?\GLOBALROOT\Device\Null\Warden";

// ---------------------------------------------------------------------------
// Dispatch
// ---------------------------------------------------------------------------

/// The helper's own state between requests.
#[derive(Default)]
pub struct State {
    /// Results of checks this helper ran itself; the only basis for a repair.
    repair: Saved,
}

fn field(s: &str) -> Result<&str, String> {
    if s.is_empty() || s.len() > MAX_FIELD || s.chars().any(char::is_control) {
        Err("The request was malformed, so nothing was changed.".into())
    } else {
        Ok(s)
    }
}

/// A file path field: like [`field`], up to [`MAX_PATH_FIELD`] characters.
/// The path rules themselves are checked by the operation.
#[cfg(any(test, feature = "test-instance"))]
fn path_field(s: &str) -> Result<&str, String> {
    if s.is_empty() || s.chars().count() > MAX_PATH_FIELD || s.chars().any(char::is_control) {
        Err("The request was malformed, so nothing was changed.".into())
    } else {
        Ok(s)
    }
}

/// Every string in a migration request has the usual field limits.
fn legacy_op_fields(op: &crate::legacy::LegacyOp) -> Result<(), String> {
    use crate::backup::RegValue;
    use crate::legacy::LegacyOp;
    match op {
        LegacyOp::Registry { id, root, path, name, original } => {
            for s in [id, root, path, name] {
                field(s)?;
            }
            if let Some(RegValue::Sz(s)) = original {
                if s.len() > MAX_FIELD || s.chars().any(char::is_control) {
                    return Err("The request was malformed, so nothing was changed.".into());
                }
            }
        }
        LegacyOp::PowerPlan { created, previous } => {
            for s in [created, previous].into_iter().flatten() {
                field(s)?;
            }
        }
        LegacyOp::DnsToAutomatic { guid } => {
            field(guid)?;
        }
        LegacyOp::GamePriority { exe, .. } => {
            field(exe)?;
        }
    }
    Ok(())
}

/// How long a change waits for another account's Warden to finish its own.
pub const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Run one request (in the helper; tests call it directly).
pub fn dispatch(req: Request, state: &mut State, runner: &mut dyn crate::repair::Runner) -> Reply {
    take_sink();
    let mut repair = None;
    let result = (|| -> Result<String, String> {
        // Held to the end of the change. Not for these, which can take long
        // and don't touch the backup.
        let _lock = match &req {
            Request::Repair { .. }
            | Request::CreateRestorePoint { .. }
            | Request::FlushDnsCache
            | Request::StagePresentMon { .. } => None,
            _ => crate::protected::lock_changes(LOCK_WAIT)?,
        };
        match req {
            Request::ApplyTweak { id } => {
                let id = field(&id)?;
                if !crate::tweaks::is_known(id) || crate::tweaks::touches_user_hive(id) {
                    // Refused either way; a known machine-wide change the engine
                    // can't make (a service that isn't installed) says why (T-06).
                    return Err(crate::tweaks::unavailable_reason(id)
                        .unwrap_or_else(|| format!("The helper doesn't apply '{id}'.")));
                }
                crate::tweaks::apply(id).map(|()| String::new())
            }
            Request::RevertTweak { id } => {
                let id = field(&id)?;
                if crate::tweaks::revert_authorization(id).is_none() || crate::tweaks::revert_touches_user_hive(id) {
                    return Err(format!("The helper doesn't revert '{id}'."));
                }
                crate::tweaks::revert(id).map(|()| String::new())
            }
            Request::SetDnsPreset { preset } => {
                let preset = field(&preset)?;
                let r = crate::net_dns::resolvers()
                    .into_iter()
                    .find(|r| r.name == preset)
                    .ok_or_else(|| format!("'{preset}' isn't one of Warden's DNS choices."))?;
                let list = |a: [&str; 2]| a.iter().filter(|s| !s.is_empty()).map(|s| s.to_string()).collect::<Vec<_>>();
                crate::net_dns::apply_dns(&list(r.v4), &list(r.v6)).map(|()| String::new())
            }
            Request::RestoreDns => crate::net_dns::restore_dns().map(|()| String::new()),
            Request::FlushDnsCache => crate::tweaks::flush_dns().map(|()| String::new()),
            Request::SetGamePriority { exe, high } => {
                let exe = field(&exe)?;
                if let Some(why) = crate::priority::host_problem() {
                    return Err(why);
                }
                let prio =
                    if high { crate::priority::GamePriority::High } else { crate::priority::GamePriority::AboveNormal };
                crate::priority::set_game_priority(exe, prio).map(|()| String::new())
            }
            Request::RemoveGamePriority { exe } => {
                crate::priority::remove_game_priority(field(&exe)?).map(|()| String::new())
            }
            Request::ForgetGamePriority { exe, cleanup } => {
                crate::priority::forget_game_priority(field(&exe)?, cleanup).map(|()| String::new())
            }
            Request::SetStartup { id, enabled } => {
                let id = field(&id)?;
                if !crate::startup::is_machine_id(id) {
                    return Err("The helper only changes startup entries of all users.".into());
                }
                crate::startup::set_enabled(id, enabled).map(|()| String::new())
            }
            Request::RestoreStartup { id } => {
                let id = field(&id)?;
                if !crate::startup::is_machine_id(id) {
                    return Err("The helper only changes startup entries of all users.".into());
                }
                crate::startup::restore_original(id).map(|()| String::new())
            }
            Request::Repair { job } => {
                let approval = job.changes_windows().then(|| crate::repair::Approval::confirmed_by_user(job));
                let r = crate::repair::run(runner, job, approval, true, &mut state.repair, crate::util::now());
                repair = Some((r.as_ref().ok().cloned(), state.repair.clone()));
                r.map(|_| String::new())
            }
            Request::CreateRestorePoint { description } => crate::preflight::create_restore_point(field(&description)?),
            Request::LegacyRestore { op } => {
                legacy_op_fields(&op)?;
                if op.per_user() {
                    // HKCU here is the administrator's own hive, never the user's.
                    return Err("The helper doesn't change per-user settings.".into());
                }
                let outcome = crate::legacy::exec(&op);
                serde_json::to_string(&outcome).map_err(|e| e.to_string())
            }
            #[cfg(any(test, feature = "test-instance"))]
            Request::StagePresentMon { source } => {
                let source = path_field(&source)?;
                pmtrust::stage(std::path::Path::new(source)).map(|s| s.message())
            }
            #[cfg(not(any(test, feature = "test-instance")))]
            Request::StagePresentMon { .. } => {
                Err("Automatic benchmarking isn't part of this Warden build. Nothing was changed.".into())
            }
        }
    })();
    Reply { result, history: take_sink(), repair }
}

/// Handle one raw message: anything that isn't a current-version request is
/// answered with an error and changes nothing.
pub fn handle_raw(msg: &[u8], state: &mut State, runner: &mut dyn crate::repair::Runner) -> Reply {
    // No request has a list anywhere, but serde's derived structs also accept
    // one in place of an object (`[1, {...}]`): refused, so only the one
    // documented form is understood. The typed parse still runs, for its
    // duplicate- and unknown-field checks.
    if serde_json::from_slice::<serde_json::Value>(msg).map_or(true, |v| has_array(&v)) {
        return Reply::err("The request was malformed, so nothing was changed.");
    }
    match serde_json::from_slice::<Envelope>(msg) {
        Ok(e) if e.v == PROTOCOL => dispatch(e.req, state, runner),
        Ok(_) => Reply::err("The administrator helper is from a different Warden version. Reinstall Warden."),
        Err(_) => Reply::err("The request was malformed, so nothing was changed."),
    }
}

fn has_array(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Array(_) => true,
        serde_json::Value::Object(m) => m.values().any(has_array),
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// The helper process
// ---------------------------------------------------------------------------

/// Command-line flag that starts the helper.
pub const FLAG: &str = "--helper";

/// Exit codes.
pub const EXIT_NOT_ELEVATED: i32 = 20;
pub const EXIT_BAD_ARGS: i32 = 21;
pub const EXIT_NO_WINDOW: i32 = 22;

struct Gate {
    started: std::time::Instant,
    last: std::time::Instant,
    busy: bool,
}

fn idle_exit_due(g: &Gate) -> bool {
    !g.busy && (g.last.elapsed() > IDLE_EXIT || too_old(g))
}

fn too_old(g: &Gate) -> bool {
    g.started.elapsed() > MAX_LIFETIME
}

/// Open the window's pipe `name`, but only if the process that created it is
/// `window_pid` (the window named on the command line) and that process runs
/// this same program file (the installed warden.exe). Any other program of
/// the user could create a pipe under a name it chose and start the helper
/// with its own pid; it can't make its process run warden.exe's file. None
/// otherwise, including when anything can't be checked.
fn open_window_pipe(name: &str, window_pid: u32) -> Option<pipe::Client> {
    // The process is held open before the pid comparison, so its id can't be
    // reused by another process while it is checked.
    let window = open_process(window_pid)?;
    let conn = pipe::Client::connect(name).ok()?;
    if conn.server_pid() != Ok(window_pid) || !still_running(&window) {
        return None;
    }
    let theirs = process_image(&window)?;
    let mine = std::env::current_exe().ok()?;
    same_file(&mine, &theirs).then_some(conn)
}

fn open_process(pid: u32) -> Option<pipe::Owned> {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: OpenProcess takes no pointers; `pid` is just a number (any
    // value only makes the open fail). The result is null-checked, and a
    // non-null handle is new and unshared, so `Owned` becomes its only owner
    // and closes it once.
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    (!h.is_null()).then(|| pipe::Owned(h))
}

fn still_running(p: &pipe::Owned) -> bool {
    use windows_sys::Win32::Foundation::STILL_ACTIVE;
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    let mut code = 0u32;
    // SAFETY: `p` is an open process handle (from `open_process`, with
    // PROCESS_QUERY_LIMITED_INFORMATION, which GetExitCodeProcess accepts),
    // borrowed so it stays open across the call; `code` is a valid u32 out
    // pointer.
    unsafe { GetExitCodeProcess(p.0, &mut code) != 0 && code == STILL_ACTIVE as u32 }
}

/// The full path of the program file a process runs.
fn process_image(p: &pipe::Owned) -> Option<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Threading::{QueryFullProcessImageNameW, PROCESS_NAME_WIN32};
    let mut buf = vec![0u16; 32_768];
    let mut len = buf.len() as u32;
    // SAFETY: `p` is an open process handle with
    // PROCESS_QUERY_LIMITED_INFORMATION (what QueryFullProcessImageNameW
    // needs), borrowed across the call. `buf` holds 32,768 u16s and `len`
    // starts as exactly that count in characters, so the API writes inside
    // `buf`; on success it sets `len` to the characters written (no NUL),
    // which is at most `buf.len()`, so the truncate below is in bounds.
    if unsafe { QueryFullProcessImageNameW(p.0, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) } == 0 {
        return None;
    }
    buf.truncate(len as usize);
    Some(std::ffi::OsString::from_wide(&buf).into())
}

/// True if both paths are the same file on disk (same volume and file
/// index), not merely the same text: a copy, another file under the same name
/// elsewhere, or a link to it are all different. Neither path's last part is
/// followed if it's a link, and anything that can't be read counts as different.
fn same_file(a: &std::path::Path, b: &std::path::Path) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
    };
    let id = |p: &std::path::Path| -> Option<(u32, u64)> {
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
        let h = crate::safe_fs::open_no_follow(p, FILE_READ_ATTRIBUTES, share).ok()??;
        let i = crate::safe_fs::info(h.0).ok()?;
        (i.attrs & (crate::safe_fs::REPARSE | crate::safe_fs::DIRECTORY) == 0).then_some(i.id)
    };
    matches!((id(a), id(b)), (Some(x), Some(y)) if x == y)
}

/// `warden.exe --helper <token> <window pid>`. Returns the exit code.
pub fn run(args: &[String]) -> i32 {
    if !crate::util::is_admin() {
        return EXIT_NOT_ELEVATED;
    }
    // A test override of the store location must never reach an elevated process.
    if std::env::var_os(crate::util::TEST_INSTANCE_VAR).is_some() {
        return EXIT_BAD_ARGS;
    }
    let (Some(token), Some(pid)) = (args.get(2), args.get(3).and_then(|p| p.parse::<u32>().ok())) else {
        return EXIT_BAD_ARGS;
    };
    if args.len() != 4 {
        return EXIT_BAD_ARGS;
    }
    let Some(name) = pipe::pipe_name(token) else { return EXIT_BAD_ARGS };
    let Some(conn) = open_window_pipe(&name, pid) else { return EXIT_NO_WINDOW };
    // Set up the protected store first (setting any records of Warden
    // versions before 0.7.0 in this account's files aside for the clean
    // migration), exactly as an elevated start always did. From here on the
    // helper never touches per-user files.
    PRE_SEAL.store(true, std::sync::atomic::Ordering::SeqCst);
    crate::backup::set_up_protected_store();
    seal(true);
    PRE_SEAL.store(false, std::sync::atomic::Ordering::SeqCst);

    // Idle exit and the start of a request take the same lock: the helper
    // either exits before a request begins (nothing changed; the window
    // reports it) or the request runs to the end. Never exit partway through.
    let gate = std::sync::Arc::new(std::sync::Mutex::new(Gate {
        started: std::time::Instant::now(),
        last: std::time::Instant::now(),
        busy: false,
    }));
    {
        let gate = gate.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            let g = gate.lock().unwrap_or_else(|e| e.into_inner());
            if idle_exit_due(&g) {
                std::process::exit(0); // while holding the lock
            }
        });
    }
    let mut state = State::default();
    let mut runner = crate::repair::WinRunner;
    loop {
        let msg = match conn.read() {
            Ok(Some(m)) => m,
            Ok(None) | Err(_) => return 0,
        };
        gate.lock().unwrap_or_else(|e| e.into_inner()).busy = true;
        let reply = handle_raw(&msg, &mut state, &mut runner);
        let out = serde_json::to_vec(&reply).unwrap_or_default();
        let sent = conn.write(&out);
        let mut g = gate.lock().unwrap_or_else(|e| e.into_inner());
        g.last = std::time::Instant::now();
        g.busy = false;
        // Checked after every answer too: requests sent back to back would
        // otherwise never leave the timer above a moment between two of them.
        if sent.is_err() || too_old(&g) {
            return 0;
        }
    }
}

#[cfg(test)]
mod tests;
