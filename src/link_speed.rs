//! After a change that restarts the network adapter
//! ([`crate::tweaks::drops_connection`]), did the link come back as fast as it
//! was? A cable or port that only just manages gigabit can settle on a slower
//! speed when the link starts again, and that looks like the change itself
//! slowed the internet down. Only read here: Warden never sets a link speed.
//!
//! Other adapter settings are used from the next start of Windows, when the
//! link comes up again too. So the speed from before a change is also kept in
//! `link-speed.json` (Warden's data folder), and Diagnostics compares it with
//! the speed now. Losing the file only loses that comparison.

use std::cell::RefCell;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::probe::net::{speed_text, wired_link_speed};

/// How often the link is read while Warden waits for it.
const STEP: Duration = Duration::from_millis(500);
/// How long a link may take to come back (multi-gigabit links negotiate for a
/// while).
const TRIES: usize = 50;
/// A slower speed counts once this many readings in a row agree.
const STEADY: usize = 6;

/// How long a speed from before a change is compared.
const KEEP_SECS: u64 = 30 * 86_400;

/// A link's speed before Warden changed its adapter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Before {
    guid: String,
    bps: u64,
    /// When the adapter was last changed (Unix seconds).
    at: u64,
    /// Start of Windows it was changed in ([`crate::restart_pending::boot_time`]).
    boot: i64,
}

impl Before {
    /// This record after another change of the same or another adapter: a link
    /// that is already slow stays compared with the speed it had at first.
    fn updated(old: Option<Before>, guid: &str, bps: u64, at: u64, boot: i64) -> Before {
        let first = old.filter(|o| o.guid.eq_ignore_ascii_case(guid) && at.saturating_sub(o.at) <= KEEP_SECS);
        Before { guid: guid.into(), bps: first.map_or(bps, |o| o.bps.max(bps)), at, boot }
    }

    fn is_for(&self, guid: &str, now: u64) -> bool {
        self.guid.eq_ignore_ascii_case(guid) && now.saturating_sub(self.at) <= KEEP_SECS
    }

    /// The link came back at full speed after a later start of Windows.
    fn settled(&self, bps: u64, boot: i64) -> bool {
        bps >= self.bps && !crate::restart_pending::same_boot(self.boot, boot)
    }
}

fn path() -> std::path::PathBuf {
    crate::util::data_dir().join("link-speed.json")
}

fn load() -> Option<Before> {
    serde_json::from_slice(&std::fs::read(path()).ok()?).ok()
}

fn remember(guid: &str, bps: u64) {
    if crate::helper::sealed() {
        return;
    }
    let r = Before::updated(load(), guid, bps, crate::util::now(), crate::restart_pending::boot_time());
    if let Ok(json) = serde_json::to_vec_pretty(&r) {
        let _ = crate::safe_fs::replace_file(&path(), &json);
    }
}

/// The speed the wired link of adapter `guid` had before Warden changed the
/// adapter, and when that was, if it is slower than that now (`bps`).
pub fn slower_since(guid: &str, bps: u64) -> Option<(u64, u64)> {
    let b = load().filter(|b| b.is_for(guid, crate::util::now()))?;
    if b.settled(bps, crate::restart_pending::boot_time()) {
        let _ = std::fs::remove_file(path());
    }
    (bps > 0 && bps < b.bps).then_some((b.bps, b.at))
}

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
enum Outcome {
    Fine,
    /// Steadily slower than before (bits per second).
    Slower(u64),
    /// No link by the end of the wait.
    NotBack,
}

