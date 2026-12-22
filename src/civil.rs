//! Calendar dates and local time, without a date crate.

use windows_sys::Win32::Foundation::SYSTEMTIME;
use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
use windows_sys::Win32::System::Time::SystemTimeToTzSpecificLocalTime;

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian (Howard
/// Hinnant's algorithm).
pub fn from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// (year, month, day) to days since 1970-01-01.
pub fn to_days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(m);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + i64::from(d) - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Days in a month (1 to 12) of the Gregorian calendar.
pub fn days_in_month(y: i64, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// A date and time as seconds since 1970, without any time zone.
pub fn seconds(st: &SYSTEMTIME) -> i64 {
    to_days(st.wYear.into(), st.wMonth.into(), st.wDay.into()) * 86_400
        + i64::from(st.wHour) * 3600
        + i64::from(st.wMinute) * 60
        + i64::from(st.wSecond)
}

/// "YYYY-MM-DD HH:MM" for Unix seconds shifted by `offset` seconds.
pub fn stamp(secs: u64, offset: i64) -> String {
    let t = secs as i64 + offset;
    let (y, mo, d) = from_days(t.div_euclid(86_400));
    let rem = t.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

/// "YYYY-MM-DD HH:MM" on this PC's clock at that time (summer time included).
pub fn local_stamp(secs: u64) -> String {
    stamp(secs, local_offset_at(secs as i64))
}

/// The time on this PC's clock.
pub fn local_now() -> SYSTEMTIME {
    // SAFETY: a plain struct the call fills.
    unsafe {
        let mut st = std::mem::zeroed();
        GetLocalTime(&mut st);
        st
    }
}

/// The local offset from UTC now, in seconds, rounded to 15 minutes (used for
/// older times too).
pub fn local_offset() -> i64 {
    // SAFETY: a plain struct the call fills.
    let utc = unsafe {
        let mut st = std::mem::zeroed();
        GetSystemTime(&mut st);
        st
    };
    ((seconds(&local_now()) - seconds(&utc)) as f64 / 900.0).round() as i64 * 900
}

/// The local offset from UTC at `unix` seconds, with Windows' daylight saving
/// rules for that date. Today's offset if Windows can't convert it.
pub fn local_offset_at(unix: i64) -> i64 {
    let (y, m, d) = from_days(unix.div_euclid(86_400));
    let s = unix.rem_euclid(86_400);
    let utc = SYSTEMTIME {
        wYear: y as u16,
        wMonth: m as u16,
        wDayOfWeek: 0,
        wDay: d as u16,
        wHour: (s / 3600) as u16,
        wMinute: (s % 3600 / 60) as u16,
        wSecond: (s % 60) as u16,
        wMilliseconds: 0,
    };
    // SAFETY: plain structs; a null zone means the current time zone.
    let local = unsafe {
        let mut st = std::mem::zeroed();
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut st) == 0 {
            return local_offset();
        }
        st
    };
    seconds(&local) - unix
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_convert_both_ways() {
        assert_eq!(from_days(0), (1970, 1, 1));
        assert_eq!(from_days(20_434), (2025, 12, 12));
        assert_eq!(from_days(-719_468), (0, 3, 1));
        // Every day of 1600 to 2400, in order.
        let (mut before, first, last) = ((1599, 12, 31), to_days(1600, 1, 1), to_days(2400, 12, 31));
        for n in first..=last {
            let (y, m, d) = from_days(n);
            assert_eq!(to_days(y, m, d), n);
            assert!((y, m, d) > before && (1..=12).contains(&m) && (1..=31).contains(&d));
            before = (y, m, d);
        }
        assert_eq!((before, last - first + 1), ((2400, 12, 31), 801 * 365 + 195));
        // The last day of each month is the day before the next one starts.
        for (y, m) in [1900, 2000, 2023, 2024].into_iter().flat_map(|y| (1..=11).map(move |m| (y, m))) {
            assert_eq!(to_days(y, m, days_in_month(y, m)) + 1, to_days(y, m + 1, 1), "{y}-{m}");
        }
    }

    #[test]
    fn stamps_use_the_offset() {
        assert_eq!(stamp(0, 0), "1970-01-01 00:00");
        assert_eq!(stamp(1_700_000_000, 0), "2023-11-14 22:13");
        assert_eq!(stamp(1_700_000_000, 3600), "2023-11-14 23:13");
        assert_eq!(stamp(1_700_000_000, 2 * 3600), "2023-11-15 00:13");
        assert_eq!(stamp(1_700_000_000, -23 * 3600), "2023-11-13 23:13");
        // Leap day.
        let leap = to_days(2024, 2, 29) as u64 * 86_400 + 12 * 3600 + 34 * 60;
        assert_eq!(stamp(leap, 0), "2024-02-29 12:34");
    }

    #[test]
    fn the_local_offset_is_sane() {
        let o = local_offset();
        assert!(o.abs() <= 14 * 3600 && o % 900 == 0, "{o}");
    }

    /// Each time uses the offset of its own date, not today's.
    #[test]
    fn local_times_use_the_offset_of_their_date() {
        for t in [1_736_942_400, 1_752_580_800] {
            // 15 January and 15 July 2025, 12:00 UTC.
            assert_eq!(local_stamp(t), stamp(t, local_offset_at(t as i64)));
        }
    }
}
