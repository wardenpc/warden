//! Windows system file checks and repairs (v0.6, phase 5).
//!
//! Checks (change nothing, administrator rights needed by Windows):
//! - Component store: `Repair-WindowsImage -Online -CheckHealth` (seconds) or
//!   `-ScanHealth` (minutes). Its `ImageHealthState` (Healthy / Repairable /
//!   NonRepairable) is the same in every display language.
//! - System files: `sfc /verifyonly`. Its output is localized text, so Warden
//!   reads the English result and otherwise shows Windows' own words.
//!
//! Repairs (change Windows; Microsoft's order, component store first):
//! - `Repair-WindowsImage -Online -RestoreHealth -NoRestart` (DISM)
//! - `sfc /scannow`
//!
//! A repair is only offered after a check found the problem it fixes, runs
//! only with an [`Approval`] (created by the confirmation dialog) and only with
//! administrator rights. Repairs can't be undone; each is recorded in History.
//! Everything runs through [`Runner`], so tests never start these tools.

use std::time::Duration;

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Jobs and results
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Job {
    CheckStore,
    ScanStore,
    VerifyFiles,
    RepairStore,
    RepairFiles,
}

impl Job {
    #[cfg(test)]
    pub const CHECKS: [Job; 3] = [Job::CheckStore, Job::ScanStore, Job::VerifyFiles];

    /// True for the two repairs.
    pub fn changes_windows(self) -> bool {
        matches!(self, Job::RepairStore | Job::RepairFiles)
    }

