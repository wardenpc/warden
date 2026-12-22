//! HTTPS downloads for catalogue updates, through WinHTTP (no extra crates).
//!
//! Only plain GETs of fixed file names: no cookies, no credentials (Windows
//! sign-in is never offered to the server), no query strings, no referrer, no
//! compression, a minimal User-Agent ("Warden/<version>"). HTTPS only, TLS 1.2
//! or newer. Redirects are followed by Warden, not WinHTTP, and only within
//! the same scheme, host and port, so no request reaches another server. Every
//! response is capped in size and time. The one exception to HTTPS: a test
//! build pointed at a local server may use `http://127.0.0.1` (see `super::update::base_url`).

use std::time::{Duration, Instant};

use windows_sys::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH, WINHTTP_DISABLE_AUTHENTICATION,
    WINHTTP_DISABLE_COOKIES, WINHTTP_FLAG_REFRESH, WINHTTP_FLAG_SECURE, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2,
    WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_OPTION_DISABLE_FEATURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER, WINHTTP_OPTION_SECURE_PROTOCOLS,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};

/// Fetches one file. Implemented by WinHTTP here and by an in-memory map in
/// tests.
pub trait Transport {
    /// The body of a 200 response to a GET of `url`, at most `max` bytes.
    fn get(&self, url: &str, max: usize) -> Result<Vec<u8>, String>;
}

#[derive(Debug, PartialEq, Eq)]
pub struct Url {
    pub secure: bool,
    pub host: String,
    pub port: u16,
    pub path: String,
}

/// Checks and splits an address. Only `https://host[:port]/path`, or with
/// `allow_loopback_http` also `http://127.0.0.1[:port]/path`. No user names,
/// query strings, fragments, spaces or non-ASCII characters.
pub fn parse_url(url: &str, allow_loopback_http: bool) -> Result<Url, String> {
    let bad = || format!("{url:?} isn't an address Warden downloads from");
    if !url.is_ascii() || url.chars().any(|c| c.is_ascii_whitespace() || c.is_ascii_control()) {
        return Err(bad());
    }
    if url.contains(['?', '#', '@', '\\']) {
        return Err(bad());
    }
    let (secure, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://").filter(|_| allow_loopback_http) {
        (false, r)
    } else {
        return Err("only HTTPS addresses are used".into());
    };
    let slash = rest.find('/').ok_or_else(bad)?;
    let (authority, path) = rest.split_at(slash);
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.parse::<u16>().ok().filter(|&p| p != 0).ok_or_else(bad)?),
        None => (authority, if secure { 443 } else { 80 }),
    };
    if host.is_empty() || !host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') {
        return Err(bad());
    }
    if !secure && host != "127.0.0.1" {
        return Err("only HTTPS addresses are used".into());
    }
    Ok(Url { secure, host: host.to_ascii_lowercase(), port, path: path.to_string() })
}

struct H(*mut core::ffi::c_void);
impl Drop for H {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: a WinHTTP handle opened here, closed once.
            unsafe { WinHttpCloseHandle(self.0) };
        }
    }
}

/// Read right after the failed call.
fn last_error(what: &str) -> String {
    let code = std::io::Error::last_os_error();
    match code.raw_os_error().and_then(connection_problem) {
        Some(text) => text.into(),
        None => format!("{what} failed ({code})"),
    }
}

/// WinHTTP's own codes for the usual connection problems, which Windows has
/// no text for.
fn connection_problem(code: i32) -> Option<&'static str> {
    Some(match code {
        12007 => "the server couldn't be found; check your internet connection",
        12029 => "the server couldn't be reached; check your internet connection",
        12002 => "the server didn't answer in time",
        12030 => "the connection was cut off",
        12175 => "a secure connection couldn't be made",
        _ => return None,
    })
}

fn set_u32(h: &H, option: u32, value: u32) -> bool {
    // SAFETY: the option takes a DWORD; the pointer and size describe it.
    unsafe { WinHttpSetOption(h.0, option, (&value as *const u32).cast(), 4) != 0 }
}

