//! System event log history (v0.6, phase 3).
//!
//! Reads a fixed set of System log events from the last 30 days through the
//! documented Windows Event Log API (wevtapi: EvtQuery, EvtNext, EvtRender).
//! The System log is readable without admin. Nothing is written or cleared,
//! and only these providers and ids are queried:
//!
//! - Kernel-Power 41: the PC restarted without shutting down cleanly.
//! - WER-SystemErrorReporting 1001: a stop error (blue screen) was recorded.
//! - volmgr 161: the crash dump couldn't be written.
//! - WHEA-Logger 1, 17, 18, 19, 20, 46, 47, 48, 49: hardware errors reported
//!   by the processor, PCI Express or memory (fatal: 1, 18, 20, 46, 48;
//!   corrected: 17, 19, 47, 49, as the provider's own event templates say).
//!
//! Windows Error Reporting's LiveKernelEvent reports live in the Application
//! log and are never read: most PCs log many of them without any crash.
//! - Display 4101: the display driver stopped responding and recovered.
//! - disk 7, 51, 153, stornvme 11, Ntfs 55: storage errors.

/// One event: provider, id, time (ISO 8601, UTC) and its named data fields.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Event {
    pub provider: String,
    pub id: u32,
    pub time: String,
    pub data: Vec<(String, String)>,
}

impl Event {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.data.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// Local date and time ("2026-12-03 22:15"), or the raw UTC date if the time can't be read.
    pub fn date(&self) -> String {
        match crate::history::unix_from_iso_utc(&self.time) {
            Some(u) => crate::history::format_local_unix(u),
            None => self.time.get(..10).unwrap_or(&self.time).to_string(),
        }
    }
}

pub const DAYS: u32 = 30;

/// The XPath filter for EvtQuery.
pub fn query() -> String {
    let ms = DAYS as u64 * 24 * 3600 * 1000;
    let sel = [
        ("Microsoft-Windows-Kernel-Power", "41"),
        ("Microsoft-Windows-WER-SystemErrorReporting", "1001"),
        ("volmgr", "161"),
        (
            "Microsoft-Windows-WHEA-Logger",
            "1 or EventID=17 or EventID=18 or EventID=19 or EventID=20 or EventID=46 or EventID=47 or EventID=48 \
             or EventID=49",
        ),
        ("Display", "4101"),
        ("disk", "7 or EventID=51 or EventID=153"),
        ("stornvme", "11"),
        ("Ntfs", "55"),
        ("Microsoft-Windows-Ntfs", "55"),
    ];
    let parts: Vec<String> =
        sel.iter().map(|(p, ids)| format!("(Provider[@Name='{p}'] and (EventID={ids}))")).collect();
    format!("*[System[({}) and TimeCreated[timediff(@SystemTime) <= {ms}]]]", parts.join(" or "))
}

/// Value of an XML attribute inside `tag` ("<Provider Name='x'").
fn attr<'a>(xml: &'a str, tag: &str, name: &str) -> Option<&'a str> {
    let start = xml.find(&format!("<{tag} "))?;
    let rest = &xml[start..];
    let end = rest.find('>')?;
    let el = &rest[..end];
    let key = format!("{name}=");
    let i = el.find(&key)? + key.len();
    let q = el[i..].chars().next()?;
    let v = &el[i + 1..];
    Some(&v[..v.find(q)?])
}

fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// Parse the event XML that EvtRender produces.
pub fn parse(xml: &str) -> Option<Event> {
    let provider = attr(xml, "Provider", "Name")?.to_string();
    let id = {
        let i = xml.find("<EventID")?;
        let rest = &xml[i..];
        let s = rest.find('>')? + 1;
        let e = rest[s..].find('<')?;
        rest[s..s + e].trim().parse().ok()?
    };
    let time = attr(xml, "TimeCreated", "SystemTime").unwrap_or("").to_string();
    let mut data = Vec::new();
    let mut rest = xml;
    // Unnamed <Data> elements (classic providers) are kept by position: "#0", "#1", …
    let mut unnamed = 0usize;
    while let Some(i) = rest.find("<Data") {
        rest = &rest[i + 5..];
        let close = rest.find('>').unwrap_or(rest.len());
        let head = &rest[..close];
        let name = attr(&format!("<Data {head}>"), "Data", "Name").map(str::to_string).or_else(|| {
            unnamed += 1;
            Some(format!("#{}", unnamed - 1))
        });
        if head.ends_with('/') {
            if let Some(n) = name {
                data.push((n, String::new()));
            }
            continue;
        }
        let body_start = close + 1;
        let Some(end) = rest.get(body_start..).and_then(|b| b.find("</Data>")) else { break };
        if let Some(n) = name {
            data.push((n, unescape(&rest[body_start..body_start + end])));
        }
        rest = &rest[body_start + end..];
    }
    Some(Event { provider, id, time, data })
}

