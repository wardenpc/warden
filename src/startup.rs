//! Startup app manager using Windows' own StartupApproved switches (what Task
//! Manager uses). Run entries / shortcuts are never deleted or rewritten.
//!
//! Enabled state lives in `...\Explorer\StartupApproved\{Run,Run32,StartupFolder}`
//! as a REG_BINARY per entry: missing = enabled, first byte even = enabled,
//! odd = disabled. Before Warden writes a switch, the original value (or its
//! absence) is saved once in backup.json (`extras["startup_approved:<id>"]`).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use winreg::enums::*;
use winreg::RegKey;

use crate::backup::Backup;
use crate::history::{self, ChangeKind};
use crate::util;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupLocation {
    RunUser,
    RunMachine,
    RunMachine32,
    FolderUser,
    FolderCommon,
}

impl StartupLocation {
    pub fn label(&self) -> &'static str {
        match self {
            StartupLocation::RunUser => "Registry (current user)",
            StartupLocation::RunMachine => "Registry (all users)",
            StartupLocation::RunMachine32 => "Registry (all users, 32-bit)",
            StartupLocation::FolderUser => "Startup folder (current user)",
            StartupLocation::FolderCommon => "Startup folder (all users)",
        }
    }
}

#[derive(Clone, Debug)]
pub struct StartupEntry {
    /// Stable key: "<location>|<value or file name>".
    pub id: String,
    pub name: String,
    pub command: String,
    pub exe_path: Option<String>,
    pub location: StartupLocation,
    pub enabled: bool,
    /// None = could not determine.
    pub exe_exists: Option<bool>,
    /// Why Warden refuses to turn it off (security, anti-cheat, Windows component).
    pub protected: Option<&'static str>,
    /// Why the entry is uncertain (unparseable command, missing file, ...).
    pub uncertain: Option<String>,
    pub needs_admin: bool,
}

impl StartupEntry {
    /// Why Warden won't turn this entry off. One that is off already can be
    /// turned on again.
    pub fn keeps_on(&self) -> Option<&'static str> {
        self.protected.filter(|_| self.enabled)
    }
}

// ---------------------------------------------------------------------------
// Locations
// ---------------------------------------------------------------------------

const ALL_LOCATIONS: [StartupLocation; 5] = [
    StartupLocation::RunUser,
    StartupLocation::RunMachine,
    StartupLocation::RunMachine32,
    StartupLocation::FolderUser,
    StartupLocation::FolderCommon,
];

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_WOW: &str = r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const EXTRA_PREFIX: &str = "startup_approved:";
/// The state Warden set last ("1" enabled, "0" disabled), so History's undo
/// can tell a later change in Task Manager or Settings (audit C3).
const WRITTEN_PREFIX: &str = "startup_written:";

/// Pure (tested): was the entry switched since Warden set it? Only the
/// enabled state counts (Windows rewrites the timestamp bytes).
fn changed_since_write(written: Option<&str>, current: Option<&[u8]>) -> bool {
    let now = current.is_none_or(approved_enabled);
    match written {
        Some("1") => !now,
        Some("0") => now,
        _ => false, // no record (older backup): undo works as before
    }
}

impl StartupLocation {
    fn code(&self) -> &'static str {
        match self {
            StartupLocation::RunUser => "RunUser",
            StartupLocation::RunMachine => "RunMachine",
            StartupLocation::RunMachine32 => "RunMachine32",
            StartupLocation::FolderUser => "FolderUser",
            StartupLocation::FolderCommon => "FolderCommon",
        }
    }

    fn from_code(s: &str) -> Option<Self> {
        ALL_LOCATIONS.iter().copied().find(|l| l.code() == s)
    }

    fn is_machine(&self) -> bool {
        matches!(self, StartupLocation::RunMachine | StartupLocation::RunMachine32 | StartupLocation::FolderCommon)
    }

    fn hive(&self) -> RegKey {
        if self.is_machine() {
            RegKey::predef(HKEY_LOCAL_MACHINE)
        } else {
            RegKey::predef(HKEY_CURRENT_USER)
        }
    }

    /// StartupApproved subkey holding this location's switches.
    fn approved_path(&self) -> String {
        let leaf = match self {
            StartupLocation::RunUser | StartupLocation::RunMachine => "Run",
            StartupLocation::RunMachine32 => "Run32",
            StartupLocation::FolderUser | StartupLocation::FolderCommon => "StartupFolder",
        };
        format!(r"{APPROVED}\{leaf}")
    }

    fn folder(&self) -> Option<PathBuf> {
        match self {
            StartupLocation::FolderUser => std::env::var_os("APPDATA")
                .map(|b| PathBuf::from(b).join(r"Microsoft\Windows\Start Menu\Programs\Startup")),
            // The all-users folder is read (and its entries switched) with
            // administrator rights, so it comes from Windows' known-folder
            // list (machine-wide), never from %ProgramData%, which any
            // program the user runs can redirect.
            StartupLocation::FolderCommon => {
                crate::util::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_CommonStartup)
            }
            _ => None,
        }
    }
}

fn make_id(loc: StartupLocation, name: &str) -> String {
    format!("{}|{name}", loc.code())
}

fn split_id(id: &str) -> Option<(StartupLocation, &str)> {
    let (code, name) = id.split_once('|')?;
    Some((StartupLocation::from_code(code)?, name))
}