pub struct WinHttp {
    user_agent: String,
    allow_loopback_http: bool,
    /// The most a whole download may take.
    deadline: Duration,
}

impl WinHttp {
    pub fn new(allow_loopback_http: bool) -> WinHttp {
        WinHttp {
            user_agent: format!("Warden/{}", env!("CARGO_PKG_VERSION")),
            allow_loopback_http,
            deadline: Duration::from_secs(60),
        }
    }
}

enum Fetched {
    Body(Vec<u8>),
    /// A redirect, with its Location header.
    Redirect(String),
}

/// Where a redirect from `from` to `location` leads, if Warden may follow
/// it: the same scheme, host and port only, so no request ever goes to a
/// server other than the catalogue's.
fn follow(from: &Url, location: &str, allow_loopback_http: bool) -> Result<Url, String> {
    let absolute = if location.starts_with('/') {
        let scheme = if from.secure { "https" } else { "http" };
        format!("{scheme}://{}:{}{location}", from.host, from.port)
    } else {
        location.to_string()
    };
    let to = parse_url(&absolute, allow_loopback_http)
        .map_err(|_| "the server redirected to an address Warden doesn't use".to_string())?;
    if from.secure && !to.secure {
        return Err("the server redirected from HTTPS to HTTP".into());
    }
    if to.host != from.host || to.port != from.port || to.secure != from.secure {
        return Err("the server redirected to another host".into());
    }
    Ok(to)
}

impl Transport for WinHttp {
    fn get(&self, url: &str, max: usize) -> Result<Vec<u8>, String> {
        let mut u = parse_url(url, self.allow_loopback_http)?;
        let started = Instant::now();
        let ua = crate::util::wide(&self.user_agent);
        // SAFETY: valid NUL-terminated strings; the handle is closed by `H`.
        let session = unsafe {
            H(WinHttpOpen(ua.as_ptr(), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, std::ptr::null(), std::ptr::null(), 0))
        };
        if session.0.is_null() {
            return Err(last_error("WinHttpOpen"));
        }
        // SAFETY: a live session handle.
        unsafe { WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 15_000) };
        let tls = WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2 | WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_3;
        if !set_u32(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, tls)
            && !set_u32(&session, WINHTTP_OPTION_SECURE_PROTOCOLS, WINHTTP_FLAG_SECURE_PROTOCOL_TLS1_2)
        {
            return Err(last_error("Choosing TLS 1.2"));
        }
        // Redirects are followed here, not by WinHTTP, so each is checked
        // before any request is sent to where it points.
        if !set_u32(&session, WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER) {
            return Err(last_error("Setting the redirect policy"));
        }
        for _ in 0..=MAX_REDIRECTS {
            match self.fetch(&session, &u, started, max)? {
                Fetched::Body(b) => return Ok(b),
                Fetched::Redirect(location) => u = follow(&u, &location, self.allow_loopback_http)?,
            }
        }
        Err("the server redirected too many times".into())
    }
}

const MAX_REDIRECTS: usize = 3;

