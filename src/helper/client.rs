//! The window's side of the administrator helper: start it through UAC when
//! first needed, keep one session, send requests.
//!
//! Tests never start a helper (see `elevated::send`), so in test builds
//! this module is unused.
#![cfg_attr(test, allow(dead_code))]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};

use super::pipe::{self, Owned, Server};
use super::{Envelope, Reply, Request, PROTOCOL};

/// How long to wait for the helper to connect once Windows has started it.
const CONNECT_TIMEOUT_MS: u32 = 60_000;

struct Session {
    server: Server,
    process: Owned,
}

/// Held for a whole request, UAC prompt included, by the action worker. The
/// UI thread never waits on it (see `active`).
static SESSION: Mutex<Option<Session>> = Mutex::new(None);
/// Whether a session existed when the lock was last released; what `active`
/// reports while a request holds the lock.
static HAD_SESSION: AtomicBool = AtomicBool::new(false);
/// How many helpers this window has started; tells one from the next.
static STARTED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// Warden's window, so Windows' prompt (or its "blocked" message) opens in
/// front of it rather than behind. 0 = none known.
static OWNER: AtomicIsize = AtomicIsize::new(0);

/// Called by the window each time it (re)marks itself.
pub fn set_owner(hwnd: isize) {
    OWNER.store(hwnd, Ordering::Relaxed);
}

fn lock() -> MutexGuard<'static, Option<Session>> {
    // A panic elsewhere must not lock every later request out.
    SESSION.lock().unwrap_or_else(|e| e.into_inner())
}

/// True while a helper is running for this window. Never blocks (it runs on
/// every frame).
pub fn active() -> bool {
    match SESSION.try_lock() {
        Ok(s) => s.as_ref().is_some_and(|s| alive(&s.process)),
        Err(TryLockError::Poisoned(e)) => e.into_inner().as_ref().is_some_and(|s| alive(&s.process)),
        Err(TryLockError::WouldBlock) => HAD_SESSION.load(Ordering::Relaxed),
    }
}

/// Which helper the latest request went to (0 = none started yet).
pub fn session() -> u64 {
    STARTED.load(Ordering::Relaxed)
}

/// End the helper now (it also ends on its own when the window closes). Does
/// nothing while a request is running.
pub fn end() {
    if let Ok(mut s) = SESSION.try_lock() {
        *s = None;
        HAD_SESSION.store(false, Ordering::Relaxed);
    }
}

fn alive(p: &Owned) -> bool {
    use windows_sys::Win32::System::Threading::WaitForSingleObject;
    // SAFETY: `p` is the helper's process handle from the elevation call
    // (SEE_MASK_NOCLOSEPROCESS: full access, so SYNCHRONIZE), owned by the
    // Session and borrowed across the call; WaitForSingleObject takes no
    // pointers, and a zero timeout only polls. 0x102 is WAIT_TIMEOUT
    // (still running); a failed wait counts as not alive.
    unsafe { WaitForSingleObject(p.0, 0) == 0x102 }
}

/// The executable to start as the helper: this one. (The Windows Sandbox
/// end-to-end test runs from the unit-test binary and names the installed
/// warden.exe instead.)
fn helper_exe() -> Result<std::path::PathBuf, String> {
    #[cfg(test)]
    if let Some(p) = std::env::var_os("WARDEN_E2E_EXE") {
        return Ok(p.into());
    }
    std::env::current_exe().map_err(|e| format!("can't find warden.exe: {e}"))
}