/// True for an entry of all users (machine-wide), which needs administrator
/// rights; false for the user's own entries and for ids that don't parse.
pub fn is_machine_id(id: &str) -> bool {
    split_id(id).is_some_and(|(loc, name)| loc.is_machine() && !name.is_empty())
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

/// StartupApproved REG_BINARY → enabled? First byte even = enabled (0x02, 0x06),
/// odd = disabled (0x03, 0x07, ...). Empty is treated as enabled.
fn approved_enabled(bytes: &[u8]) -> bool {
    bytes.first().is_none_or(|b| b % 2 == 0)
}

/// 12-byte StartupApproved value as Task Manager writes it.
fn approved_bytes(enabled: bool, filetime: u64) -> Vec<u8> {
    let mut v = vec![if enabled { 0x02 } else { 0x03 }, 0, 0, 0];
    if enabled {
        v.extend_from_slice(&[0u8; 8]);
    } else {
        v.extend_from_slice(&filetime.to_le_bytes());
    }
    v
}

/// Backup encoding: "absent" or "hex:<bytes>".
fn encode_original(v: Option<&[u8]>) -> String {
    match v {
        None => "absent".into(),
        Some(b) => format!("hex:{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>()),
    }
}

/// Outer None = not decodable; Some(None) = value did not exist.
fn decode_original(s: &str) -> Option<Option<Vec<u8>>> {
    if s == "absent" {
        return Some(None);
    }
    let hex = s.strip_prefix("hex:")?;
    if hex.len() % 2 != 0 {
        return None;
    }
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()
        .map(Some)
}

fn describe_state(v: Option<&[u8]>) -> String {
    match v {
        None => "Enabled (no StartupApproved value)".into(),
        Some(b) => {
            let state = if approved_enabled(b) { "Enabled" } else { "Disabled" };
            let hex: Vec<String> = b.iter().take(4).map(|x| format!("{x:02X}")).collect();
            format!("{state} (StartupApproved {}{})", hex.join(" "), if b.len() > 4 { " ..." } else { "" })
        }
    }
}

/// Store the original value only if none is stored yet (first write wins).
/// Returns true if it was stored now.
fn backup_original_once(
    extras: &mut std::collections::HashMap<String, String>,
    id: &str,
    original: Option<&[u8]>,
) -> bool {
    let key = format!("{EXTRA_PREFIX}{id}");
    if extras.contains_key(&key) {
        return false;
    }
    extras.insert(key, encode_original(original));
    true
}

/// Expand %VAR% references with `lookup`; unknown variables are left as-is.
fn expand_env_with(s: &str, lookup: impl Fn(&str) -> Option<String>) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) if end > 0 => {
                let name = &after[..end];
                match lookup(name) {
                    Some(v) if !name.contains(char::is_whitespace) => out.push_str(&v),
                    _ => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            _ => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn expand_env(s: &str) -> String {
    expand_env_with(s, |n| std::env::var(n).ok())
}

/// Program path from a Run command line: the quoted path, else everything up to
/// and including the first ".exe", else the first whitespace-separated token.
fn parse_command(cmd: &str) -> Option<String> {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return None;
    }
    if let Some(rest) = cmd.strip_prefix('"') {
        let end = rest.find('"').unwrap_or(rest.len());
        let p = rest[..end].trim();
        return (!p.is_empty()).then(|| p.to_string());
    }
    let lower = cmd.to_ascii_lowercase();
    if let Some(i) = lower.find(".exe") {
        let end = i + 4;
        // Only accept if ".exe" ends a token (not e.g. "foo.exelike").
        if lower[end..].chars().next().is_none_or(|c| c.is_whitespace() || c == ',' || c == '"') {
            return Some(cmd[..end].to_string());
        }
    }
    cmd.split_whitespace().next().map(str::to_string)
}

/// For "rundll32.exe some.dll,Entry" commands: the DLL part.
fn rundll_target(cmd: &str, exe: &str) -> Option<String> {
    let file = Path::new(exe).file_name()?.to_string_lossy().to_ascii_lowercase();
    if file != "rundll32.exe" && file != "rundll32" {
        return None;
    }
    let trimmed = cmd.trim();
    let after = if let Some(rest) = trimmed.strip_prefix('"') {
        rest.split_once('"').map(|(_, r)| r)?
    } else {
        let lower = trimmed.to_ascii_lowercase();
        let i = lower.find("rundll32")?;
        let tail = &trimmed[i..];
        tail.split_once(char::is_whitespace).map(|(_, r)| r)?
    };
    let target = after.trim().split(',').next()?.trim().trim_matches('"');
    (!target.is_empty()).then(|| target.to_string())
}

/// True if `needle` occurs in `hay` with non-alphanumeric characters (or the
/// string edges) on both sides.
fn contains_word(hay: &str, needle: &str) -> bool {
    let mut from = 0;
    while let Some(pos) = hay[from..].find(needle) {
        let s = from + pos;
        let e = s + needle.len();
        let before_ok = hay[..s].chars().next_back().is_none_or(|c| !c.is_alphanumeric());
        let after_ok = hay[e..].chars().next().is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        from = s + needle.len().max(1);
    }
    false
}

const SECURITY: &str = "Security software";
const ANTI_CHEAT: &str = "Anti-cheat";
const WINDOWS: &str = "Windows component";

/// (substring needles, whole-word needles, reason). Matching is case-insensitive.
const PROTECTED: &[(&[&str], &[&str], &str)] = &[
    (
        &[
            "securityhealth",
            "windows defender",
            "msmpeng",
            "msascui",
            "windows security",
            "windowsdefender",
            "avast",
            "avgui",
            "avg antivirus",
            "bitdefender",
            "kaspersky",
            "norton",
            "mcafee",
            "malwarebytes",
            "mbamtray",
            "sophos",
            "trend micro",
            "trendmicro",
            "webroot",
            "wrsa.exe",
            "sentinelone",
            "sentinel agent",
            "crowdstrike",
            "csfalcon",
            "eset security",
            "eset nod32",
            "f-secure",
            "panda security",
            "avira",
            "comodo",
            "zonealarm",
            "emsisoft",
            "gdata",
            "g data",
            "qhsafetray",
            "360 total security",
            "\\360\\total security\\",
            "totalav",
            "spideragent",
            "\\drweb\\",
            "k7tsecurity",
            "k7 computing",
            "sbamtray",
            "quick heal",
        ],
        &["avg", "eset", "egui", "ekrn", "sentinel", "vipre"],
        SECURITY,
    ),
    (
        &[
            "riot vanguard",
            "vgtray",
            "easyanticheat",
            "easy anti-cheat",
            "battleye",
            "beservice",
            "faceit",
            "punkbuster",
            "pnkbstr",
            "nprotect",
            "gameguard",
            "xigncode",
            "esea client",
            "eseaclient",
            "equ8",
            "ricochet",
        ],
        &["vgc", "vanguard", "esea", "mrac"],
        ANTI_CHEAT,
    ),
    (&["ctfmon", "userinit", "\\windows\\explorer.exe", "rthdvcpl"], &[], WINDOWS),
];

pub fn protected_reason(name: &str, command: &str) -> Option<&'static str> {
    let hay = format!("{} {}", name.to_lowercase(), command.to_lowercase());
    PROTECTED.iter().find_map(|(subs, words, reason)| {
        let hit = subs.iter().any(|n| hay.contains(n)) || words.iter().any(|w| contains_word(&hay, w));
        hit.then_some(*reason)
    })
}

/// A short note for well-known entries people often ask about, shown on hover
/// in Startup apps and before one is turned off. Matched on the program's file
/// name only.
pub fn known_note(e: &StartupEntry) -> Option<&'static str> {
    let path = e.exe_path.as_deref().unwrap_or(&e.command);
    let file = path.trim().trim_matches('"').rsplit(['\\', '/']).next().unwrap_or("").to_lowercase();
    let file = file.split_whitespace().next().unwrap_or("").trim_matches('"');
    match file {
        "onedrive.exe" => Some(
            "OneDrive. Turning this off only stops it opening with Windows: your files stay where they are, \
             and syncing pauses until you open OneDrive yourself.",
        ),
        "msedge.exe" => Some(
            "Microsoft Edge starting in the background so it opens faster (Startup boost). Turning it off is \
             safe. Edge has its own switch, under Settings > System and performance > Startup boost, and may \
             turn this entry back on while that is on.",
        ),
        "rtkauduservice64.exe" => Some(
            "Realtek audio. With this off, headphone detection, microphone effects and the Realtek Audio Console \
             may stop working.",
        ),
        _ => None,
    }
}

