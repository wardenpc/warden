//! C11: which changes are waiting for a restart. A tweak marked
//! `needs_reboot` reads back as Applied as soon as its values are written,
//! but Windows only uses them after a restart. Warden records each such change
//! with the boot it was made in; until Windows restarts the tweak shows
//! "Restart pending". Applying and then undoing a change in the same boot
//! cancels out (Windows still runs with the values it started with).
//!
//! Stored per user in `restart-pending.json` in Warden's data folder; losing
//! the file only loses the reminder, never a backup.

use std::collections::BTreeSet;
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

/// Two readings of the boot time closer than this are the same boot (the
/// clock and the uptime counter drift a little).
const SAME_BOOT_SECS: i64 = 120;

pub fn same_boot(a: i64, b: i64) -> bool {
    (a - b).abs() <= SAME_BOOT_SECS
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pending {
    /// Boot time (Unix seconds) the changes were made in.
    #[serde(default)]
    pub boot: i64,
    /// Tweak ids changed in that boot.
    #[serde(default)]
    pub ids: BTreeSet<String>,
}

impl Pending {
    /// Forget everything recorded in an earlier boot.
    fn for_boot(mut self, boot: i64) -> Pending {
        if !same_boot(self.boot, boot) {
            self = Pending { boot, ids: BTreeSet::new() };
        }
        self
    }

    /// Record a change to `id` made in `boot`: a second change in the same
    /// boot undoes the first.
    pub fn toggle(self, id: &str, boot: i64) -> Pending {
        let mut p = self.for_boot(boot);
        if !p.ids.remove(id) {
            p.ids.insert(id.to_string());
        }
        p
    }

    /// Record a change to `id` that a second change in the same boot doesn't
    /// undo: a network adapter reads its settings again whenever it is turned
    /// off and on, so it may already run with the first one.
    pub fn mark(self, id: &str, boot: i64) -> Pending {
        let mut p = self.for_boot(boot);
        p.ids.insert(id.to_string());
        p
    }

    pub fn contains(&self, id: &str, boot: i64) -> bool {
        same_boot(self.boot, boot) && self.ids.contains(id)
    }
}

fn path() -> std::path::PathBuf {
    crate::util::data_dir().join("restart-pending.json")
}

/// Boot time as Unix seconds. Worked out once: a clock corrected while Warden
/// is open must not look like a restart.
pub fn boot_time() -> i64 {
    static BOOT: OnceLock<i64> = OnceLock::new();
    *BOOT.get_or_init(read_boot_time)
}

#[cfg(test)]
thread_local! {
    /// How far a test moved the clock (seconds).
    static CLOCK_MOVED: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
}

/// Now minus the uptime.
fn read_boot_time() -> i64 {
    let now = crate::util::now() as i64;
    #[cfg(test)]
    let now = now + CLOCK_MOVED.get();
    // SAFETY: no arguments, no failure mode.
    let up_ms = unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() };
    now - (up_ms / 1000) as i64
}

fn cache() -> &'static Mutex<Pending> {
    static C: OnceLock<Mutex<Pending>> = OnceLock::new();
    C.get_or_init(|| {
        let loaded =
            std::fs::read(path()).ok().and_then(|b| serde_json::from_slice::<Pending>(&b).ok()).unwrap_or_default();
        Mutex::new(loaded.for_boot(boot_time()))
    })
}

thread_local! {
    /// Changes needing a restart made on this thread while [`collect`] runs.
    static COLLECTING: std::cell::RefCell<Option<Vec<String>>> = const { std::cell::RefCell::new(None) };
}

/// Run `op` and also return the ids of the changes it made (applied or
/// undone, on this thread) that Windows only uses after a restart.
pub fn collect<T>(op: impl FnOnce() -> T) -> (T, Vec<String>) {
    COLLECTING.with(|c| *c.borrow_mut() = Some(Vec::new()));
    let r = op();
    (r, COLLECTING.with(|c| c.borrow_mut().take()).unwrap_or_default())
}

pub(crate) fn collected(id: &str) {
    COLLECTING.with(|c| {
        if let Some(v) = c.borrow_mut().as_mut().filter(|v| !v.iter().any(|x| x == id)) {
            v.push(id.to_string());
        }
    });
}

/// How many settings the restart note names.
const NOTE_NAMES: usize = 4;

/// The sentence that ends a result when some changes wait for a restart.
/// None when none do.
pub fn note(ids: &[String]) -> Option<String> {
    if ids.is_empty() {
        return None;
    }
    let mut names: Vec<String> = ids
        .iter()
        .take(NOTE_NAMES)
        .map(|id| crate::tweaks::display_name(id).map(str::to_string).unwrap_or_else(|| id.clone()))
        .collect();
    if ids.len() > NOTE_NAMES {
        names.push(format!("{} more", ids.len() - NOTE_NAMES));
    }
    Some(format!("Restart Windows to finish (Restart, not Shut down). Waiting: {}.", names.join(", ")))
}

/// `text` with the restart note, if any, after it.
pub fn with_note(text: String, ids: &[String]) -> String {
    match note(ids) {
        Some(n) => format!("{}. {n}", text.trim_end_matches('.')),
        None => text,
    }
}