/// Start the helper elevated and wait until it has connected.
fn launch() -> Result<Session, String> {
    use windows_sys::Win32::UI::Shell::{
        ShellExecuteExW, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW,
    };

    let token = pipe::random_token()?;
    let name = pipe::pipe_name(&token).ok_or("internal error: pipe name")?;
    let server = Server::create(&name, pipe::PIPE_SDDL)?;
    let exe = helper_exe()?;
    // Only from a folder no other account can change (A3).
    crate::protected::install_dir::helper_location_ok(&exe)?;
    let verb = crate::util::wide("runas");
    let file = crate::util::wide(&exe.to_string_lossy());
    let params = crate::util::wide(&format!("{} {token} {}", super::FLAG, std::process::id()));
    // SAFETY: SHELLEXECUTEINFOW is a plain C struct (integers, nullable
    // pointers and handles, a union of handles); all-zero bytes is a valid
    // value and means "not set" for every optional field.
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpVerb = verb.as_ptr();
    info.lpFile = file.as_ptr();
    info.lpParameters = params.as_ptr();
    info.hwnd = OWNER.load(Ordering::Relaxed) as windows_sys::Win32::Foundation::HWND;
    // SW_HIDE: the helper has no window.
    info.nShow = 0;
    // SAFETY: `info` is initialised with cbSize set to its own size. lpVerb,
    // lpFile and lpParameters point to NUL-terminated buffers (`verb`,
    // `file`, `params`) that live until the end of this function, past the
    // call; SEE_MASK_NOASYNC makes the call finish using them before it
    // returns. `hwnd` is only a parent-window hint (a stale value is
    // validated by Windows, not dereferenced). With SEE_MASK_NOCLOSEPROCESS
    // the returned hProcess is ours to close; it is null-checked and owned
    // below.
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        // SAFETY: GetLastError takes no arguments and has no preconditions;
        // it is read right after the failed call, before anything else.
        let e = unsafe { windows_sys::Win32::Foundation::GetLastError() };
        return Err(if e == 1223 {
            "Windows didn't give Warden administrator permission (the prompt was cancelled, or this PC doesn't allow it), so \
             nothing was changed."
                .into()
        } else {
            format!("Windows couldn't start Warden's administrator helper (error {e}), so nothing was changed.")
        });
    }
    if info.hProcess.is_null() {
        return Err("Windows started the administrator helper without a handle to it, so nothing was changed.".into());
    }
    let process = Owned(info.hProcess);
    accept_helper(&server, &process, CONNECT_TIMEOUT_MS)?;
    Ok(Session { server, process })
}

/// Wait for the helper to connect, and accept the connection only if the
/// process that connected is `process` (the one Windows started).
pub(super) fn accept_helper(server: &Server, process: &Owned, timeout_ms: u32) -> Result<(), String> {
    use windows_sys::Win32::System::Threading::GetProcessId;
    // SAFETY: `process` is an open process handle owned by the caller and
    // borrowed across the call; GetProcessId takes no pointers. On failure it
    // returns 0, which never equals a real client's id, so the check refuses.
    let expected = unsafe { GetProcessId(process.0) };
    let pid = server.accept(process.0, timeout_ms)?;
    if pid != expected {
        return Err("Something other than Warden's helper answered, so nothing was changed.".into());
    }
    Ok(())
}

/// Send one request, starting the helper (one UAC prompt) if none is running.
/// A helper that ended while idle is restarted once, but only when the
/// request was never delivered; a request that may have run is never sent twice.
pub fn request(req: Request) -> Result<Reply, String> {
    let msg = serde_json::to_vec(&Envelope { v: PROTOCOL, req }).map_err(|e| e.to_string())?;
    let mut guard = lock();
    let r = request_locked(&mut guard, &msg);
    HAD_SESSION.store(guard.is_some(), Ordering::Relaxed);
    r
}

fn request_locked(guard: &mut Option<Session>, msg: &[u8]) -> Result<Reply, String> {
    for attempt in 0..2 {
        if guard.as_ref().is_none_or(|s| !alive(&s.process)) {
            *guard = None;
            *guard = Some(launch()?);
            STARTED.fetch_add(1, Ordering::Relaxed);
        }
        let s = guard.as_ref().expect("session set above");
        match s.server.send(msg, s.process.0) {
            Ok(()) => {}
            Err(_) if attempt == 0 => {
                *guard = None;
                continue;
            }
            Err(e) => return Err(format!("The administrator helper stopped ({e}), so nothing was changed.")),
        }
        return match s.server.receive(s.process.0) {
            Ok(bytes) => serde_json::from_slice::<Reply>(&bytes).map_err(|_| {
                "The administrator helper sent an unreadable answer. Check the change's current state.".to_string()
            }),
            Err(e) => {
                *guard = None;
                Err(format!(
                    "The administrator helper stopped while working ({e}). Check the change's current state before \
                     trying again."
                ))
            }
        };
    }
    Err("The administrator helper couldn't be reached.".into())
}