/// Resolve a bare program name (no directory) against the Windows folders.
fn resolve_bare(exe: &str) -> Option<PathBuf> {
    let root = std::env::var_os("SystemRoot").map(PathBuf::from)?;
    let mut name = exe.to_string();
    if Path::new(&name).extension().is_none() {
        name.push_str(".exe");
    }
    [root.join("System32"), root.clone()].into_iter().map(|d| d.join(&name)).find(|p| p.exists())
}

// ---------------------------------------------------------------------------
// Enumeration (read-only)
// ---------------------------------------------------------------------------

fn decode_reg_string(raw: &winreg::RegValue) -> Option<String> {
    match raw.vtype {
        REG_SZ | REG_EXPAND_SZ => {
            let words: Vec<u16> =
                raw.bytes.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            let end = words.iter().position(|&w| w == 0).unwrap_or(words.len());
            Some(String::from_utf16_lossy(&words[..end]))
        }
        _ => None,
    }
}

fn open_flags(loc: StartupLocation) -> u32 {
    if loc.is_machine() {
        KEY_READ | KEY_WOW64_64KEY
    } else {
        KEY_READ
    }
}

/// Raw StartupApproved value for `name`. Ok(None) if missing.
fn read_approved(loc: StartupLocation, name: &str) -> Result<Option<Vec<u8>>, String> {
    let path = loc.approved_path();
    let key = match loc.hive().open_subkey_with_flags(&path, open_flags(loc)) {
        Ok(k) => k,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{path}: {e}")),
    };
    match key.get_raw_value(name) {
        Ok(v) => Ok(Some(v.bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{path}\\{name}: {e}")),
    }
}

/// (value/file name, command) pairs for a location.
fn raw_items(loc: StartupLocation) -> Vec<(String, String)> {
    match loc {
        StartupLocation::FolderUser | StartupLocation::FolderCommon => {
            let Some(dir) = loc.folder() else { return Vec::new() };
            let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
            rd.flatten()
                .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
                .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path().display().to_string()))
                .filter(|(n, _)| !n.eq_ignore_ascii_case("desktop.ini"))
                .collect()
        }
        _ => {
            let path = if loc == StartupLocation::RunMachine32 { RUN_WOW } else { RUN };
            let Ok(key) = loc.hive().open_subkey_with_flags(path, open_flags(loc)) else {
                return Vec::new();
            };
            key.enum_values()
                .flatten()
                .filter(|(n, _)| !n.is_empty())
                .map(|(n, v)| {
                    let cmd = decode_reg_string(&v).unwrap_or_default();
                    (n, cmd)
                })
                .collect()
        }
    }
}