    pub fn title(self) -> &'static str {
        match self {
            Job::CheckStore => "Quick component store check",
            Job::ScanStore => "Full component store scan",
            Job::VerifyFiles => "System file check",
            Job::RepairStore => "Repair the component store",
            Job::RepairFiles => "Repair system files",
        }
    }

    /// What it does, in plain words.
    pub fn explain(self) -> &'static str {
        match self {
            Job::CheckStore => {
                "Asks Windows whether its component store (the copies it repairs itself from) is already marked \
                 as damaged. Changes nothing."
            }
            Job::ScanStore => "Reads the whole component store looking for damage. Changes nothing.",
            Job::VerifyFiles => {
                "Compares protected Windows files with the component store (sfc /verifyonly). Changes nothing."
            }
            Job::RepairStore => {
                "Replaces damaged parts of the component store, downloading good copies from Windows Update \
                 (DISM /RestoreHealth). Windows files change and this can't be undone."
            }
            Job::RepairFiles => {
                "Replaces damaged protected Windows files with good copies from the component store \
                 (sfc /scannow). Windows files change and this can't be undone."
            }
        }
    }

    /// Typical duration (shown before it starts).
    pub fn typical(self) -> &'static str {
        match self {
            Job::CheckStore => "under a minute",
            Job::ScanStore => "5 to 20 minutes",
            Job::VerifyFiles => "5 to 15 minutes",
            Job::RepairStore => "10 to 30 minutes, longer on a slow connection",
            Job::RepairFiles => "10 to 20 minutes",
        }
    }

    /// Program, arguments and the time limit after which Warden stops waiting.
    pub fn command(self) -> (&'static str, Vec<String>, Duration) {
        // The state is always the last line; a repair says first whether Windows
        // needs a restart to finish it.
        let restart = match self {
            Job::RepairStore => format!("if ($r.RestartNeeded) {{ '{RESTART_LINE}' }}; "),
            _ => String::new(),
        };
        let ps = |verb: &str, mins: u64| {
            (
                "powershell.exe",
                vec![
                    "-NoProfile".into(),
                    "-NonInteractive".into(),
                    "-Command".into(),
                    // The prelude keeps a module planted in the user's own
                    // module folder from being loaded with admin rights.
                    format!(
                        "{}$ErrorActionPreference='Stop'; $ProgressPreference='SilentlyContinue'; \
                         $r = Repair-WindowsImage -Online {verb}; {restart}$r.ImageHealthState.ToString()",
                        crate::util::powershell_prelude()
                    ),
                ],
                Duration::from_secs(mins * 60),
            )
        };
        let sfc = |arg: &str, mins: u64| ("sfc.exe", vec![arg.to_string()], Duration::from_secs(mins * 60));
        match self {
            Job::CheckStore => ps("-CheckHealth", 10),
            Job::ScanStore => ps("-ScanHealth", 90),
            Job::RepairStore => ps("-RestoreHealth -NoRestart", 180),
            Job::VerifyFiles => sfc("/verifyonly", 90),
            Job::RepairFiles => sfc("/scannow", 120),
        }
    }

    fn is_store(self) -> bool {
        matches!(self, Job::CheckStore | Job::ScanStore | Job::RepairStore)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StoreHealth {
    Healthy,
    Repairable,
    NonRepairable,
}

impl StoreHealth {
    pub fn label(self) -> &'static str {
        match self {
            StoreHealth::Healthy => "No damage found",
            StoreHealth::Repairable => "Damaged, can be repaired",
            StoreHealth::NonRepairable => "Damaged, Windows can't repair it",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FilesResult {
    /// No integrity violations.
    Clean,
    /// /verifyonly found violations (nothing repaired yet).
    Violations,
    /// /scannow repaired everything it found.
    Repaired,
    /// /scannow found damage it couldn't repair.
    NotRepaired,
    /// Another repair is waiting for a restart.
    RestartFirst,
    /// The check couldn't run.
    Failed,
    /// Finished, but the (non-English) text isn't one Warden can read.
    Unknown,
}

impl FilesResult {
    pub fn label(self) -> &'static str {
        match self {
            FilesResult::Clean => "No damaged files",
            FilesResult::Violations => "Damaged files found",
            FilesResult::Repaired => "Damaged files repaired",
            FilesResult::NotRepaired => "Damaged files that couldn't be repaired",
            FilesResult::RestartFirst => "A repair is waiting for a restart",
            FilesResult::Failed => "The check couldn't run",
            FilesResult::Unknown => "Finished (see Windows' message)",
        }
    }
}

/// Raw output of a tool.
#[derive(Clone, Debug, PartialEq)]
pub struct Output {
    pub code: Option<i32>,
    pub text: String,
}

/// Printed by Warden's own script when DISM's RestartNeeded is true.
const RESTART_LINE: &str = "RestartNeeded";

/// Pure: did the store repair say Windows needs a restart to finish it?
fn restart_needed(o: &Output) -> bool {
    o.text.lines().any(|l| l.trim() == RESTART_LINE)
}

/// Pure: the ImageHealthState line PowerShell printed.
pub fn parse_store(o: &Output) -> Result<StoreHealth, String> {
    let last = o.text.lines().map(str::trim).rfind(|l| !l.is_empty()).unwrap_or("");
    match last {
        "Healthy" => Ok(StoreHealth::Healthy),
        "Repairable" => Ok(StoreHealth::Repairable),
        "NonRepairable" => Ok(StoreHealth::NonRepairable),
        _ => Err(format!("Windows didn't report a result: {}", shorten(&o.text))),
    }
}

/// Pure: classify sfc's message. English only; other languages give Unknown
/// and the message is shown as Windows wrote it.
pub fn parse_sfc(o: &Output) -> FilesResult {
    let t = o.text.to_ascii_lowercase();
    if t.contains("did not find any integrity violations") {
        FilesResult::Clean
    } else if t.contains("found corrupt files and successfully repaired") {
        FilesResult::Repaired
    } else if t.contains("found corrupt files but was unable to fix") {
        FilesResult::NotRepaired
    } else if t.contains("found integrity violations") {
        FilesResult::Violations
    } else if t.contains("system repair pending") {
        FilesResult::RestartFirst
    } else if t.contains("could not perform the requested operation")
        || t.contains("must be an administrator")
        || t.contains("could not start the repair service")
    {
        FilesResult::Failed
    } else {
        FilesResult::Unknown
    }
}

/// Pure: decode a tool's bytes. sfc writes UTF-16LE when piped; PowerShell
/// writes the console code page (ASCII for the values Warden reads).
pub fn decode(bytes: &[u8]) -> String {
    let b = bytes.strip_prefix(&[0xFF, 0xFE]).unwrap_or(bytes);
    // Text in a code page has no zero bytes. In UTF-16 the spaces, digits and
    // line ends have one, whatever the language.
    let text = if b.len() >= 4 && b.contains(&0) {
        let units: Vec<u16> = b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(b).into_owned()
    };
    // sfc redraws its progress with carriage returns: keep the final lines.
    text.split(['\r', '\n']).map(str::trim_end).filter(|l| !l.trim().is_empty()).collect::<Vec<_>>().join("\n")
}

fn shorten(s: &str) -> String {
    let s = s.trim();
    let tail: String = s.chars().rev().take(400).collect::<Vec<_>>().into_iter().rev().collect();
    if tail.len() < s.len() {
        format!("…{tail}")
    } else {
        tail
    }
}

// ---------------------------------------------------------------------------
// Saved results
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct StoreRecord {
    pub at: u64,
    pub state: Option<StoreHealth>,
    /// Set when the check itself failed (no `state`), or when a repair failed
    /// after it (`state` is still what the check found).
    #[serde(default)]
    pub error: Option<String>,
    /// True when this result comes from a repair.
    #[serde(default)]
    pub after_repair: bool,
    /// The whole store was read, not only Windows' damage mark.
    #[serde(default)]
    pub full: bool,
    /// The repair finishes at the next restart.
    #[serde(default)]
    pub restart: bool,
}

impl StoreRecord {
    /// The repair still waits for a restart. `boot`: Windows' last start.
    pub fn restart_waiting(&self, boot: i64) -> bool {
        self.restart && self.at as i64 >= boot
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FilesRecord {
    pub at: u64,
    pub result: Option<FilesResult>,
    /// Windows' message (shortened).
    #[serde(default)]
    pub message: String,
    #[serde(default)]
    pub after_repair: bool,
    /// Why a repair after this check failed (`result` is still the check's).
    #[serde(default)]
    pub error: Option<String>,
}

/// Latest results, kept in `windows-checks.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Saved {
    #[serde(default)]
    pub store: Option<StoreRecord>,
    #[serde(default)]
    pub files: Option<FilesRecord>,
}

fn saved_path() -> std::path::PathBuf {
    crate::util::data_dir().join("windows-checks.json")
}

impl Saved {
    /// The window saves the administrator helper's check results for the page.
    pub fn save_for_page(&self) -> Result<(), String> {
        if cfg!(test) {
            return Ok(());
        }
        self.save()
    }

    pub fn load() -> Saved {
        std::fs::read_to_string(saved_path())
            .ok()
            .and_then(|t| serde_json::from_str(&crate::backup::strip_bom(t)).ok())
            .unwrap_or_default()
    }

    /// These results over the saved ones. A helper only knows the checks it
    /// ran itself, so what it doesn't have stays; a store repair makes an
    /// earlier file check out of date.
    fn over(&self, page: Saved) -> Saved {
        let repaired_at = self.store.as_ref().filter(|s| s.after_repair && s.error.is_none()).map(|s| s.at);
        let files = page.files.filter(|f| repaired_at.is_none_or(|at| f.at >= at));
        Saved { store: self.store.clone().or(page.store), files: self.files.clone().or(files) }
    }

    fn save(&self) -> Result<(), String> {
        let p = saved_path();
        let json = serde_json::to_string_pretty(&self.over(Saved::load())).map_err(|e| e.to_string())?;
        crate::safe_fs::replace_file(&p, json.as_bytes()).map_err(|e| e.to_string())
    }

    pub fn store_state(&self) -> Option<StoreHealth> {
        self.store.as_ref().and_then(|s| s.state)
    }

    pub fn files_result(&self) -> Option<FilesResult> {
        self.files.as_ref().and_then(|f| f.result)
    }
}

/// Pure: the repair a check has shown to be needed, in Microsoft's order
/// (component store first, since sfc repairs from it). None when no check
/// found a repairable problem.
pub fn offer(s: &Saved) -> Option<Job> {
    match s.store_state() {
        Some(StoreHealth::Repairable) => return Some(Job::RepairStore),
        Some(StoreHealth::NonRepairable) => return None,
        _ => {}
    }
    // sfc repairs from the component store: only offered once that's known good.
    // Not again right after it couldn't repair everything (see `advice`).
    let found = s.files_result() == Some(FilesResult::Violations);
    (found && s.store_state() == Some(StoreHealth::Healthy)).then_some(Job::RepairFiles)
}

/// What to run again when the checks behind an offered repair are too old. The
/// short check comes last: the administrator helper that ran them closes after
/// a few minutes without work (`helper::IDLE_EXIT`), and the results with it.
pub fn check_again(job: Job) -> String {
    let checks = match job {
        Job::RepairStore => Job::CheckStore.title().to_string(),
        _ => format!("{}, then {}", Job::VerifyFiles.title(), Job::CheckStore.title()),
    };
    format!(
        "{} can fix this, but Warden repairs only what it has just checked itself. Run {checks}, and start the repair \
         within {} minutes.",
        job.title(),
        crate::helper::IDLE_EXIT.as_secs() / 60
    )
}

/// What is left when Windows can't repair itself.
macro_rules! in_place_repair {
    () => {
        "Microsoft's remedy is an in-place repair: reinstalling Windows over itself, which keeps your files and \
         programs. On an up-to-date Windows 11: Settings > System > Recovery > Fix problems using Windows Update. On \
         Windows 10: run setup from Microsoft's installation media and choose to keep files and apps. Don't use \
         Reset this PC: it removes your programs."
    };
}

/// Pure: what to do next when nothing can be offered yet (for the UI).
pub fn advice(s: &Saved) -> Option<&'static str> {
    if s.store_state() == Some(StoreHealth::NonRepairable) {
        return Some(concat!("Windows reports that its component store can't be repaired. ", in_place_repair!()));
    }
    if s.files_result() == Some(FilesResult::NotRepaired) && s.store_state() != Some(StoreHealth::Repairable) {
        // The quick check only reads whether damage is already marked.
        let scanned = s.store.as_ref().is_some_and(|r| r.full && r.state == Some(StoreHealth::Healthy));
        return Some(if scanned {
            concat!(
                "Windows couldn't repair every damaged file, and its component store shows no damage. Restart the PC \
                 and run the system file check again. If damage remains after that, there is one more step. ",
                in_place_repair!()
            )
        } else {
            "Windows couldn't repair every damaged file. Run the full component store scan next: the good copies \
             the repair uses may be damaged too, and the quick check can miss that."
        });
    }
    if s.files_result() == Some(FilesResult::Violations) && s.store_state().is_none() {
        return Some(
            "Damaged system files were found. Run the component store check first: the file repair uses the \
             component store as its source, so it has to be healthy.",
        );
    }
    if s.files_result() == Some(FilesResult::RestartFirst) {
        return Some("Restart the PC to finish the pending repair, then check again.");
    }
    if s.files_result() == Some(FilesResult::Unknown) {
        return Some(
            "Warden can't read this result in the language Windows uses. If Windows' message above says it found \
             damaged files, open Terminal as administrator and run sfc /scannow.",
        );
    }
    None
}

// ---------------------------------------------------------------------------
// Running
// ---------------------------------------------------------------------------

/// Starts a tool. The real one is [`WinRunner`]; tests use mocks.
pub trait Runner {
    fn run(&mut self, program: &str, args: &[String], timeout: Duration) -> Result<Output, String>;
}

/// Proof that the user confirmed this repair in Warden's dialog.
#[derive(Debug)]
pub struct Approval {
    job: Job,
}

impl Approval {
    /// Only the confirmation dialog calls this, after the user pressed the
    /// button that names the repair.
    pub fn confirmed_by_user(job: Job) -> Approval {
        Approval { job }
    }
}

/// What a finished job reports.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Finished {
    Store {
        state: StoreHealth,
        /// Windows needs a restart to finish the repair.
        restart: bool,
    },
    Files(FilesResult, String),
}

/// Run a check or an approved repair, save the result and (for repairs)
/// record it in History. `admin` is `util::is_admin()` in the app.
pub fn run(
    runner: &mut dyn Runner,
    job: Job,
    approval: Option<Approval>,
    admin: bool,
    saved: &mut Saved,
    now: u64,
) -> Result<Finished, String> {
    if !admin {
        return Err("Windows only lets administrators run this.".into());
    }
    if job.changes_windows() {
        match approval {
            Some(a) if a.job == job => {}
            _ => return Err("A repair runs only after you confirm it.".into()),
        }
        if offer(saved) != Some(job) {
            return Err("Warden repairs only what it has just checked itself, and no check has found a problem this \
                        repair fixes. Run the checks again first."
                .into());
        }
    }
    let before = (saved.store_state(), saved.files_result());
    let (program, args, timeout) = job.command();
    let out = runner.run(program, &args, timeout);
    let result = if job.is_store() {
        let r = out.and_then(|o| Ok((parse_store(&o)?, restart_needed(&o))));
        match (&r, &mut saved.store) {
            // A failed repair doesn't change what the check found.
            (Err(e), Some(found)) if job == Job::RepairStore => found.error = Some(e.clone()),
            _ => {
                saved.store = Some(StoreRecord {
                    at: now,
                    state: r.as_ref().ok().map(|(s, _)| *s),
                    error: r.as_ref().err().cloned(),
                    after_repair: job == Job::RepairStore,
                    full: job != Job::CheckStore,
                    restart: r.as_ref().is_ok_and(|(_, restart)| *restart),
                });
                if job == Job::RepairStore {
                    // Files checked against the old store need checking again.
                    saved.files = None;
                }
            }
        }
        r.map(|(state, restart)| Finished::Store { state, restart })
    } else {
        let earlier = saved.files.take().filter(|_| job == Job::RepairFiles);
        let failed = |why: &str| match earlier.clone() {
            // A failed repair doesn't change what the check found.
            Some(found) => FilesRecord { error: Some(why.to_string()), ..found },
            None => FilesRecord {
                at: now,
                result: Some(FilesResult::Failed),
                message: why.to_string(),
                ..Default::default()
            },
        };
        match out {
            Ok(o) => {
                let r = parse_sfc(&o);
                let message = shorten(&o.text);
                saved.files = Some(match r {
                    FilesResult::Failed => failed(&message),
                    _ => FilesRecord {
                        at: now,
                        result: Some(r),
                        message: message.clone(),
                        after_repair: job == Job::RepairFiles,
                        error: None,
                    },
                });
                Ok(Finished::Files(r, message))
            }
            Err(e) => {
                saved.files = Some(failed(&e));
                Err(e)
            }
        }
    };
    let _ = saved.save_if_real();
    if job.changes_windows() {
        record(job, before, &result);
    }
    result
}

impl Saved {
    /// Tests never write the real data folder.
    fn save_if_real(&self) -> Result<(), String> {
        // In the administrator helper the window saves the results (A2).
        if cfg!(test) || crate::helper::sealed() {
            Ok(())
        } else {
            self.save()
        }
    }
}

/// History id prefix for repairs (one-way entries, never restorable).
pub const HISTORY_PREFIX: &str = "repair:";

pub fn is_history_id(id: &str) -> bool {
    id.starts_with(HISTORY_PREFIX)
}

fn record(job: Job, before: (Option<StoreHealth>, Option<FilesResult>), result: &Result<Finished, String>) {
    let (id, original) = match job {
        Job::RepairStore => ("repair:store", before.0.map(StoreHealth::label).unwrap_or("Not checked")),
        _ => ("repair:files", before.1.map(FilesResult::label).unwrap_or("Not checked")),
    };
    let new_value = match result {
        Ok(Finished::Store { state, .. }) => state.label().to_string(),
        Ok(Finished::Files(r, _)) => r.label().to_string(),
        Err(e) => format!("Failed: {}", e.lines().next().unwrap_or("").trim()),
    };
    if cfg!(test) {
        return;
    }
    crate::history::record_applied(
        crate::history::ChangeKind::Tweak,
        id,
        job.title(),
        "Windows repaired its own files. This can't be undone.",
        original,
        &new_value,
        true,
        false,
    );
}

/// The real runner: starts the tool hidden and waits up to its time limit.
pub struct WinRunner;

impl Runner for WinRunner {
    fn run(&mut self, program: &str, args: &[String], timeout: Duration) -> Result<Output, String> {
        if cfg!(test) {
            panic!("tests must never start {program}");
        }
        run_capture(program, args, timeout)
    }
}

/// Pure: how much of the time between two looks counts. They are 200 ms apart;
/// a much longer gap is the PC having slept.
fn awake(gap: Duration) -> Duration {
    gap.min(Duration::from_secs(5))
}

fn run_capture(program: &str, args: &[String], timeout: Duration) -> Result<Output, String> {
    let (mut child, out_t, err_t) = crate::util::spawn_drained(program, args)?;
    // Counts the time the PC was awake: a laptop closed for the night during a
    // long scan hasn't used up its time.
    let mut waited = Duration::ZERO;
    let mut last = std::time::Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            // Repairs are never killed: stopping DISM or sfc half-way can
            // leave things worse. Warden only stops waiting.
            Ok(None) if waited >= timeout => {
                return Err(format!(
                    "{program} is still running after {} minutes. Warden stopped waiting but left it running.",
                    timeout.as_secs() / 60
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(e) => return Err(format!("{program}: {e}")),
        }
        waited += awake(last.elapsed());
        last = std::time::Instant::now();
    };
    let mut bytes = out_t.join().unwrap_or_default();
    bytes.extend(err_t.join().unwrap_or_default());
    Ok(Output { code: status.code(), text: decode(&bytes) })
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEALTHY: Finished = Finished::Store { state: StoreHealth::Healthy, restart: false };

    type Reply = Box<dyn FnMut(&str, &[String]) -> Result<Output, String>>;

    /// Records calls and returns canned output.
    struct Mock {
        calls: Vec<(String, Vec<String>)>,
        reply: Reply,
    }

    impl Runner for Mock {
        fn run(&mut self, program: &str, args: &[String], _: Duration) -> Result<Output, String> {
            self.calls.push((program.to_string(), args.to_vec()));
            (self.reply)(program, args)
        }
    }

    fn says(text: &'static str) -> Mock {
        Mock { calls: vec![], reply: Box::new(move |_, _| Ok(Output { code: Some(0), text: text.into() })) }
    }

    fn utf16(s: &str) -> Vec<u8> {
        s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()
    }

    #[test]
    fn sfc_output_is_decoded_and_classified() {
        let raw =
            "\r\nBeginning system scan.  This process will take some time.\r\n\r\nVerification 100% complete.\r\n\r\n\
                   Windows Resource Protection did not find any integrity violations.\r\n";
        let text = decode(&utf16(raw));
        assert!(text.ends_with("did not find any integrity violations."), "{text}");
        assert_eq!(decode(raw.as_bytes()), text, "UTF-8 and UTF-16 decode the same");
        // Languages whose letters have no zero byte in UTF-16.
        for t in [
            "Защита ресурсов Windows не обнаружила нарушений целостности.",
            "Windows 整合性違反は検出されませんでした。",
        ] {
            assert_eq!(decode(&utf16(&format!("\r\n{t}\r\n"))), t);
        }
        assert_eq!(awake(Duration::from_millis(201)), Duration::from_millis(201));
        assert_eq!(awake(Duration::from_secs(8 * 3600)), Duration::from_secs(5), "asleep overnight");
        let o = |t: &str| Output { code: Some(0), text: t.into() };
        assert_eq!(parse_sfc(&o(&text)), FilesResult::Clean);
        assert_eq!(parse_sfc(&o("Windows Resource Protection found integrity violations.")), FilesResult::Violations);
        assert_eq!(
            parse_sfc(&o("Windows Resource Protection found corrupt files and successfully repaired them.")),
            FilesResult::Repaired
        );
        assert_eq!(
            parse_sfc(&o("Windows Resource Protection found corrupt files but was unable to fix some of them.")),
            FilesResult::NotRepaired
        );
        assert_eq!(
            parse_sfc(&o("There is a system repair pending which requires reboot to complete.")),
            FilesResult::RestartFirst
        );
        assert_eq!(
            parse_sfc(&o("Der Windows-Ressourcenschutz hat keine Integritätsverletzungen gefunden.")),
            FilesResult::Unknown
        );
    }

    #[test]
    fn store_state_is_read_from_the_last_line() {
        let o = |t: &str| Output { code: Some(0), text: t.into() };
        assert_eq!(parse_store(&o("Healthy\n")), Ok(StoreHealth::Healthy));
        assert_eq!(parse_store(&o("\nRepairable")), Ok(StoreHealth::Repairable));
        assert_eq!(parse_store(&o("NonRepairable")), Ok(StoreHealth::NonRepairable));
        assert!(parse_store(&o("Repair-WindowsImage : The requested operation requires elevation.")).is_err());
    }

    #[test]
    fn checks_run_without_approval_but_never_without_admin() {
        let mut s = Saved::default();
        let mut m = says("Healthy");
        assert!(run(&mut m, Job::CheckStore, None, false, &mut s, 1).is_err());
        assert!(m.calls.is_empty(), "nothing starts without admin");
        assert_eq!(run(&mut m, Job::CheckStore, None, true, &mut s, 1), Ok(HEALTHY));
        assert_eq!(m.calls[0].0, "powershell.exe");
        assert!(m.calls[0].1.last().unwrap().contains("-CheckHealth"));
        assert!(!m.calls[0].1.last().unwrap().contains("RestoreHealth"), "a check never repairs");
        assert_eq!(s.store_state(), Some(StoreHealth::Healthy));
    }

    #[test]
    fn checks_never_use_repair_commands() {
        for j in Job::CHECKS {
            assert!(!j.changes_windows());
            let (p, a, _) = j.command();
            let all = format!("{p} {}", a.join(" ")).to_ascii_lowercase();
            assert!(!all.contains("restorehealth") && !all.contains("/scannow"), "{all}");
        }
    }

    #[test]
    fn repairs_need_approval_a_found_problem_and_the_right_order() {
        let mut m = says("Healthy");
        // No check yet: nothing to offer.
        let mut s = Saved::default();
        assert_eq!(offer(&s), None);
        let e = run(&mut m, Job::RepairStore, Some(Approval::confirmed_by_user(Job::RepairStore)), true, &mut s, 1);
        assert!(e.unwrap_err().contains("no check has found"));
        assert!(m.calls.is_empty());

        // Store repairable: the store repair is offered, not the file repair.
        s.store = Some(StoreRecord { at: 1, state: Some(StoreHealth::Repairable), ..Default::default() });
        s.files = Some(FilesRecord { at: 1, result: Some(FilesResult::Violations), ..Default::default() });
        assert_eq!(offer(&s), Some(Job::RepairStore));
        let e = run(&mut m, Job::RepairFiles, Some(Approval::confirmed_by_user(Job::RepairFiles)), true, &mut s, 2);
        assert!(e.is_err(), "store first");
        // Without approval, or with approval for another job: refused.
        assert!(run(&mut m, Job::RepairStore, None, true, &mut s, 2).is_err());
        assert!(run(&mut m, Job::RepairStore, Some(Approval::confirmed_by_user(Job::RepairFiles)), true, &mut s, 2)
            .is_err());
        assert!(m.calls.is_empty());

        // Approved store repair runs, then the file results are stale.
        let r = run(&mut m, Job::RepairStore, Some(Approval::confirmed_by_user(Job::RepairStore)), true, &mut s, 3);
        assert_eq!(r, Ok(HEALTHY));
        assert!(m.calls[0].1.last().unwrap().contains("-RestoreHealth -NoRestart"));
        assert!(s.store.as_ref().unwrap().after_repair);
        assert_eq!(s.files, None, "files must be checked again");
        assert_eq!(offer(&s), None);

        // Files damaged with a healthy store: file repair offered.
        s.files = Some(FilesRecord { at: 4, result: Some(FilesResult::Violations), ..Default::default() });
        assert_eq!(offer(&s), Some(Job::RepairFiles));
        let mut m2 = says("Windows Resource Protection found corrupt files and successfully repaired them.");
        let r = run(&mut m2, Job::RepairFiles, Some(Approval::confirmed_by_user(Job::RepairFiles)), true, &mut s, 5);
        assert!(matches!(r, Ok(Finished::Files(FilesResult::Repaired, _))));
        assert_eq!(m2.calls[0], ("sfc.exe".to_string(), vec!["/scannow".to_string()]));
        assert_eq!(offer(&s), None);
    }

    #[test]
    fn damaged_files_with_unchecked_or_unrepairable_store() {
        let mut s = Saved {
            files: Some(FilesRecord { at: 1, result: Some(FilesResult::Violations), ..Default::default() }),
            ..Default::default()
        };
        assert_eq!(offer(&s), None);
        assert!(advice(&s).unwrap().contains("component store check first"));
        s.store = Some(StoreRecord { at: 1, state: Some(StoreHealth::NonRepairable), ..Default::default() });
        assert_eq!(offer(&s), None);
        assert!(advice(&s).unwrap().contains("in-place"));
    }

    #[test]
    fn failures_are_saved_as_failures() {
        let mut s = Saved::default();
        let mut m = Mock { calls: vec![], reply: Box::new(|_, _| Err("sfc.exe: access denied".into())) };
        assert!(run(&mut m, Job::VerifyFiles, None, true, &mut s, 1).is_err());
        assert_eq!(s.files_result(), Some(FilesResult::Failed));
        let mut m = says("Repair-WindowsImage : Error: 0x800f081f");
        assert!(run(&mut m, Job::CheckStore, None, true, &mut s, 2).is_err());
        assert_eq!(s.store_state(), None);
        assert!(s.store.as_ref().unwrap().error.as_ref().unwrap().contains("0x800f081f"));
    }

    fn repair(m: &mut Mock, job: Job, s: &mut Saved) -> Result<Finished, String> {
        run(m, job, Some(Approval::confirmed_by_user(job)), true, s, 9)
    }

    fn damaged(store: StoreHealth) -> Saved {
        Saved {
            store: Some(StoreRecord { at: 1, state: Some(store), ..Default::default() }),
            files: Some(FilesRecord { at: 2, result: Some(FilesResult::Violations), ..Default::default() }),
        }
    }

    #[test]
    fn a_failed_repair_keeps_the_damage_the_check_found() {
        let mut offline = says("Repair-WindowsImage : Error: 0x800f0906");
        let mut s = damaged(StoreHealth::Repairable);
        assert!(repair(&mut offline, Job::RepairStore, &mut s).is_err());
        let store = s.store.clone().unwrap();
        assert_eq!((store.at, store.state), (1, Some(StoreHealth::Repairable)), "still the check's result");
        assert!(store.error.unwrap().contains("0x800f0906"));
        assert_eq!(s.files_result(), Some(FilesResult::Violations));
        assert_eq!(offer(&s), Some(Job::RepairStore), "can be tried again");
        // The file repair: started but refused, and not started at all.
        let refused = "Windows Resource Protection could not start the repair service.";
        let not_started = Mock { calls: vec![], reply: Box::new(|_, _| Err("sfc.exe: access denied".into())) };
        for (mut m, why) in [(says(refused), "repair service"), (not_started, "access denied")] {
            let mut s = damaged(StoreHealth::Healthy);
            let _ = repair(&mut m, Job::RepairFiles, &mut s);
            let files = s.files.clone().unwrap();
            assert_eq!((files.at, files.result), (2, Some(FilesResult::Violations)));
            assert!(files.error.unwrap().contains(why));
            assert_eq!(offer(&s), Some(Job::RepairFiles));
            // The next check's own result replaces it.
            let mut clean = says("Windows Resource Protection did not find any integrity violations.");
            run(&mut clean, Job::VerifyFiles, None, true, &mut s, 10).unwrap();
            assert_eq!((s.files_result(), s.files.unwrap().error), (Some(FilesResult::Clean), None));
        }
    }

    #[test]
    fn a_file_repair_that_couldnt_finish_leads_on_instead_of_repeating() {
        let mut s = damaged(StoreHealth::Healthy);
        let mut m = says("Windows Resource Protection found corrupt files but was unable to fix some of them.");
        repair(&mut m, Job::RepairFiles, &mut s).unwrap();
        assert_eq!(offer(&s), None);
        assert!(advice(&s).unwrap().contains("full component store scan"));
        run(&mut says("Healthy"), Job::CheckStore, None, true, &mut s, 10).unwrap();
        assert!(advice(&s).unwrap().contains("full component store scan"), "the quick check isn't enough");
        run(&mut says("Healthy"), Job::ScanStore, None, true, &mut s, 11).unwrap();
        let a = advice(&s).unwrap();
        assert!(a.contains("Restart the PC") && a.contains("in-place repair"), "{a}");
        // The full scan finds damage: that repair is next.
        run(&mut says("Repairable"), Job::ScanStore, None, true, &mut s, 12).unwrap();
        assert_eq!((offer(&s), advice(&s)), (Some(Job::RepairStore), None));
    }

    #[test]
    fn a_store_repair_says_when_windows_needs_a_restart() {
        let script = |j: Job| j.command().1.pop().unwrap();
        assert!(script(Job::RepairStore).contains("if ($r.RestartNeeded) { 'RestartNeeded' }"));
        assert!(!script(Job::CheckStore).contains("RestartNeeded"));
        let mut s = damaged(StoreHealth::Repairable);
        let r = repair(&mut says("RestartNeeded\r\nHealthy\r\n"), Job::RepairStore, &mut s);
        assert_eq!(r, Ok(Finished::Store { state: StoreHealth::Healthy, restart: true }));
        let store = s.store.unwrap();
        assert!(store.restart_waiting(5) && !store.restart_waiting(20), "gone after the restart");
        let mut s = damaged(StoreHealth::Repairable);
        assert_eq!(repair(&mut says("Healthy"), Job::RepairStore, &mut s), Ok(HEALTHY));
        assert!(!s.store.unwrap().restart_waiting(5));
    }

    #[test]
    #[should_panic(expected = "tests must never start")]
    fn the_real_runner_refuses_in_tests() {
        let _ = WinRunner.run("sfc.exe", &["/verifyonly".into()], Duration::from_secs(1));
    }

    /// A new helper only knows its own checks: the other saved result stays.
    #[test]
    fn new_results_keep_the_other_check() {
        let store = |at, after_repair| StoreRecord {
            at,
            state: Some(StoreHealth::Healthy),
            after_repair,
            ..Default::default()
        };
        let files = |at| FilesRecord { at, result: Some(FilesResult::Violations), ..Default::default() };
        let page = Saved { store: Some(store(10, false)), files: Some(files(20)) };
        assert_eq!(Saved::default().over(page.clone()), page, "a refused repair changes nothing");
        let new = Saved { store: Some(store(30, false)), files: None };
        assert_eq!(new.over(page.clone()), Saved { store: Some(store(30, false)), files: Some(files(20)) });
        let fixed = Saved { store: Some(store(30, true)), files: None };
        assert_eq!(fixed.over(page).files, None, "checked against the old store");
    }
}
