//! Per-app graphics preference (v0.6, phase 4): Windows' own "High
//! performance" setting for a program the user picks (Settings > System >
//! Display > Graphics writes the same value).
//!
//! The value is `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`, named
//! by the program's full path, data `GpuPreference=2;`. Other settings in the
//! same string (for example `SwapEffectUpgradeEnable=1;`) are kept. No admin.
//!
//! Only offered on PCs with both built-in graphics and a graphics card, where
//! Windows may otherwise pick the built-in one. The program is never opened,
//! run or inspected: the user picks the file, Warden writes its path.
//!
//! Backup: an ordinary registry entry under the id `gpu_pref:<path>`. Undoing
//! it ([`unset`]) puts back only this one setting: other settings in the
//! string, and a preference chosen in Windows since, are kept.

use crate::backup::{Backup, RegValue};

pub const KEY: &str = r"Software\Microsoft\DirectX\UserGpuPreferences";
const PREFIX: &str = "gpu_pref:";
/// 2 = High performance.
const HIGH: &str = "2";

pub fn id_for(path: &str) -> String {
    format!("{PREFIX}{path}")
}

pub fn is_id(id: &str) -> bool {
    id.starts_with(PREFIX)
}

/// The program path of a `gpu_pref:` id.
pub fn path_of(id: &str) -> Option<&str> {
    id.strip_prefix(PREFIX)
}

/// Pure: Windows chooses between built-in graphics and a card only when both
/// are present.
pub fn offered(gpu_names: &[String]) -> bool {
    use crate::findings::{gpu_kind, GpuKind};
    gpu_names.iter().any(|g| gpu_kind(g) == GpuKind::Integrated)
        && gpu_names.iter().any(|g| gpu_kind(g) == GpuKind::Discrete)
}

/// Pure: the string to write, given what's there now.
pub fn plan(current: Option<&str>) -> String {
    crate::tweaks::kv_set(current.unwrap_or(""), "GpuPreference", Some(HIGH))
}

/// Pure: is High performance already set in this string?
pub fn is_high(current: Option<&str>) -> bool {
    current.and_then(|s| crate::tweaks::kv_get(s, "GpuPreference")) == Some(HIGH)
}

fn as_text(v: Option<&RegValue>) -> Result<Option<String>, String> {
    match v {
        None => Ok(None),
        Some(RegValue::Sz(s)) => Ok(Some(s.clone())),
        Some(_) => Err("The existing value isn't text; Warden leaves it alone".into()),
    }
}

/// Registry access (the real registry in Warden, a map in tests).
pub trait Reg {
    fn read(&mut self, name: &str) -> Result<Option<RegValue>, String>;
    fn write(&mut self, name: &str, v: &RegValue) -> Result<(), String>;
    fn delete(&mut self, name: &str) -> Result<(), String>;
}

pub struct WinReg;

impl Reg for WinReg {
    fn read(&mut self, name: &str) -> Result<Option<RegValue>, String> {
        crate::backup::read_value("HKCU", KEY, name)
    }
    fn write(&mut self, name: &str, v: &RegValue) -> Result<(), String> {
        crate::backup::write_value("HKCU", KEY, name, v)
    }
    fn delete(&mut self, name: &str) -> Result<(), String> {
        crate::backup::delete_value("HKCU", KEY, name)
    }
}

