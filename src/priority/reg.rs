//! Registry access for per-game priority, behind a small trait so every
//! ownership / rollback rule is tested against an in-memory registry.
//!
//! Scope: only keys under `HKLM\...\Image File Execution Options`, always the
//! native 64-bit view. Paths passed in are relative to HKLM.

use std::io::ErrorKind;

use winreg::enums::*;
use winreg::RegKey;

/// A registry value as far as priority bookkeeping cares: Warden only ever
/// writes DWORDs; anything else is foreign and never modified.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Val {
    Dword(u32),
    /// Any other type (string, binary, QWORD, malformed DWORD...), described.
    Other(String),
}

pub trait Registry {
    fn key_exists(&self, path: &str) -> Result<bool, String>;
    /// `Ok(None)` if the key or value does not exist.
    fn read_value(&self, path: &str, name: &str) -> Result<Option<Val>, String>;
    /// Value names of an existing key (empty if the key is missing).
    fn value_names(&self, path: &str) -> Result<Vec<String>, String>;
    /// Create one key whose parent exists. Errors if it already exists, so a
    /// key Warden didn't create is never reported as created.
    fn create_key(&mut self, path: &str) -> Result<(), String>;
    /// Set a DWORD on an EXISTING key (never creates keys implicitly).
    fn set_dword(&mut self, path: &str, name: &str, value: u32) -> Result<(), String>;
    /// Delete one value. Missing value is not an error.
    fn delete_value(&mut self, path: &str, name: &str) -> Result<(), String>;
    /// Delete `parent\child` only if it has no values and no subkeys.
    /// Ok(true) deleted, Ok(false) left in place (not empty or missing).
    fn delete_key_if_empty(&mut self, parent: &str, child: &str) -> Result<bool, String>;
}

// ---------------------------------------------------------------------------
// Windows implementation
// ---------------------------------------------------------------------------

/// The real HKLM registry (64-bit view).
pub struct WinRegistry;

fn hklm() -> RegKey {
    RegKey::predef(HKEY_LOCAL_MACHINE)
}

fn open(path: &str, access: u32) -> Result<Option<RegKey>, String> {
    match hklm().open_subkey_with_flags(path, access | KEY_WOW64_64KEY) {
        Ok(k) => Ok(Some(k)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(r"HKLM\{path}: {e}")),
    }
}

impl Registry for WinRegistry {
    fn key_exists(&self, path: &str) -> Result<bool, String> {
        open(path, KEY_READ).map(|k| k.is_some())
    }

    fn read_value(&self, path: &str, name: &str) -> Result<Option<Val>, String> {
        let Some(key) = open(path, KEY_READ)? else { return Ok(None) };
        let raw = match key.get_raw_value(name) {
            Ok(r) => r,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(format!(r"HKLM\{path}\{name}: {e}")),
        };
        Ok(Some(match raw.vtype {
            REG_DWORD if raw.bytes.len() == 4 => {
                Val::Dword(u32::from_le_bytes([raw.bytes[0], raw.bytes[1], raw.bytes[2], raw.bytes[3]]))
            }
            REG_DWORD => Val::Other(format!("malformed DWORD ({} bytes)", raw.bytes.len())),
            other => Val::Other(format!("{other:?}")),
        }))
    }

    fn value_names(&self, path: &str) -> Result<Vec<String>, String> {
        let Some(key) = open(path, KEY_READ)? else { return Ok(Vec::new()) };
        let mut names = Vec::new();
        for v in key.enum_values() {
            let (name, _) = v.map_err(|e| format!(r"HKLM\{path}: {e}"))?;
            names.push(name);
        }
        Ok(names)
    }

    fn create_key(&mut self, path: &str) -> Result<(), String> {
        let (_, disp) = hklm()
            .create_subkey_with_flags(path, KEY_READ | KEY_WRITE | KEY_WOW64_64KEY)
            .map_err(|e| format!(r"HKLM\{path}: {e}"))?;
        match disp {
            winreg::enums::RegDisposition::REG_CREATED_NEW_KEY => Ok(()),
            // Appeared between our check and the create: not ours, and we
            // must not record it as created. Callers abort and roll back.
            winreg::enums::RegDisposition::REG_OPENED_EXISTING_KEY => {
                Err(format!(r"HKLM\{path} was created by something else just now. Nothing was changed"))
            }
        }
    }

    fn set_dword(&mut self, path: &str, name: &str, value: u32) -> Result<(), String> {
        let key = open(path, KEY_READ | KEY_WRITE)?.ok_or_else(|| format!(r"HKLM\{path} doesn't exist"))?;
        key.set_value(name, &value).map_err(|e| format!(r"HKLM\{path}\{name}: {e}"))
    }

    fn delete_value(&mut self, path: &str, name: &str) -> Result<(), String> {
        let Some(key) = open(path, KEY_READ | KEY_WRITE)? else { return Ok(()) };
        match key.delete_value(name) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!(r"HKLM\{path}\{name}: {e}")),
        }
    }

    /// F8: the parent is opened once; the child is opened *through that
    /// handle*, checked, closed, and deleted through the same parent handle
    /// immediately. Windows has no "delete only if empty" call, so a write
    /// by another administrator process in the microseconds between the check
    /// and the delete can't be excluded: race-minimised, not race-free.
    fn delete_key_if_empty(&mut self, parent: &str, child: &str) -> Result<bool, String> {
        let Some(parent_key) = open(parent, KEY_READ | KEY_WRITE)? else { return Ok(false) };
        let info = match parent_key.open_subkey_with_flags(child, KEY_READ | KEY_WOW64_64KEY) {
            Ok(k) => k.query_info().map_err(|e| format!(r"HKLM\{parent}\{child}: {e}"))?,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(format!(r"HKLM\{parent}\{child}: {e}")),
        };
        if info.values != 0 || info.sub_keys != 0 {
            return Ok(false);
        }
        match parent_key.delete_subkey_with_flags(child, KEY_WOW64_64KEY) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(false),
            Err(e) => Err(format!(r"HKLM\{parent}\{child}: {e}")),
        }
    }
}

