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
//! Backup: an ordinary registry entry under the id `gpu_pref:<path>`, so
//! Revert, Revert All, History and older Warden versions restore it with the
//! existing registry code.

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
    let show = |s: Option<&str>| match s.and_then(|s| crate::tweaks::kv_get(s, "GpuPreference")) {
        Some("1") => "Power saving",
        Some("2") => "High performance",
        _ => "Let Windows decide",
    };
    Ok(Some((
        format!("Graphics preference: {}", show(current.as_deref())),
        format!("Graphics preference: {}", show(Some(&new))),
    )))
}

/// Programs Warden set a preference for (from the backup).
pub fn owned(b: &Backup) -> Vec<String> {
    let mut v: Vec<String> = b.tweaks.keys().filter_map(|id| path_of(id).map(str::to_string)).collect();
    v.sort_by_key(|p| p.to_ascii_lowercase());
    v
}

/// Apply for real: backup.json, the registry and History.
pub fn apply(path: &str) -> Result<(), String> {
    let mut b = Backup::load();
    let change = set(&mut WinReg, &mut b, path, |b| b.save())?;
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
    Ok(())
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
    fn set_then_revert_through_the_ordinary_registry_restore() {
        let mut m = Map::default();
        m.v.insert(EXE.into(), RegValue::Sz("SwapEffectUpgradeEnable=1;".into()));
        let mut b = Backup::default();
        let (o, n) = set(&mut m, &mut b, EXE, ok).unwrap().unwrap();
        assert_eq!(o, "Graphics preference: Let Windows decide");
        assert_eq!(n, "Graphics preference: High performance");
        assert_eq!(owned(&b), vec![EXE.to_string()]);
        assert_eq!(set(&mut m, &mut b, EXE, ok), Ok(None), "already set");
        // Revert is the existing registry restore: the original string comes back.
        let id = id_for(EXE);
        let cell = std::cell::RefCell::new(&mut m);
        b.restore_with(&id, |_, _, n, v| cell.borrow_mut().write(n, v), |_, _, n| cell.borrow_mut().delete(n)).unwrap();
        assert_eq!(m.v.get(EXE), Some(&RegValue::Sz("SwapEffectUpgradeEnable=1;".into())));
        assert!(owned(&b).is_empty());
    }

    #[test]
    fn absent_value_is_removed_again_and_failures_roll_back() {
        let mut m = Map::default();
        let mut b = Backup::default();
        set(&mut m, &mut b, EXE, ok).unwrap();
        let cell = std::cell::RefCell::new(&mut m);
        b.restore_with(&id_for(EXE), |_, _, n, v| cell.borrow_mut().write(n, v), |_, _, n| cell.borrow_mut().delete(n))
            .unwrap();
        assert!(m.v.is_empty());
        let mut f = Map { fail: true, ..Default::default() };
        let e = set(&mut f, &mut b, EXE, ok).unwrap_err();
        assert!(e.contains("put back"), "{e}");
        assert!(f.v.is_empty() && owned(&b).is_empty());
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