impl WinHttp {
    fn fetch(&self, session: &H, u: &Url, started: Instant, max: usize) -> Result<Fetched, String> {
        // SAFETY: every call gets live handles and NUL-terminated strings that
        // outlive it; handles are closed by `H` in reverse order of opening.
        unsafe {
            let host = crate::util::wide(&u.host);
            let connect = H(WinHttpConnect(session.0, host.as_ptr(), u.port, 0));
            if connect.0.is_null() {
                return Err(last_error("WinHttpConnect"));
            }
            let verb = crate::util::wide("GET");
            let path = crate::util::wide(&u.path);
            let flags = WINHTTP_FLAG_REFRESH | if u.secure { WINHTTP_FLAG_SECURE } else { 0 };
            let req = H(WinHttpOpenRequest(
                connect.0,
                verb.as_ptr(),
                path.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                flags,
            ));
            if req.0.is_null() {
                return Err(last_error("WinHttpOpenRequest"));
            }
            // No cookies and no automatic sign-in: the server learns nothing
            // about the user or the PC beyond the request itself.
            if !set_u32(&req, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_AUTHENTICATION)
            {
                return Err(last_error("Turning off cookies"));
            }
            set_u32(&req, WINHTTP_OPTION_AUTOLOGON_POLICY, WINHTTP_AUTOLOGON_SECURITY_LEVEL_HIGH);
            if WinHttpSendRequest(req.0, std::ptr::null(), 0, std::ptr::null(), 0, 0, 0) == 0 {
                return Err(last_error("Sending the request"));
            }
            if WinHttpReceiveResponse(req.0, std::ptr::null_mut()) == 0 {
                return Err(last_error("Receiving the response"));
            }
            let number = |level: u32| -> Option<u32> {
                let mut v = 0u32;
                let mut size = 4u32;
                let ok = WinHttpQueryHeaders(
                    req.0,
                    level | WINHTTP_QUERY_FLAG_NUMBER,
                    std::ptr::null(),
                    (&mut v as *mut u32).cast(),
                    &mut size,
                    std::ptr::null_mut(),
                );
                (ok != 0).then_some(v)
            };
            match number(WINHTTP_QUERY_STATUS_CODE) {
                Some(200) => {}
                Some(301 | 302 | 303 | 307 | 308) => {
                    let mut buf = vec![0u16; 2048];
                    let mut size = (buf.len() * 2) as u32;
                    let ok = WinHttpQueryHeaders(
                        req.0,
                        WINHTTP_QUERY_LOCATION,
                        std::ptr::null(),
                        buf.as_mut_ptr().cast(),
                        &mut size,
                        std::ptr::null_mut(),
                    );
                    if ok == 0 {
                        return Err("the server redirected without an address".into());
                    }
                    // The length excludes the terminating NUL (documented); trimmed anyway.
                    let n = (size as usize / 2).min(buf.len());
                    let end = buf[..n].iter().position(|&c| c == 0).unwrap_or(n);
                    return Ok(Fetched::Redirect(String::from_utf16_lossy(&buf[..end])));
                }
                Some(code) => return Err(format!("the server answered {code}")),
                None => return Err(last_error("Reading the status")),
            }
            if number(WINHTTP_QUERY_CONTENT_LENGTH).is_some_and(|n| n as usize > max) {
                return Err("the file is larger than expected".into());
            }
            let mut body = Vec::new();
            let mut chunk = vec![0u8; 16 * 1024];
            loop {
                if started.elapsed() > self.deadline {
                    return Err("the download took too long".into());
                }
                let mut read = 0u32;
                if WinHttpReadData(req.0, chunk.as_mut_ptr().cast(), chunk.len() as u32, &mut read) == 0 {
                    return Err(last_error("Reading the response"));
                }
                if read == 0 {
                    break;
                }
                if body.len() + read as usize > max {
                    return Err("the file is larger than expected".into());
                }
                body.extend_from_slice(&chunk[..read as usize]);
            }
            Ok(Fetched::Body(body))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    #[test]
    fn only_https_addresses_without_extras_are_accepted() {
        let u = parse_url("https://example.org/warden/catalogue/index.json", false).unwrap();
        assert_eq!(
            u,
            Url { secure: true, host: "example.org".into(), port: 443, path: "/warden/catalogue/index.json".into() }
        );
        assert_eq!(parse_url("https://example.org:8443/a", false).unwrap().port, 8443);
        for bad in [
            "http://example.org/index.json",
            "ftp://example.org/index.json",
            "https://example.org",
            "https://example.org/index.json?board=PRO",
            "https://example.org/index.json#x",
            "https://user@example.org/index.json",
            "https://example.org:0/a",
            "https://example.org:99999/a",
            "https://exa mple.org/a",
            "https://exämple.org/a",
            "https:///a",
            "HTTPS://example.org/a",
        ] {
            assert!(parse_url(bad, false).is_err(), "{bad}");
        }
        // Test builds only: plain HTTP to this PC.
        assert!(parse_url("http://127.0.0.1:8080/index.json", true).is_ok());
        assert!(parse_url("http://127.0.0.1:8080/index.json", false).is_err());
        assert!(parse_url("http://localhost:8080/index.json", true).is_err());
        assert!(parse_url("http://10.0.0.1/index.json", true).is_err());
    }

    /// A one-shot HTTP server on 127.0.0.1 answering each connection with
    /// the next response; sends back what each request looked like.
    fn serve(responses: Vec<Vec<u8>>) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            for resp in responses {
                let Ok((mut s, _)) = listener.accept() else { return };
                let mut req = Vec::new();
                let mut buf = [0u8; 4096];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let _ = tx.send(String::from_utf8_lossy(&req).into_owned());
                let _ = s.write_all(&resp);
            }
        });
        (port, rx)
    }

    fn response(status: &str, body: &[u8]) -> Vec<u8> {
        let mut r =
            format!("HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).into_bytes();
        r.extend_from_slice(body);
        r
    }

    #[test]
    fn downloads_over_winhttp_send_nothing_extra_and_respect_the_caps() {
        let (port, rx) = serve(vec![
            response("200 OK", b"{\"ok\":true}"),
            response("404 Not Found", b"nope"),
            response("200 OK", &[b'x'; 100]),
            // A server that sends more than it declares.
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n0123456789012345678901234567890123456789".to_vec(),
        ]);
        let t = WinHttp::new(true);
        let base = format!("http://127.0.0.1:{port}");
        assert_eq!(t.get(&format!("{base}/index.json"), 1024).unwrap(), b"{\"ok\":true}");
        let req = rx.recv().unwrap();
        let lower = req.to_ascii_lowercase();
        assert!(req.starts_with("GET /index.json HTTP/1.1\r\n"), "{req}");
        assert!(lower.contains(&format!("user-agent: warden/{}\r\n", env!("CARGO_PKG_VERSION"))), "{req}");
        for header in ["cookie:", "referer:", "authorization:", "accept-encoding:"] {
            assert!(!lower.contains(header), "{header} in {req}");
        }
        assert!(t.get(&format!("{base}/missing.json"), 1024).unwrap_err().contains("404"));
        assert!(t.get(&format!("{base}/big.json"), 50).unwrap_err().contains("larger"), "declared too large");
        assert!(t.get(&format!("{base}/drip.json"), 20).unwrap_err().contains("larger"), "sent too much");
        // A release build's transport never uses plain HTTP, not even locally.
        assert!(WinHttp::new(false).get(&format!("{base}/index.json"), 1024).is_err());
    }

    #[test]
    fn redirects_stay_on_the_catalogue_host() {
        let https = parse_url("https://cat.example/w/index.json", false).unwrap();
        assert_eq!(follow(&https, "/w2/index.json", false).unwrap().path, "/w2/index.json");
        assert!(follow(&https, "https://cat.example/x.json", false).is_ok());
        for bad in [
            "https://other.example/w/index.json",
            "https://cat.example:8443/w/index.json",
            "http://cat.example/w/index.json",
            "/w/index.json?id=1",
            "index.json",
        ] {
            assert!(follow(&https, bad, false).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_redirect_to_another_server_is_never_requested() {
        let (other, other_rx) = serve(vec![response("200 OK", b"elsewhere")]);
        let (port, rx) = serve(vec![
            b"HTTP/1.1 302 Found\r\nLocation: /moved/index.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
            response("200 OK", b"moved"),
            format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{other}/index.json\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .into_bytes(),
        ]);
        let t = WinHttp::new(true);
        let base = format!("http://127.0.0.1:{port}");
        assert_eq!(t.get(&format!("{base}/index.json"), 1024).unwrap(), b"moved", "same host: followed");
        assert_eq!(rx.recv().unwrap().lines().next(), Some("GET /index.json HTTP/1.1"));
        assert_eq!(rx.recv().unwrap().lines().next(), Some("GET /moved/index.json HTTP/1.1"));
        assert!(t.get(&format!("{base}/index.json"), 1024).unwrap_err().contains("another host"));
        assert!(other_rx.recv_timeout(Duration::from_millis(500)).is_err(), "the other server got no request");
    }
}