// ---------------------------------------------------------------------------
// In-memory implementation (tests only)
// ---------------------------------------------------------------------------

#[cfg(test)]
pub mod mem {
    use super::*;
    use std::collections::{BTreeMap, BTreeSet};

    /// Case-insensitive in-memory registry with failure injection.
    #[derive(Default)]
    pub struct MemRegistry {
        /// Lowercased key paths that exist.
        keys: BTreeSet<String>,
        /// (lowercased key, lowercased value name) -> value.
        values: BTreeMap<(String, String), Val>,
        /// Operations to fail: (op, lowercased path or "path\name").
        pub fail: Vec<(&'static str, String)>,
        /// Every mutating call, in order, for assertions.
        pub log: Vec<String>,
        /// Simulates another program racing Warden: `set_dword` stores this
        /// value instead of the requested one.
        pub race_value: Option<u32>,
    }

    fn lc(s: &str) -> String {
        s.to_ascii_lowercase()
    }

    impl MemRegistry {
        pub fn with_key(mut self, path: &str) -> Self {
            self.add_key(path);
            self
        }

        /// Create a key and all its parents.
        pub fn add_key(&mut self, path: &str) {
            let mut acc = String::new();
            for part in path.split('\\') {
                if !acc.is_empty() {
                    acc.push('\\');
                }
                acc.push_str(part);
                self.keys.insert(lc(&acc));
            }
        }

        pub fn put(&mut self, path: &str, name: &str, v: Val) {
            self.add_key(path);
            self.values.insert((lc(path), lc(name)), v);
        }

        pub fn get(&self, path: &str, name: &str) -> Option<Val> {
            self.values.get(&(lc(path), lc(name))).cloned()
        }

        pub fn has_key(&self, path: &str) -> bool {
            self.keys.contains(&lc(path))
        }

        pub fn fail_on(&mut self, op: &'static str, target: &str) {
            self.fail.push((op, lc(target)));
        }

        fn check(&self, op: &'static str, target: &str) -> Result<(), String> {
            if self.fail.iter().any(|(o, t)| *o == op && *t == lc(target)) {
                Err(format!("injected failure: {op} {target}"))
            } else {
                Ok(())
            }
        }

        fn has_children(&self, path: &str) -> bool {
            let prefix = format!("{}\\", lc(path));
            self.keys.iter().any(|k| k.starts_with(&prefix)) || self.values.keys().any(|(k, _)| *k == lc(path))
        }
    }

    impl Registry for MemRegistry {
        fn key_exists(&self, path: &str) -> Result<bool, String> {
            self.check("key_exists", path)?;
            Ok(self.has_key(path))
        }

        fn read_value(&self, path: &str, name: &str) -> Result<Option<Val>, String> {
            self.check("read_value", &format!("{path}\\{name}"))?;
            Ok(self.get(path, name))
        }

        fn value_names(&self, path: &str) -> Result<Vec<String>, String> {
            self.check("value_names", path)?;
            Ok(self.values.keys().filter(|(k, _)| *k == lc(path)).map(|(_, n)| n.clone()).collect())
        }

        fn create_key(&mut self, path: &str) -> Result<(), String> {
            self.check("create_key", path)?;
            if self.has_key(path) {
                return Err(format!("{path} already exists"));
            }
            let parent = path.rsplit_once('\\').map(|(p, _)| p).unwrap_or("");
            if !parent.is_empty() && !self.has_key(parent) {
                return Err(format!("parent of {path} missing"));
            }
            self.keys.insert(lc(path));
            self.log.push(format!("create_key {path}"));
            Ok(())
        }

        fn set_dword(&mut self, path: &str, name: &str, value: u32) -> Result<(), String> {
            self.check("set_dword", &format!("{path}\\{name}"))?;
            if !self.has_key(path) {
                return Err(format!("{path} does not exist"));
            }
            let stored = self.race_value.take().unwrap_or(value);
            self.values.insert((lc(path), lc(name)), Val::Dword(stored));
            self.log.push(format!("set_dword {path}\\{name} = {value}"));
            Ok(())
        }

        fn delete_value(&mut self, path: &str, name: &str) -> Result<(), String> {
            self.check("delete_value", &format!("{path}\\{name}"))?;
            if self.values.remove(&(lc(path), lc(name))).is_some() {
                self.log.push(format!("delete_value {path}\\{name}"));
            }
            Ok(())
        }

        fn delete_key_if_empty(&mut self, parent: &str, child: &str) -> Result<bool, String> {
            let full = format!("{parent}\\{child}");
            self.check("delete_key", &full)?;
            if !self.has_key(&full) || self.has_children(&full) {
                return Ok(false);
            }
            self.keys.remove(&lc(&full));
            self.log.push(format!("delete_key {full}"));
            Ok(true)
        }
    }
}