/// Set High performance for `path`. Returns (original, new) for History, or
/// None when it was already set.
pub fn set(
    reg: &mut impl Reg,
    b: &mut Backup,
    path: &str,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<Option<(String, String)>, String> {
    let current_v = reg.read(path)?;
    let current = as_text(current_v.as_ref())?;
    if is_high(current.as_deref()) {
        return Ok(None);
    }
    let id = id_for(path);
    // A choice made in Windows since Warden's last change is the one to go
    // back to, not the older one.
    b.drop_changed_since_write(&id, |_, _, _| true, |_, _, _| Ok(current_v.clone()));
    let had = b.has(&id);
    b.record_with(&id, &[("HKCU", KEY, path)], |_, _, _| Ok(current_v.clone()))?;
    save(b)?;
    let new = plan(current.as_deref());
    let r = reg.write(path, &RegValue::Sz(new.clone())).and_then(|_| reg.read(path)).and_then(|now| {
        if now == Some(RegValue::Sz(new.clone())) {
            Ok(())
        } else {
            Err("Windows reports a different value after the change".into())
        }
    });
    if let Err(e) = r {
        let rolled = match &current_v {
            Some(v) => reg.write(path, v),
            None => reg.delete(path),
        };
        if !had && rolled.is_ok() {
            b.tweaks.remove(&id);
            let _ = save(b);
        }
        return Err(match rolled {
            Ok(()) => format!("{e}. The setting was put back as it was."),
            Err(r) => format!("{e}. Putting it back also failed ({r}); Revert will try again."),
        });
    }
    // What Warden wrote (best effort, as for every registry change).
    b.note_written(&id, &[("HKCU", KEY, path, &RegValue::Sz(new.clone()))]);
    let _ = save(b);
    let show = |s: Option<&str>| match s.and_then(|s| crate::tweaks::kv_get(s, "GpuPreference")) {
        Some("1") => "Power saving",
        Some("2") => "High performance",
        None | Some("0") => "Let Windows decide",
        // For example one particular graphics card (Windows 11).
        Some(_) => "Another choice",
    };
    Ok(Some((
        format!("Graphics preference: {}", show(current.as_deref())),
        format!("Graphics preference: {}", show(Some(&new))),
    )))
}

/// Undo [`set`] for `path`: the preference goes back to what it was, unless
/// another one was chosen since.
pub fn unset(
    reg: &mut impl Reg,
    b: &mut Backup,
    path: &str,
    mut save: impl FnMut(&Backup) -> Result<(), String>,
) -> Result<(), String> {
    use crate::tweaks::{entry_revert_plan, WindowedRevert};
    let id = id_for(path);
    let Some(entry) = b.tweaks.get(&id).and_then(|v| v.first()).cloned() else {
        return Err("No Warden backup for this tweak (it wasn't changed by Warden)".into());
    };
    let original = as_text(entry.original.as_ref())?;
    let current = as_text(reg.read(path)?.as_ref())?;
    let plan = entry_revert_plan("GpuPreference", HIGH, original.as_deref(), current.as_deref());
    let put_back = match &plan {
        WindowedRevert::Exact => Some(original),
        WindowedRevert::Merge(v) => Some(v.clone()),
        WindowedRevert::ChangedOutside => None,
    };
    match put_back {
        Some(Some(s)) => reg.write(path, &RegValue::Sz(s))?,
        Some(None) => reg.delete(path)?,
        None => {}
    }
    b.tweaks.remove(&id);
    save(b)?;
    match plan {
        WindowedRevert::ChangedOutside => Err(crate::tweaks::CHANGED_OUTSIDE.into()),
        _ => Ok(()),
    }
}

/// What Windows has now for a program Warden set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Now {
    High,
    /// Another preference, or none.
    Changed,
    Unreadable,
}

/// Programs Warden set a preference for (from the backup), with what Windows
/// has for each now.
pub fn owned(reg: &mut impl Reg, b: &Backup) -> Vec<(String, Now)> {
    let mut v: Vec<(String, Now)> = b
        .tweaks
        .keys()
        .filter_map(|id| path_of(id))
        .map(|p| {
            let now = match reg.read(p).and_then(|v| as_text(v.as_ref())) {
                Ok(s) if is_high(s.as_deref()) => Now::High,
                Ok(_) => Now::Changed,
                Err(_) => Now::Unreadable,
            };
            (p.to_string(), now)
        })
        .collect();
    v.sort_by_key(|(p, _)| p.to_ascii_lowercase());
    v
}