/// Read the events. Newest first. Err when the log can't be queried.
pub fn read() -> Result<Vec<Event>, String> {
    use windows_sys::Win32::System::EventLog::{
        EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml,
        EVT_HANDLE,
    };
    let channel: Vec<u16> = "System".encode_utf16().chain([0]).collect();
    let q: Vec<u16> = query().encode_utf16().chain([0]).collect();
    // SAFETY: valid NUL-terminated strings; session 0 = local.
    let h = unsafe { EvtQuery(0, channel.as_ptr(), q.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection) };
    if h == 0 {
        return Err(format!("Couldn't query the System event log (error {})", std::io::Error::last_os_error()));
    }
    let mut out = Vec::new();
    let mut buf: Vec<u16> = vec![0; 16 * 1024];
    'outer: loop {
        let mut events: [EVT_HANDLE; 32] = [0; 32];
        let mut got = 0u32;
        // SAFETY: valid query handle and array of 32 handles.
        if unsafe { EvtNext(h, 32, events.as_mut_ptr(), 2000, 0, &mut got) } == 0 {
            break;
        }
        for &ev in &events[..got as usize] {
            let mut used = 0u32;
            let mut count = 0u32;
            // SAFETY: buffer of buf.len() u16s; size passed in bytes.
            let mut ok = unsafe {
                EvtRender(
                    0,
                    ev,
                    EvtRenderEventXml,
                    (buf.len() * 2) as u32,
                    buf.as_mut_ptr() as *mut _,
                    &mut used,
                    &mut count,
                )
            } != 0;
            if !ok && (used as usize) / 2 > buf.len() && used < 4 * 1024 * 1024 {
                buf.resize(used as usize / 2 + 1, 0);
                // SAFETY: as above, with the larger buffer.
                ok = unsafe {
                    EvtRender(
                        0,
                        ev,
                        EvtRenderEventXml,
                        (buf.len() * 2) as u32,
                        buf.as_mut_ptr() as *mut _,
                        &mut used,
                        &mut count,
                    )
                } != 0;
            }
            if ok {
                let n = (used as usize / 2).min(buf.len());
                let xml = String::from_utf16_lossy(&buf[..n]);
                out.extend(parse(xml.trim_end_matches('\0')));
            }
            // SAFETY: handle from EvtNext.
            unsafe { EvtClose(ev) };
            if out.len() >= 500 {
                break 'outer;
            }
        }
    }
    // SAFETY: handle from EvtQuery.
    unsafe { EvtClose(h) };
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const KP41: &str = "<Event xmlns='http://schemas.microsoft.com/win/2004/08/events/event'><System>\
        <Provider Name='Microsoft-Windows-Kernel-Power' Guid='{331c3b3a-2005-44c2-ac5e-77220c37d6b4}'/>\
        <EventID>41</EventID><Version>9</Version><Level>1</Level>\
        <TimeCreated SystemTime='2026-12-03T22:15:18.5141604Z'/></System><EventData>\
        <Data Name='BugcheckCode'>26</Data><Data Name='BugcheckParameter1'>0x41792</Data>\
        <Data Name='SleepInProgress'>0</Data><Data Name='PowerButtonTimestamp'>0</Data>\
        <Data Name='CsEntryScenarioInstanceId'/><Data Name='LongPowerButtonPressDetected'>false</Data>\
        </EventData></Event>";

    #[test]
    fn parses_event_xml() {
        let e = parse(KP41).unwrap();
        assert_eq!(e.provider, "Microsoft-Windows-Kernel-Power");
        assert_eq!(e.id, 41);
        assert!(e.date().starts_with("2026-12-0"), "local date: {}", e.date());
        assert_eq!(crate::history::unix_from_iso_utc(&e.time), Some(1_796_336_118));
        assert_eq!(e.field("BugcheckCode"), Some("26"));
        assert_eq!(e.field("CsEntryScenarioInstanceId"), Some(""));
        assert_eq!(e.field("LongPowerButtonPressDetected"), Some("false"));
        assert!(parse("<Event/>").is_none());
    }

    #[test]
    fn query_names_only_the_listed_events() {
        let q = query();
        assert!(q.contains("Provider[@Name='Microsoft-Windows-Kernel-Power'] and (EventID=41)"));
        assert!(q.contains("timediff(@SystemTime) <= 2592000000"));
        for id in [1, 17, 18, 19, 20, 46, 47, 48, 49] {
            assert!(q.contains(&format!("EventID={id})")) || q.contains(&format!("EventID={id} ")), "WHEA {id}");
        }
        assert!(!q.contains("LiveKernelEvent") && !q.contains("Application"));
    }

    #[test]
    fn reads_this_pc() {
        let ev = read().expect("System log");
        for e in &ev {
            println!("{} {} {} {:?}", e.date(), e.provider, e.id, e.field("BugcheckCode"));
        }
    }
}
