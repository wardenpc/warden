//! The pipe between Warden's window and its administrator helper (A2).
//!
//! The window (unelevated) creates the pipe under a random name *before* it
//! starts the helper, as the only instance (`FILE_FLAG_FIRST_PIPE_INSTANCE`),
//! local clients only, with an access list that admits only SYSTEM and
//! Administrators. In an unelevated token the Administrators group is
//! deny-only, so no unelevated program (including the user's own) can
//! connect: only an elevated process can. The window then checks that the
//! process that connected is the helper it started.
//!
//! The helper opens the pipe with `SECURITY_IDENTIFICATION`, so the window
//! (or anything pretending to be it) can't act with the helper's rights by
//! impersonating it, and checks that the pipe belongs to the process named on
//! its command line.
//!
//! Messages: a 4-byte little-endian length, then that many bytes (JSON),
//! at most [`MAX_MESSAGE`].

use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FlushFileBuffers, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForMultipleObjects, INFINITE};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};

/// Largest message either side accepts.
pub const MAX_MESSAGE: usize = 256 * 1024;

/// Who may connect to the pipe: SYSTEM and Administrators (an unelevated
/// token holds Administrators deny-only, so it can't). "OW" (owner rights)
/// with read-permissions only takes away the owner's implied right to change
/// the access list: the owner is the unelevated user who created the pipe.
pub const PIPE_SDDL: &str = "D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;RC;;;OW)";

/// Prefix of every helper pipe name; the rest is 32 random hex digits.
const PREFIX: &str = r"\\.\pipe\Warden.helper.";

/// How the window creates its pipe: the only instance of the name (a name
/// someone else already created is refused, never shared), overlapped I/O.
const OPEN_MODE: u32 = PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED;
/// Byte stream, local clients only.
const PIPE_MODE: u32 = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const WAIT_TIMEOUT: u32 = 0x102;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn last_error() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetLastError() }
}

