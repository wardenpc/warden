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
        if (self.boot - boot).abs() > SAME_BOOT_SECS {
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

    pub fn contains(&self, id: &str, boot: i64) -> bool {
        (self.boot - boot).abs() <= SAME_BOOT_SECS && self.ids.contains(id)
    }
}

fn path() -> std::path::PathBuf {
    crate::util::data_dir().join("restart-pending.json")
}

/// Boot time as Unix seconds: now minus the uptime.
fn boot_time() -> i64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or_default();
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

/// Run a successful-or-not apply/revert of `id` and record it when it changed
/// the tweak's state and the tweak needs a restart.
pub fn track(id: &str, op: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let needs = crate::tweaks::needs_reboot(id);
    if !needs || crate::helper::sealed() {
        return op();
    }
    let before = crate::tweaks::status(id);
    let r = op();
    if r.is_ok() && crate::tweaks::status(id) != before {
        let mut g = cache().lock().unwrap_or_else(|p| p.into_inner());
        *g = std::mem::take(&mut *g).toggle(id, boot_time());
        if let Ok(json) = serde_json::to_vec_pretty(&*g) {
            let _ = crate::safe_fs::replace_file(&path(), &json);
        }
    }
    r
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
    fn stored_form_reads_back_and_tolerates_missing_fields() {
        let p = Pending::default().toggle("hags", 42);
        let back: Pending = serde_json::from_str(&serde_json::to_string(&p).unwrap()).unwrap();
        assert_eq!(back, p);
        assert_eq!(serde_json::from_str::<Pending>("{}").unwrap(), Pending::default());
    }
}
