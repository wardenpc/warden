//! When a capture started, from the name the capture tool gave its file.
//!
//! Neither PresentMon's nor CapFrameX's CSV has clock times in its rows (they
//! count from the capture's start or from the PC's boot), but both tools put
//! a local date and time in the default file name. Checked on a reference PC's
//! real files (2026-12-12):
//! - `PresentMon-2026-12-12T085948.csv`: 161.0 s long, last written 09:02:28.7,
//!   so the name is the capture's start (08:59:48 + 161 s = 09:02:29). Its
//!   times count from that start, so a game's run starts at the name time
//!   plus its first frame's time.
//! - `CapFrameX-GenshinImpact.exe-2026-12-12T085831.json.csv`: 120.1 s long,
//!   last written 08:58:31.3, so the name is when the capture was saved, at
//!   its end. The run starts at the name time minus its length.
//!
//! Guards: the name must follow the tool's pattern and match the file's
//! format (a renamed file gets no time), and the file can't have been last
//! written before the capture ended (a copy keeps its modified time; a later
//! export only moves it later). Anything else: no capture time, as before.

use super::model::SourceFormat;

/// A local date and time read from a file name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalStamp {
    pub year: u16,
    pub month: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
}

/// Slack for "last written before the capture ended" (rounding, clock steps).
const SLACK_S: f64 = 30.0;

/// The last `YYYY-MM-DDTHHMMSS` in a name.
pub fn stamp_in(name: &str) -> Option<LocalStamp> {
    let b = name.as_bytes();
    let digits = |s: &[u8]| -> Option<u16> {
        s.iter().try_fold(0u16, |acc, c| c.is_ascii_digit().then(|| acc * 10 + (c - b'0') as u16))
    };
    (0..b.len().saturating_sub(16)).rev().find_map(|i| {
        let s = &b[i..i + 17];
        if s[4] != b'-' || s[7] != b'-' || s[10] != b'T' {
            return None;
        }
        let st = LocalStamp {
            year: digits(&s[0..4])?,
            month: digits(&s[5..7])?,
            day: digits(&s[8..10])?,
            hour: digits(&s[11..13])?,
            minute: digits(&s[13..15])?,
            second: digits(&s[15..17])?,
        };
        let ok = (2000..=2200).contains(&st.year)
            && (1..=12).contains(&st.month)
            && (1..=31).contains(&st.day)
            && st.hour < 24
            && st.minute < 60
            && st.second < 60;
        ok.then_some(st)
    })
}

/// Pure: the run's start (Unix seconds, UTC).
/// - `first_t_s`: the run's first frame in the file's own time scale.
/// - `len_s`: the run's length.
/// - `modified`: the file's last-written time (UTC), if known.
/// - `to_utc`: converts a local time to UTC (Windows' rules for that date).
pub fn start(
    format: SourceFormat,
    file_name: &str,
    first_t_s: Option<f64>,
    len_s: f64,
    modified: Option<u64>,
    to_utc: impl Fn(LocalStamp) -> Option<u64>,
) -> Option<u64> {
    if !(len_s.is_finite() && len_s > 0.0) {
        return None;
    }
    let lower = file_name.to_ascii_lowercase();
    let (start, end) = match format {
        SourceFormat::PresentMon1 | SourceFormat::PresentMon2 if lower.starts_with("presentmon-") => {
            let t0 = to_utc(stamp_in(file_name)?)? as f64;
            // Times count from the capture's start; a game can start later.
            let off = first_t_s.filter(|o| o.is_finite() && (0.0..=86_400.0).contains(o))?;
            (t0 + off, t0 + off + len_s)
        }
        SourceFormat::CapFrameX if lower.starts_with("capframex-") => {
            let saved = to_utc(stamp_in(file_name)?)? as f64;
            (saved - len_s, saved)
        }
        _ => return None,
    };
    if let Some(m) = modified {
        if (m as f64) + SLACK_S < end {
            return None;
        }
    }
    (start >= 0.0).then(|| start.round() as u64)
}

