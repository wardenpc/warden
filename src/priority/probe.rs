//! Windows priority probe (plan 2.G "Tests"). MANUAL, ELEVATED:
//!
//! ```text
//! cargo test prio_probe -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Tests Windows priority behaviour only, NOT anti-cheat compatibility, and
//! never involves a game. The "game" is a copy of this test executable named
//! `warden-prio-probe.exe` in `target\prio-probe\`; it runs only the hidden
//! `probe_report` test, which prints its own priority class and exits.
//!
//! Real registry, but only `HKLM\...\Image File Execution Options\
//! warden-prio-probe.exe`, which must not exist beforehand (the probe refuses
//! otherwise). Ownership records are kept in memory: backup.json and History
//! are not touched. Everything is removed at the end, also after a failure.

use std::process::Command;

use super::ownership::{exe_key, perf_key, CPU_PRIORITY, IFEO};
use super::reg::{Registry, WinRegistry};
use super::{forget, remove, set, Book, GamePriority, Store};

const PROBE_EXE: &str = "warden-prio-probe.exe";
const ENV: &str = "WARDEN_PRIO_PROBE";
const NORMAL_PRIORITY_CLASS: u32 = 0x20;
const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x8000;
const HIGH_PRIORITY_CLASS: u32 = 0x80;

#[derive(Default)]
struct MemStore(Book);
impl Store for MemStore {
    fn load(&mut self) -> Result<Book, String> {
        Ok(self.0.clone())
    }
    fn save(&mut self, b: &Book) -> Result<(), String> {
        self.0 = b.clone();
        Ok(())
    }
}

/// Runs inside the copied probe: prints the priority class Windows gave it.
#[test]
#[ignore = "helper for prio_probe. Does nothing unless started by it"]
fn probe_report() {
    if std::env::var(ENV).is_err() {
        return;
    }
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetPriorityClass};
    // SAFETY: pseudo-handle of this process; no handle to any other process.
    let class = unsafe { GetPriorityClass(GetCurrentProcess()) };
    println!("PRIORITY_CLASS=0x{class:X}");
}

fn run_probe(path: &std::path::Path) -> Result<u32, String> {
    let out = Command::new(path)
        .args(["priority::probe::probe_report", "--exact", "--ignored", "--nocapture", "--test-threads=1"])
        .env(ENV, "1")
        .output()
        .map_err(|e| format!("couldn't start the probe: {e}"))?;
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find_map(|l| l.trim().strip_prefix("PRIORITY_CLASS=0x"))
        .and_then(|h| u32::from_str_radix(h.trim(), 16).ok())
        .ok_or_else(|| format!("the probe didn't report its priority class:\n{text}"))
}

/// Remove anything left under the probe's IFEO key that this run created.
fn cleanup(reg: &mut WinRegistry, store: &mut MemStore) {
    if remove(reg, store, PROBE_EXE).is_err() {
        let _ = forget(reg, store, PROBE_EXE, true);
    }
}

#[test]
#[ignore = "writes HKLM Image File Execution Options for warden-prio-probe.exe. Run elevated, manually"]
fn prio_probe() {
    println!("Warden priority probe: tests Windows priority behaviour only, not anti-cheat compatibility.");
    assert!(crate::util::is_admin(), "run from an elevated terminal");
    let mut reg = WinRegistry;
    let key = exe_key(PROBE_EXE);
    assert!(
        !reg.key_exists(&key).expect("read IFEO"),
        r"HKLM\{key} already exists. The probe won't touch it. Remove it yourself if it is left from an earlier run."
    );

    let dir = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target").join("prio-probe");
    std::fs::create_dir_all(&dir).expect("create target\\prio-probe");
    let probe = dir.join(PROBE_EXE);
    std::fs::copy(std::env::current_exe().expect("current exe"), &probe).expect("copy probe");

    let mut store = MemStore::default();
    let result = (|| -> Result<(), String> {
        let before = run_probe(&probe)?;
        println!("without an entry: 0x{before:X}");
        if before != NORMAL_PRIORITY_CLASS {
            return Err(format!("expected Normal (0x20) before any change, got 0x{before:X}"));
        }
        for (p, want) in
            [(GamePriority::High, HIGH_PRIORITY_CLASS), (GamePriority::AboveNormal, ABOVE_NORMAL_PRIORITY_CLASS)]
        {
            set(&mut reg, &mut store, PROBE_EXE, p)?;
            let got = run_probe(&probe)?;
            println!("{} (CpuPriorityClass = {}): 0x{got:X}", p.label(), p.value());
            if got != want {
                return Err(format!("{}: expected 0x{want:X}, got 0x{got:X}", p.label()));
            }
        }
        remove(&mut reg, &mut store, PROBE_EXE)?;
        if reg.key_exists(&key)? {
            return Err(format!(r"HKLM\{key} still exists after removal"));
        }
        let after = run_probe(&probe)?;
        println!("after removal: 0x{after:X}");
        if after != NORMAL_PRIORITY_CLASS {
            return Err(format!("expected Normal after removal, got 0x{after:X}"));
        }
        Ok(())
    })();

    cleanup(&mut reg, &mut store);
    let _ = std::fs::remove_file(&probe);
    let left = reg.key_exists(&key).unwrap_or(true)
        || reg.read_value(&perf_key(PROBE_EXE), CPU_PRIORITY).map(|v| v.is_some()).unwrap_or(true);
    assert!(!left, r"cleanup incomplete: check HKLM\{IFEO}\{PROBE_EXE}");
    result.unwrap();
    println!("PASS: High and Above normal applied at start. Everything removed.");
}