fn build_entry(loc: StartupLocation, value_name: &str, command: &str) -> StartupEntry {
    let folder = matches!(loc, StartupLocation::FolderUser | StartupLocation::FolderCommon);
    let display_name = if folder {
        Path::new(value_name)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| value_name.to_string())
    } else {
        value_name.to_string()
    };

    let mut uncertain = None;
    let (exe_path, exe_exists) = if folder {
        let is_lnk = value_name.to_ascii_lowercase().ends_with(".lnk");
        if is_lnk {
            uncertain = Some("Shortcut target not resolved".to_string());
            (None, None)
        } else {
            (Some(command.to_string()), Some(Path::new(command).exists()))
        }
    } else {
        match parse_command(&expand_env(command)) {
            None => {
                uncertain = Some("Could not parse the command line".to_string());
                (None, None)
            }
            Some(exe) => {
                let p = Path::new(&exe);
                let has_dir = p.parent().is_some_and(|d| !d.as_os_str().is_empty());
                let (path, exists) = if has_dir {
                    let e = p.exists();
                    (exe.clone(), Some(e))
                } else {
                    match resolve_bare(&exe) {
                        Some(r) => (r.display().to_string(), Some(true)),
                        None => (exe.clone(), None),
                    }
                };
                if exists == Some(false) {
                    uncertain =
                        Some("Program file not found (the entry may be left over from an uninstalled app)".into());
                } else if exists.is_none() {
                    uncertain = Some("Program location could not be determined".into());
                }
                if let Some(dll) = rundll_target(&expand_env(command), &exe) {
                    uncertain = Some(format!("Runs a DLL through rundll32: {dll}"));
                }
                (Some(path), exists)
            }
        }
    };

    let enabled = match read_approved(loc, value_name) {
        Ok(v) => v.as_deref().is_none_or(approved_enabled),
        Err(e) => {
            uncertain.get_or_insert(format!("Could not read the enabled state: {e}"));
            true
        }
    };

    StartupEntry {
        id: make_id(loc, value_name),
        name: display_name.clone(),
        command: command.to_string(),
        exe_path,
        location: loc,
        enabled,
        exe_exists,
        protected: protected_reason(&format!("{display_name} {value_name}"), command),
        uncertain,
        needs_admin: loc.is_machine(),
    }
}

/// Like `list`, but fails if a startup location exists and could not be read
/// (a missing key/folder is normal and not an error). Used where an empty
/// result must not be mistaken for "no startup apps" (Competitive Readiness).
pub fn list_checked() -> Result<Vec<StartupEntry>, String> {
    for loc in ALL_LOCATIONS {
        let readable = match loc {
            StartupLocation::FolderUser | StartupLocation::FolderCommon => match loc.folder() {
                Some(dir) => match std::fs::read_dir(&dir) {
                    Ok(_) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                },
                None => Ok(()),
            },
            _ => {
                let path = if loc == StartupLocation::RunMachine32 { RUN_WOW } else { RUN };
                match loc.hive().open_subkey_with_flags(path, open_flags(loc)) {
                    Ok(_) => Ok(()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                    Err(e) => Err(e),
                }
            }
        };
        if let Err(e) = readable {
            return Err(format!("Could not read startup location {}: {e}", loc.label()));
        }
    }
    Ok(list())
}

/// Blocking (fast, registry + folder reads).
pub fn list() -> Vec<StartupEntry> {
    let mut out: Vec<StartupEntry> = ALL_LOCATIONS
        .iter()
        .flat_map(|&loc| raw_items(loc).into_iter().map(move |(name, cmd)| build_entry(loc, &name, &cmd)))
        .collect();
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.id.cmp(&b.id)));
    out
}

// ---------------------------------------------------------------------------
// Changes
// ---------------------------------------------------------------------------

fn filetime_now() -> u64 {
    use windows_sys::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
    // SAFETY: plain out-struct.
    let ft = unsafe {
        let mut ft = std::mem::zeroed();
        GetSystemTimeAsFileTime(&mut ft);
        ft
    };
    let ft: windows_sys::Win32::Foundation::FILETIME = ft;
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Write (Some) or delete (None) the StartupApproved value. Never touches the
/// Run value or the shortcut itself.
fn write_approved(loc: StartupLocation, name: &str, value: Option<&[u8]>) -> Result<(), String> {
    let path = loc.approved_path();
    let flags = KEY_READ | KEY_WRITE | if loc.is_machine() { KEY_WOW64_64KEY } else { 0 };
    match value {
        Some(bytes) => {
            let (key, _) = loc.hive().create_subkey_with_flags(&path, flags).map_err(|e| format!("{path}: {e}"))?;
            key.set_raw_value(name, &winreg::RegValue { bytes: bytes.to_vec(), vtype: REG_BINARY })
                .map_err(|e| format!("{path}\\{name}: {e}"))
        }
        None => {
            let key = match loc.hive().open_subkey_with_flags(&path, flags) {
                Ok(k) => k,
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("{path}: {e}")),
            };
            match key.delete_value(name) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
                Err(e) => Err(format!("{path}\\{name}: {e}")),
            }
        }
    }
}

