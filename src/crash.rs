//! Crash note (audit I2). A panic anywhere in the window process writes a short
//! note to `crash.txt` in Warden's data folder, and a panic on the window's own
//! thread also tells the user, instead of Warden vanishing without a word.
//! Nothing is sent anywhere. Not used by the administrator helper or setup's
//! command-line steps (they use no per-user files and have no window).

/// The note's file name, in Warden's data folder (`util::data_dir`).
pub const FILE: &str = "crash.txt";

/// Install the hook. Rust's own report (stderr) still runs first.
pub fn install() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        default(info);
        let thread = std::thread::current();
        let name = thread.name().unwrap_or("unnamed").to_string();
        let message = payload_text(info.payload());
        let location = info.location().map(|l| format!("{}:{}", l.file(), l.line()));
        let path = crate::util::data_dir().join(FILE);
        let _ = crate::safe_fs::replace_file(&path, note(&name, &message, location.as_deref()).as_bytes());
        if name == "main" {
            tell_user(&path);
        }
    }));
}

/// What a worker reports when its code panicked (the hook has already
/// written the note).
pub const WORKER_FAILED: &str =
    "Warden hit an internal error, so this stopped. Details are in crash.txt in Warden's data folder.";

/// Run a worker thread's work so that a panic ends it like any other error:
/// the page that waits for it shows [`WORKER_FAILED`] instead of "Running…"
/// forever (audit I2).
pub fn guarded<T>(work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).unwrap_or_else(|_| Err(WORKER_FAILED.into()))
}

/// The panic's message, if it is text.
fn payload_text(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>()
        .map(|s| s.to_string())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "(no message)".into())
}

/// The note's text (pure). No personal data: version, time, thread, message
/// and the source line in Warden's own code.
pub(crate) fn note(thread: &str, message: &str, location: Option<&str>) -> String {
    let st = local_time();
    format!(
        "Warden {} stopped with an internal error.\r\n\
         Time: {:04}-{:02}-{:02} {:02}:{:02}:{:02} (local)\r\n\
         Part: {thread}\r\n\
         Error: {message}\r\n\
         Where: {}\r\n\
         \r\n\
         Your changes and backups are kept; reopen Warden to continue. This file stays on this PC.\r\n",
        env!("CARGO_PKG_VERSION"),
        st.wYear,
        st.wMonth,
        st.wDay,
        st.wHour,
        st.wMinute,
        st.wSecond,
        location.unwrap_or("unknown"),
    )
}

fn local_time() -> windows_sys::Win32::Foundation::SYSTEMTIME {
    use windows_sys::Win32::System::SystemInformation::GetLocalTime;
    // SAFETY: plain out-struct.
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    }
}

/// A message box shown from its own thread: the window's thread is unwinding
/// and must not run its message loop again (re-entering the window code while
/// panicking could abort). The window stays frozen until the box is closed.
fn tell_user(path: &std::path::Path) {
    let text = format!(
        "Warden hit an internal error. If it closes, reopen it: your changes and backups are kept.\n\nDetails were \
         saved in {}",
        path.display()
    );
    let _ = std::thread::Builder::new()
        .name("crash-notice".into())
        .spawn(move || {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST,
            };
            let text = crate::util::wide(&text);
            let title = crate::util::wide("Warden");
            // SAFETY: NUL-terminated strings that outlive the call; no owner.
            unsafe {
                MessageBoxW(
                    std::ptr::null_mut(),
                    text.as_ptr(),
                    title.as_ptr(),
                    MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST,
                )
            };
        })
        .map(|h| h.join());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panicking_worker_reports_an_error_instead_of_never_finishing() {
        assert_eq!(guarded(|| Ok::<_, String>(7)), Ok(7));
        assert_eq!(guarded(|| Err::<u8, _>("failed".to_string())), Err("failed".to_string()));
        let r: Result<u8, String> = guarded(|| panic!("boom"));
        assert_eq!(r, Err(WORKER_FAILED.to_string()));
    }

    #[test]
    fn the_note_names_the_error_and_holds_no_paths_of_the_user() {
        let n = note("main", "index out of bounds", Some("src/ui/mod.rs:12"));
        assert!(n.contains("index out of bounds") && n.contains("src/ui/mod.rs:12") && n.contains("Part: main"));
        assert!(n.contains(env!("CARGO_PKG_VERSION")));
        assert!(!n.contains("Users"), "{n}");
        assert!(note("w", "x", None).contains("Where: unknown"));
    }

    #[test]
    fn text_and_owned_messages_are_both_read() {
        assert_eq!(payload_text(&"static"), "static");
        assert_eq!(payload_text(&String::from("owned")), "owned");
        assert_eq!(payload_text(&42u32), "(no message)");
    }
}
