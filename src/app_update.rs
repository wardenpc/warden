//! "Check for updates" (Settings > About). Runs only when it is pressed: it
//! reads GitHub's public list of Warden's releases and compares version
//! numbers. Nothing about the PC is sent, nothing is downloaded or installed,
//! and only version numbers are taken from the answer (never an address).

use crate::knowledge::http::{Transport, WinHttp};

const LIST: &str = "https://api.github.com/repos/wardenpc/warden/releases";
/// Where the user gets a new version, in their browser.
pub const PAGE: &str = "https://github.com/wardenpc/warden/releases";
/// The list is a few hundred kilobytes at most.
const MAX_BYTES: usize = 2 * 1024 * 1024;

type Version = [u32; 3];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Found {
    /// The newest release is this version, or older.
    UpToDate,
    Newer(String),
}

/// Ask GitHub now (blocking; worker thread).
#[cfg_attr(test, allow(dead_code))] // tests never go online
pub fn check() -> Result<Found, String> {
    check_with(&WinHttp::new(false), env!("CARGO_PKG_VERSION"))
}

fn check_with(net: &impl Transport, mine: &str) -> Result<Found, String> {
    let mine = version(mine).ok_or("this build has no version number to compare")?;
    let list = net.get(LIST, MAX_BYTES).map_err(|e| {
        // GitHub allows a limited number of such requests an hour per address.
        let limit = ["answered 403", "answered 429"].iter().any(|s| e.contains(s));
        if limit {
            "GitHub is limiting requests from your network right now; try again in an hour".into()
        } else {
            e
        }
    })?;
    let newest = newest(&list).ok_or("GitHub's answer didn't list any Warden version")?;
    Ok(if newest > mine { Found::Newer(newest.map(|n| n.to_string()).join(".")) } else { Found::UpToDate })
}

/// The highest version among published releases (betas are pre-releases there).
fn newest(json: &[u8]) -> Option<Version> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
        #[serde(default)]
        draft: bool,
    }
    let list: Vec<Release> = serde_json::from_slice(json).ok()?;
    list.iter().filter(|r| !r.draft).filter_map(|r| version(&r.tag_name)).max()
}

/// "v0.9.0" or "0.9.0"; anything else isn't one of Warden's version tags.
fn version(s: &str) -> Option<Version> {
    let mut parts = s.strip_prefix('v').unwrap_or(s).split('.');
    let mut next = || parts.next().filter(|p| p.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
    let v = [next()?, next()?, next()?];
    next().is_none().then_some(v).filter(|_| s.matches('.').count() == 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Answer(Result<&'static str, &'static str>);
    impl Transport for Answer {
        fn get(&self, url: &str, _: usize) -> Result<Vec<u8>, String> {
            assert!(crate::knowledge::http::parse_url(url, false).is_ok(), "HTTPS, no query");
            self.0.map(|s| s.as_bytes().to_vec()).map_err(str::to_string)
        }
    }

    #[test]
    fn the_newest_published_version_decides() {
        let list = r#"[
            {"tag_name":"v9.0.0","draft":true},
            {"tag_name":"nightly","draft":false},
            {"tag_name":"v0.9.2","draft":false,"prerelease":true,"html_url":"https://elsewhere.example/x"},
            {"tag_name":"v0.10.0","draft":false,"prerelease":true},
            {"tag_name":"v0.9.10","draft":false}
        ]"#;
        let at = |mine| check_with(&Answer(Ok(list)), mine);
        assert_eq!(at("0.9.1"), Ok(Found::Newer("0.10.0".into())), "compared as numbers, drafts ignored");
        assert_eq!(at("0.10.0"), Ok(Found::UpToDate));
        assert_eq!(at("0.11.0"), Ok(Found::UpToDate), "a build newer than any release");
    }

    #[test]
    fn a_failed_or_odd_answer_is_never_up_to_date() {
        for bad in ["", "[]", "{\"message\":\"rate limit\"}", r#"[{"tag_name":"v1"}]"#, r#"[{"tag_name":"v1.2.3.4"}]"#]
        {
            assert!(check_with(&Answer(Ok(bad)), "0.9.1").is_err(), "{bad}");
        }
        // Said in plain words; every message fits "Couldn't check: ….".
        for limited in ["the server answered 403", "the server answered 429"] {
            let e = check_with(&Answer(Err(limited)), "0.9.1").unwrap_err();
            assert!(e.contains("limiting requests"), "{e}");
        }
        assert_eq!(check_with(&Answer(Err("the server answered 500")), "0.9.1"), Err("the server answered 500".into()));
        assert!(!check_with(&Answer(Ok("[]")), "0.9.1").unwrap_err().ends_with('.'));
        assert_eq!(version("v1.2.x"), None);
        assert_eq!(version("1.2.99999999999"), None);
        assert_eq!(version("1..2"), None);
        assert!(version(env!("CARGO_PKG_VERSION")).is_some());
    }
}