/// Run a successful-or-not apply/revert of `id` and record it when it changed
/// the tweak's state and the tweak needs a restart.
pub fn track(id: &str, op: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let needs = crate::tweaks::needs_reboot(id);
    if !needs || crate::helper::sealed() {
        return op();
    }
    let before = crate::tweaks::status(id);
    let r = op();
    let now = crate::tweaks::status(id);
    let adapter = crate::tweaks::is_driver_keyword(id);
    // A refused undo drops the record, and an adapter that is only shown
    // because of that record then reads as Unsupported: nothing was written.
    let changed = now != before && !(adapter && r.is_err() && now == crate::tweaks::Status::Unsupported);
    // An adapter that isn't connected keeps its status when it is written, so
    // a successful change counts there even when the status is the same.
    let recorded = (r.is_ok() && changed) || (adapter && (r.is_ok() || changed));
    if recorded {
        let mut g = cache().lock().unwrap_or_else(|p| p.into_inner());
        let p = std::mem::take(&mut *g);
        *g = if adapter { p.mark(id, boot_time()) } else { p.toggle(id, boot_time()) };
        if let Ok(json) = serde_json::to_vec_pretty(&*g) {
            let _ = crate::safe_fs::replace_file(&path(), &json);
        }
    }
    if names_restart(r.is_ok(), changed, recorded, || is_pending(id)) {
        collected(id);
    }
    r
}

/// Pure: does the result of this change say that it waits for a restart? One
/// that cancels out an earlier change in the same boot doesn't.
fn names_restart(ok: bool, changed: bool, recorded: bool, pending: impl FnOnce() -> bool) -> bool {
    if recorded {
        pending()
    } else {
        ok || changed
    }
}

/// Is a change to `id` waiting for a restart? (Cheap: read from memory.)
pub fn is_pending(id: &str) -> bool {
    let g = cache().lock().unwrap_or_else(|p| p.into_inner());
    g.contains(id, boot_time())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_wait_until_the_next_boot_and_cancel_out_within_one() {
        let boot = 1_800_000_000;
        let p = Pending::default().toggle("hags", boot);
        assert!(p.contains("hags", boot));
        assert!(p.contains("hags", boot + 30), "small drift is the same boot");
        assert!(!p.contains("mmcss_games", boot));
        // Undone in the same boot: nothing pending.
        let p = p.toggle("hags", boot + 5);
        assert!(!p.contains("hags", boot));
        // Changed, then Windows restarted: no longer pending.
        let p = Pending::default().toggle("hags", boot);
        let later = boot + 3_600;
        assert!(!p.contains("hags", later));
        // A change after the restart starts a fresh record (the old id is gone).
        let p = p.toggle("mmcss_games", later);
        assert_eq!(p.boot, later);
        assert_eq!(p.ids.iter().collect::<Vec<_>>(), ["mmcss_games"]);
    }

    #[test]
    fn a_corrected_clock_is_not_a_restart() {
        let boot = boot_time();
        CLOCK_MOVED.set(7_200);
        assert!(read_boot_time() > boot + 7_000);
        assert_eq!(boot_time(), boot);
        CLOCK_MOVED.set(0);
    }

    #[test]
    fn a_change_that_cancels_out_needs_no_restart() {
        assert!(names_restart(true, true, true, || true));
        assert!(!names_restart(true, true, true, || false), "applied and undone in one boot");
        assert!(names_restart(true, false, false, || false), "written, but reads back the same");
        assert!(names_restart(false, true, false, || false), "failed halfway");
        assert!(!names_restart(false, false, false, || true), "refused: nothing was written");
    }

    #[test]
    fn adapter_changes_dont_cancel_out() {
        let boot = 1_800_000_000;
        let p = Pending::default().mark("nic_rss_on", boot).mark("nic_rss_on", boot + 5);
        assert!(p.contains("nic_rss_on", boot));
        assert!(!p.contains("nic_rss_on", boot + 3_600), "gone after a restart");
    }

    #[test]
    fn collects_only_while_running_and_names_what_waits() {
        collected("hags");
        let ((), ids) = collect(|| {
            collected("nic_rss_on");
            collected("nic_rss_on");
            collected("nagle_off");
        });
        assert_eq!(ids, ["nic_rss_on", "nagle_off"]);
        assert!(collect(|| ()).1.is_empty());
        let text = with_note("Restored 2 changes".into(), &ids);
        assert!(text.starts_with("Restored 2 changes. Restart Windows to finish"), "{text}");
        assert!(text.contains(crate::tweaks::display_name("nic_rss_on").unwrap()), "{text}");
        assert_eq!(with_note("Restored: X".into(), &[]), "Restored: X");
        let many: Vec<String> = (0..6).map(|i| format!("id{i}")).collect();
        assert!(note(&many).unwrap().ends_with("2 more."));
    }

    #[test]
    fn stored_form_reads_back_and_tolerates_missing_fields() {
        let p = Pending::default().toggle("hags", 42);
        let back: Pending = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        assert_eq!(serde_json::from_str::<Pending>("{}").unwrap(), Pending::default());
    }
}