/// Apply for real: backup.json, the registry and History. False when it was
/// already set and nothing was changed.
pub fn apply(path: &str) -> Result<bool, String> {
    // The preference is per user: it would go to the wrong account.
    if crate::util::runs_as_other_account() {
        return Err(crate::util::OTHER_ACCOUNT.into());
    }
    let mut b = Backup::load();
    let change = set(&mut WinReg, &mut b, path, |b| b.save())?;
    let changed = change.is_some();
    if let Some((orig, new)) = change {
        let name = std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        crate::history::record_applied(
            crate::history::ChangeKind::Tweak,
            &id_for(path),
            &format!("High-performance graphics for {name}"),
            "Windows' per-app graphics preference set to High performance.",
            &orig,
            &new,
            false,
            true,
        );
    }
    Ok(changed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Map {
        v: HashMap<String, RegValue>,
        fail: bool,
    }
    impl Reg for Map {
        fn read(&mut self, n: &str) -> Result<Option<RegValue>, String> {
            Ok(self.v.get(n).cloned())
        }
        fn write(&mut self, n: &str, v: &RegValue) -> Result<(), String> {
            if self.fail && matches!(v, RegValue::Sz(s) if s.contains("GpuPreference=2")) {
                return Err("access denied".into());
            }
            self.v.insert(n.into(), v.clone());
            Ok(())
        }
        fn delete(&mut self, n: &str) -> Result<(), String> {
            self.v.remove(n);
            Ok(())
        }
    }

    const EXE: &str = r"D:\Games\Example\example.exe";

    fn ok(_: &Backup) -> Result<(), String> {
        Ok(())
    }

    #[test]
    fn offered_only_with_both_kinds_of_graphics() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert!(offered(&s(&["AMD Radeon RX 9070 XT", "AMD Radeon(TM) Graphics"])), "the dev PC");
        assert!(!offered(&s(&["AMD Radeon RX 9070 XT"])));
        assert!(!offered(&s(&["AMD Radeon(TM) Graphics"])));
    }

    #[test]
    fn keeps_other_settings_in_the_string() {
        assert_eq!(plan(None), "GpuPreference=2;");
        let p = plan(Some("SwapEffectUpgradeEnable=1;GpuPreference=1;"));
        assert!(p.contains("SwapEffectUpgradeEnable=1;") && p.contains("GpuPreference=2;"), "{p}");
        assert!(is_high(Some("GpuPreference=2;")));
        assert!(!is_high(Some("GpuPreference=0;")));
    }

    #[test]
    fn set_then_undo_puts_the_original_string_back() {
        let mut m = Map::default();
        m.v.insert(EXE.into(), RegValue::Sz("SwapEffectUpgradeEnable=1;".into()));
        let mut b = Backup::default();
        let (o, n) = set(&mut m, &mut b, EXE, ok).unwrap().unwrap();
        assert_eq!(o, "Graphics preference: Let Windows decide");
        assert_eq!(n, "Graphics preference: High performance");
        assert_eq!(owned(&mut m, &b), vec![(EXE.to_string(), Now::High)]);
        assert_eq!(set(&mut m, &mut b, EXE, ok), Ok(None), "already set");
        let noted = b.tweaks[&id_for(EXE)][0].written.clone();
        assert_eq!(noted.as_ref(), m.v.get(EXE), "what Warden wrote is noted");
        unset(&mut m, &mut b, EXE, ok).unwrap();
        assert_eq!(m.v.get(EXE), Some(&RegValue::Sz("SwapEffectUpgradeEnable=1;".into())));
        assert!(owned(&mut m, &b).is_empty());
        assert!(unset(&mut m, &mut b, EXE, ok).is_err(), "nothing left to undo");
    }

    #[test]
    fn a_preference_changed_in_windows_since_is_listed_as_changed() {
        let (mut m, mut b) = (Map::default(), Backup::default());
        set(&mut m, &mut b, EXE, ok).unwrap();
        for (now, shown) in [
            (Some("GpuPreference=2;AutoHDREnable=1;"), Now::High),
            (Some("GpuPreference=1;"), Now::Changed),
            (Some("AutoHDREnable=1;"), Now::Changed),
            (None, Now::Changed),
        ] {
            m.v.clear();
            if let Some(s) = now {
                m.v.insert(EXE.into(), RegValue::Sz(s.into()));
            }
            assert_eq!(owned(&mut m, &b), vec![(EXE.to_string(), shown)], "{now:?}");
        }
    }

    /// A choice Warden doesn't know isn't called "Let Windows decide".
    #[test]
    fn set_again_after_a_change_in_windows_goes_back_to_that_change() {
        for later in [Some("GpuPreference=1;"), None] {
            let (mut m, mut b) = (Map::default(), Backup::default());
            m.v.insert(EXE.into(), RegValue::Sz("GpuPreference=0;".into()));
            set(&mut m, &mut b, EXE, ok).unwrap();
            m.v.clear();
            if let Some(s) = later {
                m.v.insert(EXE.into(), RegValue::Sz(s.into()));
            }
            set(&mut m, &mut b, EXE, ok).unwrap().unwrap();
            unset(&mut m, &mut b, EXE, ok).unwrap();
            assert_eq!(m.v.get(EXE).cloned(), later.map(|s| RegValue::Sz(s.into())));
        }
    }

    #[test]
    fn an_unknown_choice_is_named_neutrally() {
        let mut m = Map::default();
        m.v.insert(EXE.into(), RegValue::Sz("SpecificAdapter=1;GpuPreference=1073741824;".into()));
        let (o, _) = set(&mut m, &mut Backup::default(), EXE, ok).unwrap().unwrap();
        assert_eq!(o, "Graphics preference: Another choice");
    }

    #[test]
    fn undo_keeps_what_was_changed_since() {
        let set_now = |m: &mut Map, s: &str| m.v.insert(EXE.into(), RegValue::Sz(s.into()));
        let now = |m: &Map| m.v.get(EXE).cloned();
        // Another setting in the same string was changed since: only the preference goes back.
        let (mut m, mut b) = (Map::default(), Backup::default());
        set_now(&mut m, "GpuPreference=1;");
        set(&mut m, &mut b, EXE, ok).unwrap();
        set_now(&mut m, "GpuPreference=2;AutoHDREnable=1;");
        unset(&mut m, &mut b, EXE, ok).unwrap();
        assert_eq!(now(&m), Some(RegValue::Sz("GpuPreference=1;AutoHDREnable=1;".into())));
        // The same with no value before Warden: the new setting stays.
        let (mut m, mut b) = (Map::default(), Backup::default());
        set(&mut m, &mut b, EXE, ok).unwrap();
        set_now(&mut m, "GpuPreference=2;AutoHDREnable=1;");
        unset(&mut m, &mut b, EXE, ok).unwrap();
        assert_eq!(now(&m), Some(RegValue::Sz("AutoHDREnable=1;".into())));
        // Another preference was chosen since, or removed: it stays, and Warden lets go of it.
        for later in [Some("GpuPreference=1;"), None] {
            let (mut m, mut b) = (Map::default(), Backup::default());
            set(&mut m, &mut b, EXE, ok).unwrap();
            m.v.clear();
            if let Some(s) = later {
                set_now(&mut m, s);
            }
            let e = unset(&mut m, &mut b, EXE, ok).unwrap_err();
            assert!(e.contains("changed outside Warden"), "{e}");
            assert_eq!(now(&m), later.map(|s| RegValue::Sz(s.into())));
            assert!(owned(&mut m, &b).is_empty());
        }
    }

    #[test]
    fn absent_value_is_removed_again_and_failures_roll_back() {
        let mut m = Map::default();
        let mut b = Backup::default();
        set(&mut m, &mut b, EXE, ok).unwrap();
        unset(&mut m, &mut b, EXE, ok).unwrap();
        assert!(m.v.is_empty());
        let mut f = Map { fail: true, ..Default::default() };
        let e = set(&mut f, &mut b, EXE, ok).unwrap_err();
        assert!(e.contains("put back"), "{e}");
        assert!(f.v.is_empty() && owned(&mut f, &b).is_empty());
        // Backup first: a failed save writes nothing.
        let mut m = Map::default();
        assert!(set(&mut m, &mut Backup::default(), EXE, |_| Err("disk full".into())).is_err());
        assert!(m.v.is_empty());
        // A non-text value is left alone.
        let mut d = Map::default();
        d.v.insert(EXE.into(), RegValue::Dword(1));
        assert!(set(&mut d, &mut Backup::default(), EXE, ok).is_err());
    }
}
