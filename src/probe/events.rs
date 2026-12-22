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

use windows_sys::Win32::System::EventLog::{
    EvtClose, EvtNext, EvtQuery, EvtQueryChannelPath, EvtQueryReverseDirection, EvtRender, EvtRenderEventXml,
    EVT_HANDLE,
};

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
            Some(u) => crate::civil::local_stamp(u),
            None => self.time.get(..10).unwrap_or(&self.time).to_string(),
        }
    }
}

pub const DAYS: u32 = 30;

const WHEA: &str = "Microsoft-Windows-WHEA-Logger";

/// The XPath filter for EvtQuery: everything but corrected hardware errors.
pub fn query() -> String {
    select(&[
        ("Microsoft-Windows-Kernel-Power", "41"),
        ("Microsoft-Windows-WER-SystemErrorReporting", "1001"),
        ("volmgr", "161"),
        (WHEA, "1 or EventID=18 or EventID=20 or EventID=46 or EventID=48 or EventID=49"),
        ("Display", "4101"),
        ("disk", "7 or EventID=51 or EventID=153"),
        ("stornvme", "11"),
        ("Ntfs", "55"),
        ("Microsoft-Windows-Ntfs", "55"),
    ])
}

/// Corrected processor and memory errors.
fn corrected_query() -> String {
    select(&[(WHEA, "19 or EventID=47")])
}

/// Corrected PCI Express errors.
fn pcie_query() -> String {
    select(&[(WHEA, "17")])
}

fn select(sel: &[(&str, &str)]) -> String {
    let ms = DAYS as u64 * 24 * 3600 * 1000;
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

/// Text from XML. `&amp;` goes last, so that an escaped `&lt;` (`&amp;lt;`)
/// isn't decoded twice.
pub(crate) fn unescape(s: &str) -> String {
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

/// How long one EvtNext call may take.
const NEXT_TIMEOUT_MS: u32 = 5000;

/// EvtNext returned nothing: is that the end of the results (259,
/// ERROR_NO_MORE_ITEMS)? Anything else (a timeout, a service error) means the
/// list is incomplete, and "no errors found" would be untrue.
fn at_end(e: &std::io::Error) -> bool {
    e.raw_os_error() == Some(259)
}

/// Most events read by each of the three queries.
pub const CAP: usize = 500;

/// Read the events. Newest first. Err when the log can't be queried or read
/// to the end. Corrected errors are read apart from the rest, and PCI Express
/// ones apart from the others: one device can log thousands, which would push
/// older crashes and repeating processor or memory errors past the limit.
pub fn read() -> Result<Vec<Event>, String> {
    let mut all = read_query(&query())?;
    all.extend(read_query(&corrected_query())?);
    all.extend(read_query(&pcie_query())?);
    all.sort_by_key(|e| std::cmp::Reverse(crate::history::unix_from_iso_utc(&e.time)));
    Ok(all)
}

fn read_query(query: &str) -> Result<Vec<Event>, String> {
    let h = open("System", query).map_err(|e| format!("Couldn't query the System event log (error {e})"))?;
    read_all(h, "System", CAP)
}

/// Start an XPath query on an event log, newest first. The handle goes to
/// [`read_all`], which closes it.
pub(super) fn open(channel: &str, query: &str) -> std::io::Result<EVT_HANDLE> {
    let (channel, query) = (crate::util::wide(channel), crate::util::wide(query));
    // SAFETY: valid NUL-terminated strings; session 0 = local.
    let h = unsafe { EvtQuery(0, channel.as_ptr(), query.as_ptr(), EvtQueryChannelPath | EvtQueryReverseDirection) };
    if h == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(h)
}

/// The first `cap` events of a query from [`open`]; closes `h`. Err when they
/// can't be read to the end. `channel` is for the message only.
pub(super) fn read_all(h: EVT_HANDLE, channel: &str, cap: usize) -> Result<Vec<Event>, String> {
    let mut out = Vec::new();
    let mut buf: Vec<u16> = vec![0; 16 * 1024];
    let render = |ev: EVT_HANDLE, buf: &mut Vec<u16>, used: &mut u32| {
        let mut count = 0u32;
        // SAFETY: buffer of buf.len() u16s; size passed in bytes.
        let r = unsafe {
            EvtRender(0, ev, EvtRenderEventXml, (buf.len() * 2) as u32, buf.as_mut_ptr() as *mut _, used, &mut count)
        };
        r != 0
    };
    'outer: loop {
        let mut events: [EVT_HANDLE; 32] = [0; 32];
        let mut got = 0u32;
        // SAFETY: valid query handle and array of 32 handles.
        if unsafe { EvtNext(h, 32, events.as_mut_ptr(), NEXT_TIMEOUT_MS, 0, &mut got) } == 0 {
            let e = std::io::Error::last_os_error();
            if at_end(&e) {
                break;
            }
            // SAFETY: handle from EvtQuery.
            unsafe { EvtClose(h) };
            return Err(format!("Couldn't read all of the {channel} event log ({e})"));
        }
        for (i, &ev) in events[..got as usize].iter().enumerate() {
            let mut used = 0u32;
            let mut ok = render(ev, &mut buf, &mut used);
            if !ok && (used as usize) / 2 > buf.len() && used < 4 * 1024 * 1024 {
                buf.resize(used as usize / 2 + 1, 0);
                ok = render(ev, &mut buf, &mut used);
            }
            if ok {
                let n = (used as usize / 2).min(buf.len());
                let xml = String::from_utf16_lossy(&buf[..n]);
                out.extend(parse(xml.trim_end_matches('\0')));
            }
            // SAFETY: handle from EvtNext.
            unsafe { EvtClose(ev) };
            if out.len() >= cap {
                for &rest in &events[i + 1..got as usize] {
                    // SAFETY: remaining handles from EvtNext, not yet closed.
                    unsafe { EvtClose(rest) };
                }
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
    fn only_the_end_of_the_results_counts_as_the_end() {
        assert!(at_end(&std::io::Error::from_raw_os_error(259)));
        assert!(!at_end(&std::io::Error::from_raw_os_error(1460)), "a timeout leaves the list incomplete");
        // Every WHEA event id is read by exactly one of the three queries, and
        // PCI Express errors (17) alone: a flood of them can't crowd out the rest.
        for id in [17, 18, 19, 20, 46, 47, 48, 49] {
            let n = [query(), corrected_query(), pcie_query()]
                .iter()
                .filter(|q| q.contains(&format!("EventID={id}")))
                .count();
            assert_eq!(n, 1, "{id}");
            assert_eq!(pcie_query().contains(&format!("EventID={id}")), id == 17, "{id}");
        }
    }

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
        let q = q + &corrected_query() + &pcie_query();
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