fn require_rights(loc: StartupLocation) -> Result<(), String> {
    if loc.is_machine() && !util::is_admin() {
        Err("Administrator rights required for startup entries of all users".into())
    } else if !loc.is_machine() && util::runs_as_other_account() {
        // C9: these are the running account's entries, not the signed-in user's.
        Err(util::OTHER_ACCOUNT.into())
    } else {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn require_rights_for_test(id: &str) -> Result<(), String> {
    require_rights(split_id(id).ok_or("bad id")?.0)
}

/// Startup entry ids that have a backed-up original StartupApproved value.
pub(crate) fn backed_up_ids(b: &Backup) -> Vec<String> {
    b.extras.keys().filter_map(|k| k.strip_prefix(EXTRA_PREFIX).map(str::to_string)).collect()
}

/// The stored original for `id`, if any. Err if the stored value is corrupt.
fn stored_original(b: &Backup, id: &str) -> Result<Option<Option<Vec<u8>>>, String> {
    match b.extras.get(&format!("{EXTRA_PREFIX}{id}")) {
        None => Ok(None),
        Some(s) => decode_original(s)
            .map(Some)
            .ok_or_else(|| "The saved original startup state is unreadable. Not changing it".into()),
    }
}

/// Enable/disable via StartupApproved; backs up the original value first and
/// records history. Refuses to turn off protected entries; requires admin for machine entries.
pub fn set_enabled(id: &str, enabled: bool) -> Result<(), String> {
    let (loc, value_name) = split_id(id).ok_or_else(|| format!("Invalid startup entry id '{id}'"))?;
    let entry = list()
        .into_iter()
        .find(|e| e.id == id)
        .ok_or_else(|| "Startup entry not found (it may have been removed)".to_string())?;
    if let Some(reason) = entry.keeps_on().filter(|_| !enabled) {
        return Err(format!("Warden does not change startup entries of {} ({reason})", entry.name));
    }
    require_rights(loc)?;

    let mut b = Backup::load();
    let original = stored_original(&b, id)?;

    // Returning to the original state: restore the exact original bytes.
    if let Some(orig) = &original {
        if orig.as_deref().is_none_or(approved_enabled) == enabled {
            return restore_with(loc, value_name, id, &mut b, orig.clone());
        }
    }

    let current = read_approved(loc, value_name)?;
    if current.as_deref().is_none_or(approved_enabled) == enabled && original.is_none() {
        return Ok(()); // already in the requested state; nothing to change or record
    }

    // Back up the original (first write wins) and what Warden sets, and
    // persist BEFORE writing.
    let first = backup_original_once(&mut b.extras, id, current.as_deref());
    b.extras.insert(format!("{WRITTEN_PREFIX}{id}"), if enabled { "1" } else { "0" }.to_string());
    b.save()?;
    let new_bytes = approved_bytes(enabled, filetime_now());
    if let Err(e) = write_approved(loc, value_name, Some(&new_bytes)) {
        // Nothing was changed, so there is nothing to undo either.
        if first && read_approved(loc, value_name).is_ok_and(|now| now == current) {
            b.extras.remove(&format!("{EXTRA_PREFIX}{id}"));
            b.extras.remove(&format!("{WRITTEN_PREFIX}{id}"));
            let _ = b.save();
        }
        return Err(e);
    }

    let orig_desc = match &original {
        Some(o) => describe_state(o.as_deref()),
        None => describe_state(current.as_deref()),
    };
    history::record_applied(
        ChangeKind::Startup,
        id,
        &format!("Startup: {}", entry.name),
        if enabled {
            "Enabled at sign-in via Windows' StartupApproved switch (same as Task Manager)."
        } else {
            "Disabled at sign-in via Windows' StartupApproved switch (same as Task Manager). \
             The Run entry / shortcut itself is not changed."
        },
        &orig_desc,
        &describe_state(Some(&new_bytes)),
        loc.is_machine(),
        true,
    );
    Ok(())
}

fn restore_with(
    loc: StartupLocation,
    value_name: &str,
    id: &str,
    b: &mut Backup,
    original: Option<Vec<u8>>,
) -> Result<(), String> {
    let r = write_approved(loc, value_name, original.as_deref()).and_then(|()| {
        b.extras.remove(&format!("{EXTRA_PREFIX}{id}"));
        b.extras.remove(&format!("{WRITTEN_PREFIX}{id}"));
        b.save()
    });
    history::record_restore(ChangeKind::Startup, id, &r);
    r
}

/// C3: the entry was switched after Warden's change: keep it as it is, stop
/// managing it, and say so.
fn keep_changed(id: &str, b: &mut Backup) -> Result<(), String> {
    b.extras.remove(&format!("{EXTRA_PREFIX}{id}"));
    b.extras.remove(&format!("{WRITTEN_PREFIX}{id}"));
    let r = b.save().and(Err(
        "This startup entry was switched after Warden's change (for example in Task Manager), so Warden left it as \
         it is."
            .to_string(),
    ));
    history::record_restore(ChangeKind::Startup, id, &r);
    r
}

/// Put the original StartupApproved value back exactly (or delete it if it did
/// not exist) and clear the backup. Used by history undo.
pub(crate) fn restore_original(id: &str) -> Result<(), String> {
    type Prepared = (StartupLocation, String, Backup, Option<Vec<u8>>);
    let prepared = (|| -> Result<Prepared, String> {
        let (loc, value_name) = split_id(id).ok_or_else(|| format!("Invalid startup entry id '{id}'"))?;
        require_rights(loc)?;
        let b = Backup::load();
        // Damaged or unusable backup: its record may just be unreadable.
        if let Some(reason) = b.restore_blocker() {
            return Err(reason);
        }
        let orig = stored_original(&b, id)?.ok_or_else(|| "No Warden backup for this startup entry".to_string())?;
        Ok((loc, value_name.to_string(), b, orig))
    })();
    match prepared {
        Ok((loc, name, mut b, orig)) => {
            let written = b.extras.get(&format!("{WRITTEN_PREFIX}{id}")).cloned();
            match read_approved(loc, &name) {
                // `orig`: already as it was, or the change was cut off before it was made.
                Ok(current) if current != orig && changed_since_write(written.as_deref(), current.as_deref()) => {
                    keep_changed(id, &mut b)
                }
                _ => restore_with(loc, &name, id, &mut b, orig),
            }
        }
        Err(e) => {
            let r = Err(e);
            history::record_restore(ChangeKind::Startup, id, &r);
            r
        }
    }
}

/// What the clean migration does with a per-user startup record of a Warden
/// version before 0.7.0 (`crate::legacy`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum OlderStartupPlan {
    /// Put the switch back: `Some(bytes)` to write, `None` to remove the value.
    Restore { enabled: bool, value: Option<Vec<u8>> },
    /// Switched since Warden's change (Task Manager, Settings): keep it.
    Changed,
    /// The record can't be read.
    Unreadable,
}

/// Pure (tested): Warden only ever recorded an entry when it switched it, so
/// the state Warden set is the opposite of the recorded original. The switch
/// is put back only while it is still in that state; the bytes written are
/// Warden's own (never the record's), with the original enabled state.
pub(crate) fn older_startup_plan(recorded: &str, current: Option<&[u8]>, filetime: u64) -> OlderStartupPlan {
    let Some(original) = decode_original(recorded) else {
        return OlderStartupPlan::Unreadable;
    };
    let was_enabled = original.as_deref().is_none_or(approved_enabled);
    let now_enabled = current.is_none_or(approved_enabled);
    if now_enabled == was_enabled {
        return OlderStartupPlan::Changed;
    }
    let value = original.map(|_| approved_bytes(was_enabled, filetime));
    OlderStartupPlan::Restore { enabled: was_enabled, value }
}

/// Clean migration, before the user chooses: what restoring one per-user
/// startup switch from an older record would do (reads only). `Ok((now,
/// would set, note))`, or the outcome when nothing would be written.
pub(crate) fn older_record_preview_user(
    id: &str,
    recorded: &str,
) -> Result<(String, String, String), crate::legacy::Outcome> {
    older_record_preview_user_as(id, recorded, crate::util::runs_as_other_account())
}

/// [`older_record_preview_user`]. `other_account`: Warden runs as another
/// account than the one signed in. Then the restore is refused (the switch
/// is that account's, not the user's), so it isn't offered either.
pub(crate) fn older_record_preview_user_as(
    id: &str,
    recorded: &str,
    other_account: bool,
) -> Result<(String, String, String), crate::legacy::Outcome> {
    use crate::legacy::Outcome;
    let Some((loc, name)) = split_id(id) else {
        return Err(Outcome::LeftUnverifiable("the older record doesn't name a startup entry Warden knows".into()));
    };
    if loc.is_machine() || name.is_empty() {
        return Err(Outcome::LeftUnverifiable("not a per-user startup entry".into()));
    }
    if other_account {
        return Err(Outcome::Failed(crate::util::OTHER_ACCOUNT.into()));
    }
    let current = read_approved(loc, name).map_err(Outcome::Failed)?;
    let state = |on: bool| if on { "starts with Windows" } else { "doesn't start with Windows" }.to_string();
    let now = state(current.as_deref().is_none_or(approved_enabled));
    match older_startup_plan(recorded, current.as_deref(), filetime_now()) {
        OlderStartupPlan::Restore { enabled, .. } => Ok((now, state(enabled), String::new())),
        OlderStartupPlan::Changed => Err(Outcome::LeftChanged(format!(
            "{now} now: it was switched after Warden's change (for example in Task Manager), so Warden leaves it"
        ))),
        OlderStartupPlan::Unreadable => Err(Outcome::LeftUnverifiable(
            "the older record is unreadable, so Warden leaves this entry as it is".into(),
        )),
    }
}

/// Clean migration: restore one per-user startup switch from an older
/// record, then read it back. All-users entries are never changed this way.
pub(crate) fn older_record_restore_user(id: &str, recorded: &str) -> crate::legacy::Outcome {
    use crate::legacy::Outcome;
    let Some((loc, name)) = split_id(id) else {
        return Outcome::LeftUnverifiable("the older record doesn't name a startup entry Warden knows".into());
    };
    if loc.is_machine() || name.is_empty() {
        return Outcome::LeftUnverifiable("not a per-user startup entry".into());
    }
    let current = match read_approved(loc, name) {
        Ok(c) => c,
        Err(e) => return Outcome::Failed(e),
    };
    match older_startup_plan(recorded, current.as_deref(), filetime_now()) {
        OlderStartupPlan::Unreadable => {
            Outcome::LeftUnverifiable("the older record is unreadable, so Warden left this entry as it is".into())
        }
        OlderStartupPlan::Changed => Outcome::LeftChanged(
            "it was switched after Warden's change (for example in Task Manager), so Warden left it as it is".into(),
        ),
        OlderStartupPlan::Restore { enabled, value } => {
            if let Err(e) = write_approved(loc, name, value.as_deref()) {
                return Outcome::Failed(e);
            }
            match read_approved(loc, name) {
                Ok(now) if now.as_deref().is_none_or(approved_enabled) == enabled => Outcome::Restored(
                    if enabled { "starts with Windows again" } else { "doesn't start with Windows, as before" }.into(),
                ),
                Ok(_) => Outcome::Failed("Windows reports a different state after the change".into()),
                Err(e) => Outcome::Failed(e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn known_notes_match_the_program_file_name_only() {
        let entry = |exe: Option<&str>, command: &str| StartupEntry {
            id: "x".into(),
            name: "x".into(),
            command: command.into(),
            exe_path: exe.map(String::from),
            location: StartupLocation::RunUser,
            enabled: true,
            exe_exists: Some(true),
            protected: None,
            uncertain: None,
            needs_admin: false,
        };
        let od = entry(Some(r"C:\Users\a\AppData\Local\Microsoft\OneDrive\OneDrive.exe"), "");
        assert!(known_note(&od).unwrap().starts_with("OneDrive."));
        let edge = entry(None, r#""C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe" --no-startup-window"#);
        assert!(known_note(&edge).unwrap().contains("Startup boost"));
        let realtek = entry(None, r#""C:\Windows\System32\RtkAudUService64.exe" -background"#);
        assert!(known_note(&realtek).unwrap().contains("may stop working"));
        assert!(known_note(&entry(Some(r"C:\Tools\notonedrive.exe"), "")).is_none());
        assert!(known_note(&entry(Some(r"C:\OneDrive.exe.bak\other.exe"), "")).is_none());
    }

    use super::*;
    use std::collections::HashMap;

    /// The all-users Startup folder comes from Windows (the machine-wide
    /// ProgramData), not from the %ProgramData% variable.
    #[test]
    fn the_all_users_startup_folder_comes_from_windows() {
        let pd = crate::util::known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_ProgramData).unwrap();
        let f = StartupLocation::FolderCommon.folder().unwrap();
        let want = pd.join(r"Microsoft\Windows\Start Menu\Programs\StartUp");
        assert!(f.to_string_lossy().eq_ignore_ascii_case(&want.to_string_lossy()), "{f:?} vs {want:?}");
    }

    #[test]
    fn older_startup_records_restore_only_warden_switches_with_warden_bytes() {
        // Originally enabled (absent), Warden disabled it, still disabled: remove the value.
        let disabled = approved_bytes(false, 5);
        assert_eq!(
            older_startup_plan("absent", Some(&disabled), 9),
            OlderStartupPlan::Restore { enabled: true, value: None }
        );
        // Enabled again since (Task Manager): left.
        assert_eq!(older_startup_plan("absent", None, 9), OlderStartupPlan::Changed);
        // A planted "original" with odd bytes: only the enabled state counts;
        // the bytes written are Warden's own.
        let p = older_startup_plan("hex:0201ffffffffffffffffffff", Some(&disabled), 9);
        assert_eq!(p, OlderStartupPlan::Restore { enabled: true, value: Some(approved_bytes(true, 9)) });
        assert_eq!(older_startup_plan("garbage", Some(&disabled), 9), OlderStartupPlan::Unreadable);
    }

    /// Run as another account than the one signed in, the restore of a
    /// per-user switch is refused (`legacy::Live::startup`), so the preview
    /// doesn't offer it either. Returns before any registry read.
    #[test]
    fn older_startup_preview_offers_nothing_as_another_account() {
        let r = older_record_preview_user_as("RunUser|SomeApp", "absent", true);
        assert_eq!(r, Err(crate::legacy::Outcome::Failed(crate::util::OTHER_ACCOUNT.into())));
        // An all-users id keeps its own reason.
        let r = older_record_preview_user_as("RunMachine|SomeApp", "absent", true);
        assert!(matches!(r, Err(crate::legacy::Outcome::LeftUnverifiable(_))), "{r:?}");
    }

    /// C3 for real, in Windows Sandbox only: Warden disables a throwaway
    /// HKCU Run entry, "Task Manager" enables it again, History's undo keeps
    /// it enabled. Then the ordinary path: disable, undo restores.
    #[test]
    #[ignore = "writes HKCU Run and StartupApproved; run in Windows Sandbox"]
    fn e2e_startup_undo_keeps_a_later_switch() {
        let _d = crate::util::scratch_data_dir("e2e-startup-c3");
        let hkcu = RegKey::predef(HKEY_CURRENT_USER);
        let (run, _) = hkcu.create_subkey(RUN).unwrap();
        run.set_value("WardenE2E", &r"C:\Windows\System32\notepad.exe").unwrap();
        let id = "RunUser|WardenE2E";
        let state = || read_approved(StartupLocation::RunUser, "WardenE2E").unwrap();

        set_enabled(id, false).unwrap();
        assert!(!state().as_deref().is_none_or(approved_enabled), "disabled by Warden");
        write_approved(StartupLocation::RunUser, "WardenE2E", Some(&approved_bytes(true, filetime_now()))).unwrap();
        let e = restore_original(id).unwrap_err();
        assert!(e.contains("left it as it is"), "{e}");
        assert!(state().as_deref().is_none_or(approved_enabled), "the later switch is kept");
        assert!(stored_original(&Backup::load(), id).unwrap().is_none(), "no longer managed");

        set_enabled(id, false).unwrap();
        restore_original(id).unwrap();
        assert!(state().as_deref().is_none_or(approved_enabled), "restored to enabled");

        let _ = run.delete_value("WardenE2E");
        let _ = write_approved(StartupLocation::RunUser, "WardenE2E", None);
    }

    #[test]
    fn entry_switched_after_warden_is_detected_by_state_only() {
        let off = approved_bytes(false, 1);
        let on_later = approved_bytes(true, 999);
        // Warden disabled it; still disabled (any timestamp): not changed.
        assert!(!changed_since_write(Some("0"), Some(&approved_bytes(false, 5))));
        // Re-enabled in Task Manager (or the value deleted = enabled): changed.
        assert!(changed_since_write(Some("0"), Some(&on_later)));
        assert!(changed_since_write(Some("0"), None));
        // Warden enabled it; disabled since: changed.
        assert!(changed_since_write(Some("1"), Some(&off)));
        assert!(!changed_since_write(Some("1"), None));
        // No record (backup from an older version): never "changed".
        assert!(!changed_since_write(None, Some(&on_later)));
    }

    #[test]
    fn approved_bytes_semantics() {
        assert!(approved_enabled(&[]));
        assert!(approved_enabled(&[0x02, 0, 0, 0]));
        assert!(approved_enabled(&[0x06, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8]));
        assert!(!approved_enabled(&[0x03, 0, 0, 0]));
        assert!(!approved_enabled(&[0x07]));
        assert!(!approved_enabled(&[0x01]));

        let d = approved_bytes(false, 0x0102_0304_0506_0708);
        assert_eq!(d.len(), 12);
        assert_eq!(&d[..4], &[0x03, 0, 0, 0]);
        assert_eq!(&d[4..], &[8, 7, 6, 5, 4, 3, 2, 1]);
        assert!(!approved_enabled(&d));
        let e = approved_bytes(true, 123);
        assert_eq!(e, vec![0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(approved_enabled(&e));
    }

    #[test]
    fn original_encoding_roundtrip_and_first_write_wins() {
        assert_eq!(decode_original(&encode_original(None)), Some(None));
        let b = [0x03u8, 0, 0, 0, 0xAB, 0xCD];
        assert_eq!(decode_original(&encode_original(Some(&b))), Some(Some(b.to_vec())));
        assert_eq!(decode_original("hex:0"), None);
        assert_eq!(decode_original("garbage"), None);

        let mut extras = HashMap::new();
        assert!(backup_original_once(&mut extras, "RunUser|X", None));
        assert!(!backup_original_once(&mut extras, "RunUser|X", Some(&[0x03])));
        assert_eq!(extras["startup_approved:RunUser|X"], "absent");
        let b = Backup { extras, ..Default::default() };
        assert_eq!(backed_up_ids(&b), vec!["RunUser|X".to_string()]);
    }

    #[test]
    fn id_roundtrip() {
        let id = make_id(StartupLocation::RunMachine32, "Some|App");
        assert_eq!(split_id(&id), Some((StartupLocation::RunMachine32, "Some|App")));
        assert_eq!(split_id("Nope|x"), None);
        for l in ALL_LOCATIONS {
            assert!(!l.label().is_empty());
        }
    }

    #[test]
    fn command_parsing() {
        assert_eq!(
            parse_command(r#""C:\Program Files\Steam\steam.exe" -silent"#).as_deref(),
            Some(r"C:\Program Files\Steam\steam.exe")
        );
        assert_eq!(
            parse_command(r"C:\Program Files\App\app.exe --minimized /x").as_deref(),
            Some(r"C:\Program Files\App\app.exe")
        );
        assert_eq!(parse_command(r"C:\Tools\tool.EXE").as_deref(), Some(r"C:\Tools\tool.EXE"));
        assert_eq!(parse_command(r"C:\x\run.bat arg").as_deref(), Some(r"C:\x\run.bat"));
        assert_eq!(parse_command("   "), None);

        let cmd = r"rundll32.exe C:\Windows\System32\foo.dll,Start";
        let exe = parse_command(cmd).unwrap();
        assert_eq!(exe, "rundll32.exe");
        assert_eq!(rundll_target(cmd, &exe).as_deref(), Some(r"C:\Windows\System32\foo.dll"));
        let cmd2 = r#""C:\Windows\system32\RUNDLL32.EXE" "C:\a b\x.dll",Run"#;
        let exe2 = parse_command(cmd2).unwrap();
        assert_eq!(rundll_target(cmd2, &exe2).as_deref(), Some(r"C:\a b\x.dll"));
        assert_eq!(rundll_target(cmd, r"C:\x\app.exe"), None);
    }

    #[test]
    fn env_expansion() {
        let look = |n: &str| match n.to_ascii_uppercase().as_str() {
            "LOCALAPPDATA" => Some(r"C:\Users\u\AppData\Local".to_string()),
            "PROGRAMFILES" => Some(r"C:\Program Files".to_string()),
            _ => None,
        };
        assert_eq!(
            expand_env_with(r"%LOCALAPPDATA%\Discord\Update.exe --processStart Discord.exe", look),
            r"C:\Users\u\AppData\Local\Discord\Update.exe --processStart Discord.exe"
        );
        assert_eq!(expand_env_with(r"%NOPE%\a.exe", look), r"%NOPE%\a.exe");
        assert_eq!(expand_env_with("100% sure", look), "100% sure");
        let expanded = expand_env_with(r#""%ProgramFiles%\App\a.exe" /s"#, look);
        assert_eq!(parse_command(&expanded).as_deref(), Some(r"C:\Program Files\App\a.exe"));
    }

    #[test]
    fn protected_matching() {
        assert_eq!(protected_reason("SecurityHealth", r"%windir%\system32\SecurityHealthSystray.exe"), Some(SECURITY));
        assert_eq!(
            protected_reason("Riot Vanguard", r#""C:\Program Files\Riot Vanguard\vgtray.exe""#),
            Some(ANTI_CHEAT)
        );
        assert_eq!(protected_reason("FACEIT", r"C:\Program Files\FACEIT AC\faceitclient.exe"), Some(ANTI_CHEAT));
        assert_eq!(protected_reason("BEService", "x"), Some(ANTI_CHEAT));
        assert_eq!(protected_reason("ESEA Client", "x"), Some(ANTI_CHEAT));
        assert_eq!(protected_reason("Avast", "AvastUI.exe /nogui"), Some(SECURITY));
        assert_eq!(protected_reason("egui", r"C:\Program Files\ESET\ESET Security\egui.exe /hide"), Some(SECURITY));
        for (name, command) in [
            ("QHSafeTray", r#""C:\Program Files (x86)\360\Total Security\safemon\QHSafeTray.exe" /start"#),
            ("Tray", r"C:\Program Files (x86)\360\Total Security\other.exe"),
            ("TotalAV", r"C:\Program Files (x86)\TotalAV\TotalAV.exe"),
            ("SpIDerAgent", r"C:\Program Files\DrWeb\spideragent.exe"),
            ("K7", r"C:\Program Files (x86)\K7 Computing\K7TSecurity\K7TSMain.exe"),
            ("SBAMTray", r"C:\Program Files (x86)\VIPRE\SBAMTray.exe"),
            ("Quick Heal Total Security", "x"),
        ] {
            assert_eq!(protected_reason(name, command), Some(SECURITY), "{name}");
        }
        assert_eq!(protected_reason("Camera 360", r"C:\Program Files\Insta360 Studio\Insta360.exe"), None);
        assert_eq!(protected_reason("ctfmon", r"C:\Windows\system32\ctfmon.exe"), Some(WINDOWS));
        // No false positives from short needles inside other words.
        assert_eq!(protected_reason("Research Tool", r"C:\Research\tool.exe"), None);
        assert_eq!(protected_reason("Savgame Sync", r"C:\savgame\sync.exe"), None);
        assert_eq!(protected_reason("Preset Manager", r"C:\Reset\preset.exe"), None);
        assert_eq!(protected_reason("Steam", r#""C:\Program Files (x86)\Steam\steam.exe" -silent"#), None);
        assert_eq!(protected_reason("Discord", r"C:\Users\u\AppData\Local\Discord\Update.exe"), None);
    }

    #[test]
    fn state_description() {
        assert_eq!(describe_state(None), "Enabled (no StartupApproved value)");
        assert!(describe_state(Some(&[0x03, 0, 0, 0, 9, 9])).starts_with("Disabled (StartupApproved 03 00 00 00 ..."));
    }

    /// Read-only: prints the startup entries found on this PC.
    /// `cargo test live_startup_list -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_startup_list() {
        for e in list() {
            println!(
                "{:<40} {:<30} enabled={:<5} protected={:?} exists={:?} exe={:?} uncertain={:?}",
                e.name,
                e.location.label(),
                e.enabled,
                e.protected,
                e.exe_exists,
                e.exe_path,
                e.uncertain
            );
        }
    }
}
