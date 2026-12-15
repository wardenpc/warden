//! Page file configuration and commit use (v0.6, phase 4). Read-only.
//!
//! The configuration is the `PagingFiles` value Windows' own Virtual Memory
//! dialog writes (REG_MULTI_SZ): `?:\pagefile.sys` means "automatically
//! manage for all drives" (Windows' default), `C:\pagefile.sys 0 0` a
//! system-managed size on C:, `C:\pagefile.sys 4096 8192` a custom size in
//! MB, and no entries no page file at all. Commit figures come from
//! `GetPerformanceInfo` (system totals since the last restart).

pub const MM_KEY: &str = r"SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management";
pub const VALUE: &str = "PagingFiles";

#[derive(Clone, Debug, PartialEq)]
pub enum Size {
    /// `?:` - Windows picks drives and sizes.
    Automatic,
    /// Windows sizes it on this drive.
    SystemManaged,
    Custom {
        min_mb: u64,
        max_mb: u64,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// "C:", or "?:" for automatic.
    pub drive: String,
    pub size: Size,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pagefile {
    pub entries: Vec<Entry>,
    /// Commit limit (RAM plus page files), bytes.
    pub commit_limit: u64,
    /// Highest commit since the last restart, bytes.
    pub commit_peak: u64,
    pub commit_now: u64,
}

/// Pure: entries from the `PagingFiles` strings.
pub fn parse(raw: &[String]) -> Vec<Entry> {
    raw.iter()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let path = parts.next()?;
            let drive = path.get(..2)?.to_ascii_uppercase();
            if !drive.ends_with(':') {
                return None;
            }
            if drive == "?:" {
                return Some(Entry { drive, size: Size::Automatic });
            }
            let min = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let max = parts.next().and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let size =
                if min == 0 && max == 0 { Size::SystemManaged } else { Size::Custom { min_mb: min, max_mb: max } };
            Some(Entry { drive, size })
        })
        .collect()
}

/// Pure: is `line` a `PagingFiles` entry of the shape Windows writes
/// (`?:\pagefile.sys`, `C:\pagefile.sys`, optionally followed by two sizes in
/// MB)? Empty strings, which REG_MULTI_SZ can carry, are accepted.
pub fn well_formed(line: &str) -> bool {
    let mut parts = line.split_whitespace();
    let Some(path) = parts.next() else {
        return true;
    };
    let b = path.as_bytes();
    let drive_ok = b.len() > 3 && (b[0].is_ascii_alphabetic() || b[0] == b'?') && &b[1..3] == br":\";
    let file_ok = path.to_ascii_lowercase().ends_with(r"\pagefile.sys")
        && !path.contains("..")
        && path.chars().all(|c| c.is_ascii_graphic());
    let sizes: Vec<&str> = parts.collect();
    let sizes_ok = (sizes.is_empty() || sizes.len() == 2) && sizes.iter().all(|v| v.parse::<u64>().is_ok());
    drive_ok && file_ok && sizes_ok
}

impl Pagefile {
    /// Windows sizes at least one page file itself.
    pub fn managed(&self) -> bool {
        self.entries.iter().any(|e| matches!(e.size, Size::Automatic | Size::SystemManaged))
    }
    pub fn disabled(&self) -> bool {
        self.entries.is_empty()
    }
    /// Peak commit as a share of the limit, 0 to 1.
    pub fn peak_share(&self) -> f64 {
        if self.commit_limit == 0 {
            0.0
        } else {
            self.commit_peak as f64 / self.commit_limit as f64
        }
    }
    /// Total custom maximum, MB (custom entries only).
    pub fn custom_max_mb(&self) -> u64 {
        self.entries
            .iter()
            .map(|e| match e.size {
                Size::Custom { max_mb, .. } => max_mb,
                _ => 0,
            })
            .sum()
    }
}

/// Peak commit at or above this share of the limit counts as near it.
pub const NEAR_LIMIT: f64 = 0.85;

/// The raw `PagingFiles` strings (None: the value doesn't exist).
pub fn read_raw() -> Result<Option<Vec<String>>, String> {
    let Some(k) = crate::backup::open_read("HKLM", MM_KEY)? else { return Ok(None) };
    match k.get_value::<Vec<String>, _>(VALUE) {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{VALUE}: {e}")),
    }
}

/// Commit limit, peak and current commit, bytes.
pub fn commit() -> Option<(u64, u64, u64)> {
    use windows_sys::Win32::System::ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION};
    let mut p: PERFORMANCE_INFORMATION = unsafe { std::mem::zeroed() };
    p.cb = std::mem::size_of::<PERFORMANCE_INFORMATION>() as u32;
    // SAFETY: valid struct with its size set.
    let ok = unsafe { GetPerformanceInfo(&mut p, p.cb) } != 0;
    let page = p.PageSize as u64;
    ok.then(|| (p.CommitLimit as u64 * page, p.CommitPeak as u64 * page, p.CommitTotal as u64 * page))
}

pub fn read() -> Result<Pagefile, String> {
    let raw = read_raw()?.unwrap_or_default();
    let (commit_limit, commit_peak, commit_now) = commit().ok_or("Windows didn't report memory commit")?;
    Ok(Pagefile { entries: parse(&raw), commit_limit, commit_peak, commit_now })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_every_form_the_dialog_writes() {
        assert_eq!(parse(&s(&[r"?:\pagefile.sys"])), vec![Entry { drive: "?:".into(), size: Size::Automatic }]);
        assert_eq!(parse(&s(&[r"c:\pagefile.sys 0 0"]))[0], Entry { drive: "C:".into(), size: Size::SystemManaged });
        assert_eq!(parse(&s(&[r"C:\pagefile.sys"]))[0].size, Size::SystemManaged);
        assert_eq!(parse(&s(&[r"D:\pagefile.sys 4096 8192"]))[0].size, Size::Custom { min_mb: 4096, max_mb: 8192 });
        assert!(parse(&s(&[""])).is_empty(), "an empty string is no page file");
        assert!(parse(&[]).is_empty());
        let p = Pagefile {
            entries: parse(&s(&[r"C:\pagefile.sys 1024 2048", r"D:\pagefile.sys 0 4096"])),
            ..Default::default()
        };
        assert!(!p.managed());
        assert_eq!(p.custom_max_mb(), 6144);
    }

    #[test]
    fn reads_this_pc() {
        let p = read().unwrap();
        println!("{p:?} peak {:.0}%", p.peak_share() * 100.0);
        assert!(p.commit_limit > 0 && p.commit_peak >= p.commit_now / 2);
    }
}

#[cfg(test)]
mod well_formed_tests {
    use super::well_formed;

    #[test]
    fn only_windows_shaped_entries_pass() {
        for ok in [r"?:\pagefile.sys", r"C:\pagefile.sys", r"c:\PAGEFILE.SYS 0 0", r"D:\pagefile.sys 4096 8192", ""] {
            assert!(well_formed(ok), "{ok}");
        }
        for bad in [
            r"C:\pagefile.sys 1",
            r"C:\pagefile.sys a b",
            r"C:\pagefile.sys 1 2 3",
            r"C:\Windows\evil.exe",
            r"\\server\share\pagefile.sys",
            r"C:\..\pagefile.sys",
            "pagefile.sys",
            r"1:\pagefile.sys",
        ] {
            assert!(!well_formed(bad), "{bad}");
        }
    }
}