/// An owned kernel handle.
pub struct Owned(pub HANDLE);
// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Owned {}
impl Drop for Owned {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: a handle this module owns.
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// 32 hex digits from the system RNG.
pub fn random_token() -> Result<String, String> {
    use windows_sys::Win32::Security::Cryptography::{BCryptGenRandom, BCRYPT_USE_SYSTEM_PREFERRED_RNG};
    let mut b = [0u8; 16];
    // SAFETY: valid buffer; null algorithm with SYSTEM_PREFERRED_RNG is documented.
    let st = unsafe { BCryptGenRandom(std::ptr::null_mut(), b.as_mut_ptr(), 16, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    if st < 0 {
        return Err("Windows' random number generator is unavailable".into());
    }
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The pipe name for a token, or None unless the token is exactly 32
/// lowercase hex digits (the helper never builds a name from anything else).
pub fn pipe_name(token: &str) -> Option<String> {
    (token.len() == 32 && token.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c)))
        .then(|| format!("{PREFIX}{token}"))
}

// ---------------------------------------------------------------------------
// Window side
// ---------------------------------------------------------------------------

/// The window's end: created first, waited on with overlapped I/O so that a
/// helper that never connects, or exits, never leaves the window hanging.
pub struct Server {
    pipe: Owned,
    event: Owned,
}

impl Server {
    /// Create the only instance of `name`, with access list `sddl`.
    pub fn create(name: &str, sddl: &str) -> Result<Server, String> {
        use windows_sys::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
        let s = wide(sddl);
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        // SAFETY: valid NUL-terminated string; sd is freed below.
        if unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                s.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(format!("pipe access list: error {}", last_error()));
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let n = wide(name);
        // SAFETY: valid name and attributes. One instance, local clients only.
        let pipe = unsafe { CreateNamedPipeW(n.as_ptr(), OPEN_MODE, PIPE_MODE, 1, 64 * 1024, 64 * 1024, 0, &sa) };
        let err = last_error();
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { windows_sys::Win32::Foundation::LocalFree(sd) };
        if pipe == INVALID_HANDLE_VALUE {
            return Err(format!("couldn't create the helper's pipe (error {err})"));
        }
        // SAFETY: manual-reset event, unnamed.
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(format!("couldn't create an event (error {})", last_error()));
        }
        Ok(Server { pipe: Owned(pipe), event: Owned(event) })
    }

    /// Wait (up to `timeout_ms`) for one client to connect, giving up early if
    /// `peer` (the helper's process handle) exits. Returns the client's
    /// process id as Windows reports it.
    pub fn accept(&self, peer: HANDLE, timeout_ms: u32) -> Result<u32, String> {
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event.0;
        // SAFETY: valid pipe and OVERLAPPED that outlives the operation (waited below).
        let ok = unsafe { ConnectNamedPipe(self.pipe.0, &mut ov) };
        if ok == 0 {
            match last_error() {
                ERROR_PIPE_CONNECTED => {}
                ERROR_IO_PENDING => self.wait(&mut ov, peer, timeout_ms).map(|_| ())?,
                e => return Err(format!("the helper couldn't connect (error {e})")),
            }
        }
        let mut pid = 0u32;
        // SAFETY: connected pipe.
        if unsafe { GetNamedPipeClientProcessId(self.pipe.0, &mut pid) } == 0 {
            return Err(format!("couldn't identify the helper (error {})", last_error()));
        }
        Ok(pid)
    }

    /// Wait for a pending operation on `ov`; cancel it if `peer` exits or the
    /// time runs out.
    fn wait(&self, ov: &mut OVERLAPPED, peer: HANDLE, timeout_ms: u32) -> Result<u32, String> {
        let handles = [self.event.0, peer];
        let count = if peer.is_null() { 1 } else { 2 };
        // SAFETY: valid handles.
        let w = unsafe { WaitForMultipleObjects(count, handles.as_ptr(), 0, timeout_ms) };
        if w != WAIT_OBJECT_0 {
            // SAFETY: cancel our own pending I/O, then wait for it to finish
            // so the OVERLAPPED is no longer in use.
            unsafe {
                CancelIoEx(self.pipe.0, ov);
                let mut n = 0u32;
                GetOverlappedResult(self.pipe.0, ov, &mut n, 1);
            }
            return Err(if w == WAIT_TIMEOUT {
                "the administrator helper didn't answer in time".into()
            } else {
                "the administrator helper stopped".into()
            });
        }
        let mut n = 0u32;
        // SAFETY: the operation completed.
        if unsafe { GetOverlappedResult(self.pipe.0, ov, &mut n, 0) } == 0 {
            return Err(io_error(last_error()));
        }
        Ok(n)
    }

    fn io(&self, write: bool, buf: &mut [u8], peer: HANDLE) -> Result<usize, String> {
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = self.event.0;
        let mut n = 0u32;
        // SAFETY: valid buffer and OVERLAPPED, both outliving the wait below.
        let ok = unsafe {
            if write {
                WriteFile(self.pipe.0, buf.as_ptr(), buf.len() as u32, &mut n, &mut ov)
            } else {
                ReadFile(self.pipe.0, buf.as_mut_ptr(), buf.len() as u32, &mut n, &mut ov)
            }
        };
        if ok != 0 {
            return Ok(n as usize);
        }
        match last_error() {
            ERROR_IO_PENDING => self.wait(&mut ov, peer, INFINITE).map(|n| n as usize),
            e => Err(io_error(e)),
        }
    }

    /// Send one message. Ends early if `peer` exits.
    pub fn send(&self, msg: &[u8], peer: HANDLE) -> Result<(), String> {
        let mut framed = frame(msg)?;
        let mut sent = 0;
        while sent < framed.len() {
            sent += self.io(true, &mut framed[sent..], peer)?;
        }
        Ok(())
    }

    /// Read one message. Ends early if `peer` exits.
    pub fn receive(&self, peer: HANDLE) -> Result<Vec<u8>, String> {
        read_message(|buf| self.io(false, buf, peer))
    }

    /// Raw bytes, unframed (tests send malformed frames).
    #[cfg(any(test, feature = "e2e-window"))]
    pub fn send_raw_for_test(&self, bytes: &[u8]) -> Result<(), String> {
        let mut b = bytes.to_vec();
        self.io(true, &mut b, std::ptr::null_mut()).map(drop)
    }

    #[cfg(test)]
    pub fn round_trip(&self, msg: &[u8], peer: HANDLE) -> Result<Vec<u8>, String> {
        self.send(msg, peer)?;
        self.receive(peer)
    }
}

// ---------------------------------------------------------------------------
// Helper side
// ---------------------------------------------------------------------------

/// The helper's end.
pub struct Client {
    pipe: Owned,
}

impl Client {
    /// Open the window's pipe. Identification-level impersonation only: the
    /// pipe's owner can learn who connected but never act as the helper.
    pub fn connect(name: &str) -> Result<Client, String> {
        let n = wide(name);
        // SAFETY: valid name; synchronous handle.
        let h = unsafe {
            CreateFileW(
                n.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h == INVALID_HANDLE_VALUE {
            return Err(format!("couldn't open the window's pipe (error {})", last_error()));
        }
        Ok(Client { pipe: Owned(h) })
    }

    /// The process id that created the pipe.
    pub fn server_pid(&self) -> Result<u32, String> {
        let mut pid = 0u32;
        // SAFETY: open pipe handle.
        if unsafe { GetNamedPipeServerProcessId(self.pipe.0, &mut pid) } == 0 {
            return Err(format!("couldn't identify the window (error {})", last_error()));
        }
        Ok(pid)
    }

    fn io(&self, write: bool, buf: &mut [u8]) -> Result<usize, String> {
        let mut n = 0u32;
        // SAFETY: valid buffer, synchronous handle.
        let ok = unsafe {
            if write {
                WriteFile(self.pipe.0, buf.as_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut())
            } else {
                ReadFile(self.pipe.0, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut())
            }
        };
        if ok == 0 {
            return Err(io_error(last_error()));
        }
        Ok(n as usize)
    }

    /// Next request, or None when the window closed the pipe.
    pub fn read(&self) -> Result<Option<Vec<u8>>, String> {
        match read_message(|buf| self.io(false, buf)) {
            Ok(m) => Ok(Some(m)),
            Err(e) if e == CLOSED => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn write(&self, msg: &[u8]) -> Result<(), String> {
        let mut framed = frame(msg)?;
        let mut sent = 0;
        while sent < framed.len() {
            sent += self.io(true, &mut framed[sent..])?;
        }
        // SAFETY: open handle; waits until the window has read it.
        unsafe { FlushFileBuffers(self.pipe.0) };
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Framing
// ---------------------------------------------------------------------------

const CLOSED: &str = "the other side closed the pipe";

fn io_error(e: u32) -> String {
    if e == ERROR_BROKEN_PIPE || e == 232 || e == 233 {
        CLOSED.into()
    } else {
        format!("pipe error {e}")
    }
}

fn frame(msg: &[u8]) -> Result<Vec<u8>, String> {
    if msg.len() > MAX_MESSAGE {
        return Err("message too large".into());
    }
    let mut v = Vec::with_capacity(4 + msg.len());
    v.extend_from_slice(&(msg.len() as u32).to_le_bytes());
    v.extend_from_slice(msg);
    Ok(v)
}

fn read_exact(read: &mut impl FnMut(&mut [u8]) -> Result<usize, String>, buf: &mut [u8]) -> Result<(), String> {
    let mut got = 0;
    while got < buf.len() {
        let n = read(&mut buf[got..])?;
        if n == 0 {
            return Err(CLOSED.into());
        }
        got += n;
    }
    Ok(())
}

/// Read one framed message; refuses anything over [`MAX_MESSAGE`] before
/// allocating it.
pub fn read_message(mut read: impl FnMut(&mut [u8]) -> Result<usize, String>) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    read_exact(&mut read, &mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if len > MAX_MESSAGE {
        return Err("message too large".into());
    }
    let mut msg = vec![0u8; len];
    read_exact(&mut read, &mut msg)?;
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_come_only_from_32_hex_digits() {
        let t = random_token().unwrap();
        assert_eq!(t.len(), 32);
        assert_ne!(t, random_token().unwrap());
        assert!(pipe_name(&t).unwrap().starts_with(PREFIX));
        for bad in [
            "",
            "..\\x",
            "ABCDEF0123456789abcdef0123456789",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdeg",
        ] {
            assert!(pipe_name(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn framing_refuses_oversized_messages_before_allocating() {
        let huge = ((MAX_MESSAGE + 1) as u32).to_le_bytes();
        let mut src = huge.to_vec();
        let mut pos = 0;
        let r = read_message(|buf| {
            let n = buf.len().min(src.len() - pos);
            buf[..n].copy_from_slice(&src[pos..pos + n]);
            pos += n;
            Ok(n)
        });
        assert_eq!(r.unwrap_err(), "message too large");
        assert!(frame(&vec![0; MAX_MESSAGE + 1]).is_err());
        src.clear();
    }

    fn user_only_sddl() -> String {
        format!("D:P(A;;GA;;;{})", crate::util::current_user_sid().unwrap())
    }

    #[test]
    fn round_trip_over_a_real_pipe_and_the_client_is_identified() {
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let server = Server::create(&name, &user_only_sddl()).unwrap();
        let n2 = name.clone();
        let t = std::thread::spawn(move || {
            let c = Client::connect(&n2).unwrap();
            assert_eq!(c.server_pid().unwrap(), std::process::id());
            let req = c.read().unwrap().unwrap();
            c.write(&[req.as_slice(), b" back"].concat()).unwrap();
            assert!(c.read().unwrap().is_none(), "closed by the window");
        });
        assert_eq!(server.accept(std::ptr::null_mut(), 5000).unwrap(), std::process::id());
        assert_eq!(server.round_trip(b"hello", std::ptr::null_mut()).unwrap(), b"hello back");
        drop(server);
        t.join().unwrap();
    }

    /// A second window pipe under the same name is refused. (This alone would
    /// pass without FILE_FLAG_FIRST_PIPE_INSTANCE, since the first allows
    /// one instance; see `a_name_squatted_with_room_for_more_instances_is_refused`.)
    #[test]
    fn a_second_instance_or_squatted_name_is_refused() {
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let _first = Server::create(&name, &user_only_sddl()).unwrap();
        assert!(Server::create(&name, &user_only_sddl()).is_err(), "one instance only");
    }

    /// Create a pipe instance directly (as a squatter would), returning the
    /// Windows error on failure.
    fn raw_create(name: &str, open_mode: u32, max_instances: u32) -> Result<Owned, u32> {
        let n = wide(name);
        // SAFETY: valid name; default security.
        let h = unsafe {
            CreateNamedPipeW(n.as_ptr(), open_mode, PIPE_MODE, max_instances, 4096, 4096, 0, std::ptr::null())
        };
        if h == INVALID_HANDLE_VALUE {
            Err(last_error())
        } else {
            Ok(Owned(h))
        }
    }

    /// Proves FILE_FLAG_FIRST_PIPE_INSTANCE (T-05e). Another program creates
    /// the name first, leaving room for more instances. Without the flag,
    /// `Server::create` would quietly become a second instance of the
    /// squatter's pipe (under the squatter's access list); the control below
    /// shows that it would (the same call minus the flag succeeds), so this
    /// test fails if the flag is removed from `OPEN_MODE`.
    #[test]
    fn a_name_squatted_with_room_for_more_instances_is_refused() {
        use windows_sys::Win32::System::Pipes::PIPE_UNLIMITED_INSTANCES;
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let _squatter = raw_create(&name, PIPE_ACCESS_DUPLEX, PIPE_UNLIMITED_INSTANCES).unwrap();
        let r = Server::create(&name, PIPE_SDDL);
        assert!(r.is_err(), "the window must refuse a name someone else created");
        let e = r.err().unwrap();
        assert!(e.contains("(error 5)"), "refused as the first-instance check does (access denied): {e}");
        let control = raw_create(&name, OPEN_MODE & !FILE_FLAG_FIRST_PIPE_INSTANCE, 1);
        assert!(
            control.is_ok(),
            "control: without the flag the name is shared (got error {:?}), so the flag is what refuses it",
            control.err()
        );
    }

    /// Proves the helper connects with SECURITY_SQOS_PRESENT |
    /// SECURITY_IDENTIFICATION (T-05c): the pipe's owner (the window, or
    /// whatever holds the pipe) gets an identification-level token at most,
    /// so it can't act as the elevated helper. Both ends are the same user
    /// here, so without those flags Windows would hand the server a full
    /// impersonation token (level 2) and this test would fail.
    #[test]
    fn the_window_can_only_identify_the_helper_never_impersonate_it() {
        use windows_sys::Win32::Security::{
            GetTokenInformation, RevertToSelf, SecurityIdentification, TokenImpersonationLevel, TOKEN_QUERY,
        };
        use windows_sys::Win32::System::Pipes::ImpersonateNamedPipeClient;
        use windows_sys::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let server = Server::create(&name, &user_only_sddl()).unwrap();
        let c = Client::connect(&name).unwrap();
        server.accept(std::ptr::null_mut(), 5000).unwrap();
        let t = std::thread::spawn(move || {
            let req = c.read().unwrap().unwrap();
            c.write(&req).unwrap();
            assert!(c.read().unwrap().is_none());
        });
        // Windows lets the server impersonate only after it has read from the pipe.
        assert_eq!(server.round_trip(b"x", std::ptr::null_mut()).unwrap(), b"x");
        let mut level = -1i32;
        // SAFETY: connected pipe; the thread's impersonation is reverted
        // before anything else runs on it; the token handle is closed by Owned.
        let r = unsafe {
            if ImpersonateNamedPipeClient(server.pipe.0) == 0 {
                Err(format!("impersonate: error {}", last_error()))
            } else {
                let mut tok: HANDLE = std::ptr::null_mut();
                let opened = OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, 1, &mut tok);
                let err = last_error();
                RevertToSelf();
                if opened == 0 {
                    Err(format!("open thread token: error {err}"))
                } else {
                    let tok = Owned(tok);
                    let mut len = 0u32;
                    let ok = GetTokenInformation(
                        tok.0,
                        TokenImpersonationLevel,
                        &mut level as *mut i32 as *mut core::ffi::c_void,
                        4,
                        &mut len,
                    );
                    if ok == 0 {
                        Err(format!("token information: error {}", last_error()))
                    } else {
                        Ok(())
                    }
                }
            }
        };
        drop(server);
        t.join().unwrap();
        r.unwrap();
        assert_eq!(level, SecurityIdentification, "identification only (1), got {level}");
    }

    /// Proves the "OW" (owner rights) ACE in [`PIPE_SDDL`] (T-05d). The
    /// unelevated user who created the pipe owns it, and an owner may
    /// otherwise always rewrite the access list (implied WRITE_DAC). A program
    /// running as that user opening the pipe for WRITE_DAC must be refused;
    /// the control (the same list without the OW ACE) shows the owner would
    /// get in, so the test fails if the ACE is removed. Elevated, the
    /// Administrators entry grants everything, so only an unelevated run
    /// proves it (Windows Sandbox runs it as a standard user).
    #[test]
    fn the_pipe_owner_cannot_rewrite_the_access_list() {
        const OW_ACE: &str = "(A;;RC;;;OW)";
        assert!(PIPE_SDDL.contains(OW_ACE), "owner-rights entry present");
        let open_for_write_dac = |name: &str| -> Result<Owned, u32> {
            use windows_sys::Win32::Storage::FileSystem::WRITE_DAC;
            let n = wide(name);
            // SAFETY: valid name.
            let h = unsafe {
                CreateFileW(
                    n.as_ptr(),
                    WRITE_DAC,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                    std::ptr::null_mut(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                Err(last_error())
            } else {
                Ok(Owned(h))
            }
        };
        // CreateFileW always adds SYNCHRONIZE and FILE_READ_ATTRIBUTES, which
        // an owner's implicit rights never include: without this test-only
        // entry on both pipes every open fails with 5 and proves nothing (the
        // first Sandbox run showed it). With it, the OW entry is the only
        // difference between the two lists.
        const OPEN_ACE: &str = "(A;;0x00100080;;;WD)";
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let _server = Server::create(&name, &format!("{PIPE_SDDL}{OPEN_ACE}")).unwrap();
        let r = open_for_write_dac(&name);
        let control_name = pipe_name(&random_token().unwrap()).unwrap();
        let _control = Server::create(&control_name, &format!("{}{OPEN_ACE}", PIPE_SDDL.replace(OW_ACE, ""))).unwrap();
        let c = open_for_write_dac(&control_name);
        if crate::util::is_admin() {
            println!("elevated: owner-rights check needs an unelevated run");
            return;
        }
        assert_eq!(r.as_ref().err(), Some(&5), "the owner is denied WRITE_DAC");
        assert!(c.is_ok(), "control: without the OW entry the owner gets WRITE_DAC (got error {:?})", c.err());
        println!("owner rights: WRITE_DAC denied");
    }

    // ---- framing (T-13) ----

    /// A reader over fixed bytes, `chunk` bytes at most per call (pipes may
    /// return less than asked), then end of stream (0).
    fn reader(bytes: Vec<u8>, chunk: usize) -> impl FnMut(&mut [u8]) -> Result<usize, String> {
        let mut pos = 0;
        move |buf| {
            let n = buf.len().min(bytes.len() - pos).min(chunk);
            buf[..n].copy_from_slice(&bytes[pos..pos + n]);
            pos += n;
            Ok(n)
        }
    }

    /// Length prefixes over the limit are refused, whatever their size, and a
    /// message of exactly the limit is accepted (the limit is the boundary).
    #[test]
    fn framing_refuses_every_oversized_length_prefix() {
        for len in [MAX_MESSAGE as u32 + 1, 0x8000_0000, u32::MAX] {
            let r = read_message(reader(len.to_le_bytes().to_vec(), usize::MAX));
            assert_eq!(r.unwrap_err(), "message too large", "{len}");
        }
        let exact = frame(&vec![7u8; MAX_MESSAGE]).unwrap();
        assert_eq!(read_message(reader(exact, 4096)).unwrap().len(), MAX_MESSAGE);
    }

    /// Proves `read_exact`: a frame cut short (prefix incomplete, or fewer
    /// bytes than the prefix says) is reported as a closed pipe and never
    /// delivered as a shorter message. Without the loop-until-full read, the
    /// truncated cases would return Ok with partial bytes.
    #[test]
    fn truncated_frames_are_never_delivered() {
        let mut full = frame(br#"{"v":1,"req":"RestoreDns"}"#).unwrap();
        for cut in [0, 1, 3, 4, 5, full.len() - 1] {
            for chunk in [1, 3, usize::MAX] {
                let r = read_message(reader(full[..cut].to_vec(), chunk));
                assert_eq!(r.unwrap_err(), CLOSED, "cut at {cut}, chunk {chunk}");
            }
        }
        // Whole, in any chunking: delivered exactly.
        for chunk in [1, 3, usize::MAX] {
            assert_eq!(read_message(reader(full.clone(), chunk)).unwrap(), &full[4..]);
        }
        // A prefix promising more than follows.
        full[..4].copy_from_slice(&1000u32.to_le_bytes());
        assert_eq!(read_message(reader(full, usize::MAX)).unwrap_err(), CLOSED);
    }

    /// Frames don't run into each other: two messages back to back are read
    /// as two, a zero-length message is empty, and a read error mid-frame is
    /// passed on rather than turned into a message.
    #[test]
    fn frames_are_read_one_at_a_time_and_errors_pass_through() {
        let mut both = frame(b"first").unwrap();
        both.extend(frame(b"").unwrap());
        both.extend(frame(b"third").unwrap());
        let mut r = reader(both, 2);
        assert_eq!(read_message(&mut r).unwrap(), b"first");
        assert_eq!(read_message(&mut r).unwrap(), b"");
        assert_eq!(read_message(&mut r).unwrap(), b"third");
        assert_eq!(read_message(&mut r).unwrap_err(), CLOSED);
        let mut calls = 0;
        let r = read_message(|buf: &mut [u8]| {
            calls += 1;
            if calls == 1 {
                buf[..4].copy_from_slice(&10u32.to_le_bytes());
                Ok(4)
            } else {
                Err("pipe error 6".into())
            }
        });
        assert_eq!(r.unwrap_err(), "pipe error 6");
    }

    /// Over a real pipe: the window sends part of a request and closes. The
    /// helper's read reports the pipe closed (its loop then exits) and never
    /// hands the partial request on.
    #[test]
    fn a_window_that_disconnects_mid_request_delivers_nothing() {
        let prefix = 100u32.to_le_bytes();
        let cuts: [Vec<u8>; 2] = [prefix[..2].to_vec(), [&prefix[..], b"{\"v\":1,\"req\""].concat()];
        for partial in &cuts {
            let name = pipe_name(&random_token().unwrap()).unwrap();
            let server = Server::create(&name, &user_only_sddl()).unwrap();
            let c = Client::connect(&name).unwrap();
            server.accept(std::ptr::null_mut(), 5000).unwrap();
            server.send_raw_for_test(partial).unwrap();
            drop(server);
            assert_eq!(c.read(), Ok(None), "{} bytes then closed", partial.len());
        }
    }

    /// Over a real pipe: the helper answers part of a reply and exits. The
    /// window's receive fails (it reports that the helper stopped) rather
    /// than returning a short reply. And a helper writing to a window that
    /// has gone gets an error (its loop then exits) rather than hanging.
    #[test]
    fn a_helper_that_disconnects_mid_reply_is_an_error_not_a_reply() {
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let server = Server::create(&name, &user_only_sddl()).unwrap();
        let c = Client::connect(&name).unwrap();
        server.accept(std::ptr::null_mut(), 5000).unwrap();
        let mut partial = [&50u32.to_le_bytes()[..], b"{\"result\""].concat();
        assert_eq!(c.io(true, &mut partial).unwrap(), partial.len());
        drop(c);
        assert_eq!(server.receive(std::ptr::null_mut()).unwrap_err(), CLOSED);

        let name = pipe_name(&random_token().unwrap()).unwrap();
        let server = Server::create(&name, &user_only_sddl()).unwrap();
        let c = Client::connect(&name).unwrap();
        server.accept(std::ptr::null_mut(), 5000).unwrap();
        drop(server);
        assert!(c.write(b"{}").is_err(), "writing to a closed window fails");
    }

    /// The production access list: an unelevated process (this test, on a
    /// normal PC) can't connect, not even as the pipe's owner. Elevated, it can.
    #[test]
    fn the_production_access_list_admits_only_elevated_processes() {
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let _server = Server::create(&name, PIPE_SDDL).unwrap();
        let r = Client::connect(&name);
        if crate::util::is_admin() {
            assert!(r.is_ok(), "elevated: allowed");
            println!("elevated: connected");
        } else {
            let e = r.err().unwrap();
            assert!(e.contains("(error 5)"), "unelevated: access denied, got {e}");
            println!("unelevated: {e}");
        }
    }

    #[test]
    fn a_helper_that_never_connects_or_exits_does_not_hang_the_window() {
        let name = pipe_name(&random_token().unwrap()).unwrap();
        let server = Server::create(&name, &user_only_sddl()).unwrap();
        let t = std::time::Instant::now();
        assert!(server.accept(std::ptr::null_mut(), 200).unwrap_err().contains("in time"));
        assert!(t.elapsed() < std::time::Duration::from_secs(3));
    }
}