thread_local! {
    /// What to add to the result of the action running on this thread.
    static WARNINGS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

/// The warnings recorded on this thread since the last call.
pub fn take_warnings() -> Vec<String> {
    WARNINGS.with(|w| std::mem::take(&mut *w.borrow_mut()))
}

/// Run `op`, an apply or revert of `id`. When it restarts the network adapter,
/// compare the link speed before and after and warn if it dropped (in the
/// action's result and in History). The result of `op` is never changed.
pub fn watch(id: &str, revert: bool, op: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let restarts = crate::tweaks::drops_connection(id);
    if !restarts && !crate::tweaks::is_driver_keyword(id) {
        return op();
    }
    let guid = if revert && restarts {
        crate::corrections::offload_record(&crate::backup::Backup::load()).map(|r| r.guid)
    } else {
        crate::probe::net::internet_wired_guid().ok().flatten()
    };
    // No link before (or it couldn't be read): nothing to compare.
    let before = guid.as_deref().and_then(|g| wired_link_speed(g).ok().flatten());
    let result = op();
    if let (Some(guid), Some(before)) = (guid, before) {
        // An undo after the link got slower is compared with the full speed.
        let before = slower_since(&guid, before).map_or(before, |(full, _)| full);
        if !restarts {
            if result.is_ok() {
                remember(&guid, before);
            }
            return result;
        }
        let outcome = settle(before, || wired_link_speed(&guid), || std::thread::sleep(STEP));
        if result.is_ok() || outcome != Outcome::Fine {
            remember(&guid, before);
        }
        if let Some(text) = warning(before, outcome, revert, result.is_ok()) {
            crate::history::record_note(
                crate::history::ChangeKind::Tweak,
                id,
                &format!("{}: link speed", crate::tweaks::display_name(id).unwrap_or(id)),
                &text,
            );
            WARNINGS.with(|w| w.borrow_mut().push(text));
        }
    }
    result
}

/// Read the link until it's as fast as before, steadily slower, or out of
/// tries. `Ok(None)` is a link that is down. A reading that fails says nothing
/// either way, so when none succeeds there's no warning.
fn settle(before: u64, mut read: impl FnMut() -> Result<Option<u64>, String>, mut wait: impl FnMut()) -> Outcome {
    let mut down = false;
    let mut last = None;
    let mut same = 0;
    for i in 0..TRIES {
        if i > 0 {
            wait();
        }
        match read() {
            Ok(Some(now)) if now >= before => return Outcome::Fine,
            Ok(Some(now)) => {
                same = if last == Some(now) { same + 1 } else { 1 };
                last = Some(now);
                if same >= STEADY {
                    return Outcome::Slower(now);
                }
            }
            Ok(None) => {
                (down, last, same) = (true, None, 0);
            }
            Err(_) => {}
        }
    }
    match last {
        Some(now) => Outcome::Slower(now),
        None if down => Outcome::NotBack,
        None => Outcome::Fine,
    }
}

/// The sentence for the user. A failed change already says what to do when the
/// connection doesn't come back; an undo can also "fail" because it left a
/// later change alone, which says nothing about the link.
fn warning(before: u64, outcome: Outcome, revert: bool, worked: bool) -> Option<String> {
    match outcome {
        Outcome::Fine => None,
        Outcome::Slower(now) => {
            let undo = if worked && !revert { ", or undo the change" } else { "" };
            Some(format!(
                "Your network link came back slower: {} instead of {}. Unplug the network cable and plug it back in, \
                 then restart the PC if that doesn't help. If it stays slow, try another cable or port{undo}.",
                speed_text(now),
                speed_text(before)
            ))
        }
        Outcome::NotBack if worked || revert => Some(
            "The network link isn't back yet. Give it a minute; if it stays off, unplug the network cable and plug \
             it back in, or restart the PC."
                .into(),
        ),
        Outcome::NotBack => None,
    }
}

/// Add this thread's warnings to an action's result. A warning is shown as
/// one, even when the change itself worked.
pub fn with_warnings((ok, text): (bool, String)) -> (bool, String) {
    let w = take_warnings();
    if w.is_empty() {
        return (ok, text);
    }
    let end = if text.trim_end().ends_with(['.', '!', '?']) { "" } else { "." };
    (false, format!("{}{end} {}", text.trim_end(), w.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GIG: u64 = 1_000_000_000;
    const TEN: u64 = 10_000_000;

    /// `settle` over these readings (the last one repeats): outcome and waits.
    fn run(before: u64, readings: &[Result<Option<u64>, String>]) -> (Outcome, usize) {
        let (mut i, mut waits) = (0, 0);
        let o = settle(
            before,
            || {
                let r = readings[i.min(readings.len() - 1)].clone();
                i += 1;
                r
            },
            || waits += 1,
        );
        (o, waits)
    }

    #[test]
    fn a_link_as_fast_as_before_is_fine_at_once() {
        assert_eq!(run(GIG, &[Ok(Some(GIG))]), (Outcome::Fine, 0));
        assert_eq!(run(GIG, &[Ok(Some(2 * GIG))]).0, Outcome::Fine, "faster is fine");
        assert_eq!(run(GIG, &[Ok(None), Ok(None), Ok(Some(GIG))]), (Outcome::Fine, 2));
    }

    #[test]
    fn a_slower_link_counts_only_once_it_is_steady() {
        assert_eq!(run(GIG, &[Ok(None), Ok(Some(TEN))]).0, Outcome::Slower(TEN));
        // A slow reading while the link is still settling isn't reported.
        let settling = [Ok(Some(TEN)), Ok(Some(TEN)), Ok(None), Ok(Some(TEN)), Ok(Some(GIG))];
        assert_eq!(run(GIG, &settling).0, Outcome::Fine);
    }

    #[test]
    fn a_link_that_stays_down_and_one_that_cant_be_read() {
        assert_eq!(run(GIG, &[Ok(None)]), (Outcome::NotBack, TRIES - 1), "the wait is bounded");
        assert_eq!(run(GIG, &[Err("no".into())]).0, Outcome::Fine, "unknown is never a warning");
    }

    #[test]
    fn the_warning_names_both_speeds_and_what_to_do() {
        let w = warning(GIG, Outcome::Slower(TEN), false, true).unwrap();
        assert!(w.contains("10 Mbps instead of 1 Gbps") && w.contains("cable") && w.contains("undo the change"), "{w}");
        for (revert, worked) in [(true, true), (true, false), (false, false)] {
            let w = warning(GIG, Outcome::Slower(TEN), revert, worked).unwrap();
            assert!(!w.contains("undo the change"), "nothing of this change is left to revert: {w}");
        }
        assert!(warning(GIG, Outcome::NotBack, false, true).unwrap().contains("isn't back yet"));
        assert_eq!(warning(GIG, Outcome::NotBack, false, false), None, "the error already says it");
        assert!(warning(GIG, Outcome::NotBack, true, false).is_some(), "an undo that left a later change alone");
        assert_eq!(warning(GIG, Outcome::Fine, false, true), None);
    }

    #[test]
    fn warnings_are_added_to_the_result_once() {
        let done = (true, "Applied and verified: X".to_string());
        assert_eq!(with_warnings(done.clone()), done, "nothing to add");
        WARNINGS.with(|w| w.borrow_mut().push("Slower.".into()));
        assert_eq!(with_warnings(done.clone()), (false, "Applied and verified: X. Slower.".into()));
        assert_eq!(with_warnings(done.clone()), done, "taken");
    }

    #[test]
    fn a_slow_link_stays_compared_with_its_first_speed() {
        let first = Before::updated(None, "{A}", GIG, 1000, 50);
        assert_eq!((first.bps, first.at), (GIG, 1000));
        // Slow since the first change: a second change doesn't make 10 Mbps the norm.
        let second = Before::updated(Some(first.clone()), "{a}", TEN, 2000, 50);
        assert_eq!((second.bps, second.at), (GIG, 2000));
        assert_eq!(Before::updated(Some(first.clone()), "{B}", TEN, 2000, 50).bps, TEN, "another adapter");
        assert_eq!(Before::updated(Some(first.clone()), "{A}", TEN, 1001 + KEEP_SECS, 50).bps, TEN, "too old");
        assert!(first.is_for("{a}", 1000 + KEEP_SECS) && !first.is_for("{A}", 1001 + KEEP_SECS));
        assert!(!first.is_for("{B}", 1000));
        // Kept until Windows started again and the link was as fast as before.
        assert!(!first.settled(GIG, 50) && !first.settled(TEN, 90_000) && first.settled(GIG, 90_000));
    }

    #[test]
    fn a_slower_link_is_found_after_the_restart_and_forgotten_once_it_is_back() {
        let _dir = crate::util::scratch_data_dir("link-speed");
        assert_eq!(slower_since("{A}", TEN), None, "nothing changed yet");
        remember("{A}", GIG);
        assert_eq!(slower_since("{A}", TEN).map(|s| s.0), Some(GIG));
        assert_eq!(slower_since("{A}", 0), None, "no link");
        assert_eq!(slower_since("{A}", GIG), None);
        assert!(path().exists(), "not restarted yet: the change isn't in use");
        let old = Before { boot: 0, ..load().unwrap() };
        std::fs::write(path(), serde_json::to_vec(&old).unwrap()).unwrap();
        assert!(slower_since("{A}", TEN).is_some() && path().exists());
        assert_eq!(slower_since("{A}", GIG), None);
        assert!(!path().exists(), "back at full speed");
    }

    #[test]
    fn other_changes_are_never_measured() {
        assert_eq!(watch("hags", false, || Err("as is".into())), Err("as is".into()));
        assert!(take_warnings().is_empty());
    }
}