/// Local time to UTC with Windows' time zone rules for that date (daylight
/// saving included). None if Windows can't convert it.
pub fn local_to_utc(s: LocalStamp) -> Option<u64> {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::Time::TzSpecificLocalTimeToSystemTime;
    let local = SYSTEMTIME {
        wYear: s.year,
        wMonth: s.month,
        wDayOfWeek: 0,
        wDay: s.day,
        wHour: s.hour,
        wMinute: s.minute,
        wSecond: s.second,
        wMilliseconds: 0,
    };
    // SAFETY: plain structs; a null zone means the current time zone.
    let utc = unsafe {
        let mut u: SYSTEMTIME = std::mem::zeroed();
        if TzSpecificLocalTimeToSystemTime(std::ptr::null(), &local, &mut u) == 0 {
            return None;
        }
        u
    };
    let days = days_from_civil(utc.wYear as i64, utc.wMonth as i64, utc.wDay as i64);
    let secs = days * 86_400 + utc.wHour as i64 * 3600 + utc.wMinute as i64 * 60 + utc.wSecond as i64;
    u64::try_from(secs).ok()
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// A file's last-written time (Unix seconds, UTC).
pub fn modified(path: &std::path::Path) -> Option<u64> {
    let t = std::fs::metadata(path).ok()?.modified().ok()?;
    t.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test zone: UTC−5 (a fixed zone, standard time).
    fn est(s: LocalStamp) -> Option<u64> {
        let days = days_from_civil(s.year as i64, s.month as i64, s.day as i64);
        Some((days * 86_400 + s.hour as i64 * 3600 + s.minute as i64 * 60 + s.second as i64 + 5 * 3600) as u64)
    }

    fn utc(h: u64, m: u64, s: u64) -> u64 {
        // 2026-12-12 00:00 UTC.
        days_from_civil(2026, 12, 12) as u64 * 86_400 + h * 3600 + m * 60 + s
    }

    #[test]
    fn reads_the_stamp() {
        let s = stamp_in("CapFrameX-GenshinImpact.exe\u{2026}2026-12-12T085831.json.csv").unwrap();
        assert_eq!((s.year, s.month, s.day, s.hour, s.minute, s.second), (2026, 12, 12, 8, 58, 31));
        assert!(stamp_in("PresentMon-2026-13-12T085948.csv").is_none(), "month 13");
        assert!(stamp_in("PresentMon-2026-12-12T0859.csv").is_none(), "too short");
        assert!(stamp_in("my run.csv").is_none());
        assert!(stamp_in("").is_none());
    }

    #[test]
    fn reference_real_files() {
        // PresentMon: start 08:59:48 local; Genshin's first frame at 2.9 ms; 161.0 s; written 09:02:28.7.
        let pm = start(
            SourceFormat::PresentMon2,
            "PresentMon-2026-12-12T085948.csv",
            Some(0.0029),
            161.04,
            Some(utc(14, 2, 28)),
            est,
        );
        assert_eq!(pm, Some(utc(13, 59, 48)));
        // CapFrameX: saved 08:58:31 local, 120.1 s long, written 08:58:31.
        let cx = start(
            SourceFormat::CapFrameX,
            "CapFrameX-GenshinImpact.exe-2026-12-12T085831.json.csv",
            Some(523_096.858),
            120.09,
            Some(utc(13, 58, 31)),
            est,
        );
        assert_eq!(cx, Some(utc(13, 56, 31)));
    }

    #[test]
    fn game_started_later_than_presentmon() {
        let s = start(SourceFormat::PresentMon2, "PresentMon-2026-12-12T085948.csv", Some(40.0), 60.0, None, est);
        assert_eq!(s, Some(utc(14, 0, 28)));
    }

    #[test]
    fn refuses_what_it_cannot_trust() {
        let f = "PresentMon-2026-12-12T085948.csv";
        // Written before the capture could have ended: the name isn't the start.
        assert!(start(SourceFormat::PresentMon2, f, Some(0.0), 161.0, Some(utc(13, 59, 50)), est).is_none());
        // A later copy or export is fine.
        assert!(start(SourceFormat::PresentMon2, f, Some(0.0), 161.0, Some(utc(20, 0, 0)), est).is_some());
        // Name and format must agree.
        assert!(start(SourceFormat::CapFrameX, f, Some(0.0), 161.0, None, est).is_none());
        assert!(
            start(SourceFormat::PresentMon2, "CapFrameX-x-2026-12-12T085831.csv", Some(0.0), 60.0, None, est).is_none()
        );
        // Renamed file, no first-frame time, odd lengths, failed conversion.
        assert!(start(SourceFormat::PresentMon2, "run 2026-12-12T085948.csv", Some(0.0), 60.0, None, est).is_none());
        assert!(start(SourceFormat::PresentMon2, f, None, 60.0, None, est).is_none());
        assert!(start(SourceFormat::PresentMon2, f, Some(-1.0), 60.0, None, est).is_none());
        assert!(start(SourceFormat::PresentMon2, f, Some(0.0), 0.0, None, est).is_none());
        assert!(start(SourceFormat::PresentMon2, f, Some(0.0), f64::NAN, None, est).is_none());
        assert!(start(SourceFormat::PresentMon2, f, Some(0.0), 60.0, None, |_| None).is_none());
    }

    #[test]
    fn converts_this_pcs_local_time() {
        // Whatever the zone, the result is within a day of the naive reading.
        let s = stamp_in("PresentMon-2026-12-12T085948.csv").unwrap();
        let naive = utc(8, 59, 48) as i64;
        let got = local_to_utc(s).unwrap() as i64;
        assert!((got - naive).abs() <= 14 * 3600, "{got} vs {naive}");
    }
}
