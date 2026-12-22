//! "Test this change": a guided before/after test (v0.6 phase 6).
//!
//! A trial is a saved plan: what is being changed, the test the user repeats
//! (same game, scene and settings every run), the runs recorded before the
//! change and the runs recorded after it. Warden only guides and keeps the
//! record; the judgement is the verdict engine's ([`super::verdict::judge`])
//! over the normal comparison, so the assistant can never be more confident
//! than the Compare page.
//!
//! Guidance (pure, [`guide`]): at least [`MIN_RUNS`] runs per side, or
//! [`MIN_RUNS_NOISY`] when the runs on that side vary by more than
//! [`HIGH_CV_PCT`] in average FPS. The verdict also looks at 1% lows, which
//! the library doesn't hold, so the number of runs it asked for counts too.
//! After the change both sides need the same number, as for the verdict, and
//! more before runs can be added once the change is undone.
//!
//! Before runs are offered when imported after the trial started, after runs
//! when recorded after the change was marked, so a run made before the change
//! but imported later isn't offered as an after run.
//!
//! Stored in `benchmarks/trials.json` (versioned; a corrupt file is set aside,
//! a newer one is left untouched and shown read-only).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::compare::{cv_pct, HIGH_CV_PCT};
use super::model::SessionMeta;
use super::verdict::{MIN_RUNS, MIN_RUNS_NOISY};
use crate::ident::Uuid;

pub const TRIALS_VERSION: u32 = 1;
const FILE: &str = "trials.json";
/// Longest text kept for a name or test description.
pub const MAX_TEXT: usize = 200;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trial {
    #[serde(default)]
    pub version: u32,
    pub id: Uuid,
    /// What is being changed, in the user's words.
    #[serde(default)]
    pub change: String,
    /// The repeatable test (game, scene, settings, length).
    #[serde(default)]
    pub test: String,
    pub created_at: u64,
    /// When the user marked the change as made (None: still recording "before").
    #[serde(default)]
    pub change_at: Option<u64>,
    #[serde(default)]
    pub before: Vec<Uuid>,
    #[serde(default)]
    pub after: Vec<Uuid>,
    /// Set when the user finished the trial.
    #[serde(default)]
    pub finished_at: Option<u64>,
    /// The verdict at finish (outcome label and headline), kept for the list.
    #[serde(default)]
    pub result: Option<SavedResult>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SavedResult {
    pub outcome: String,
    pub headline: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// Recording runs before the change.
    Before,
    /// The change is made; recording runs after it.
    After,
    Finished,
}

impl Trial {
    pub fn new(change: &str, test: &str, now: u64) -> Result<Trial, String> {
        let change = clean(change);
        if change.is_empty() {
            return Err("Say what you're changing first.".into());
        }
        Ok(Trial {
            version: TRIALS_VERSION,
            id: Uuid::new_v4()?,
            change,
            test: clean(test),
            created_at: now,
            change_at: None,
            before: Vec::new(),
            after: Vec::new(),
            finished_at: None,
            result: None,
        })
    }

    pub fn stage(&self) -> Stage {
        if self.finished_at.is_some() {
            Stage::Finished
        } else if self.change_at.is_some() {
            Stage::After
        } else {
            Stage::Before
        }
    }

    pub fn contains(&self, id: &Uuid) -> bool {
        self.before.contains(id) || self.after.contains(id)
    }
}

fn clean(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    s.trim().chars().take(MAX_TEXT).collect()
}

/// Run time used for windows and ordering.
fn run_time(m: &SessionMeta) -> u64 {
    m.imported_at
}

/// When the run was recorded, or imported when that isn't known.
fn recorded(m: &SessionMeta) -> u64 {
    m.captured_at.unwrap_or(m.imported_at)
}

/// Average FPS of a session's preferred series, from its stored summary.
pub fn avg_fps(m: &SessionMeta) -> Option<f64> {
    m.series
        .iter()
        .filter(|s| s.frames >= 2 && s.duration_s > 0.0)
        .min_by_key(|s| s.kind.map(|k| k.preference()).unwrap_or(u8::MAX))
        .map(|s| s.frames as f64 / s.duration_s)
}

/// One side's state for the guide.
#[derive(Clone, Debug, PartialEq)]
pub struct Side {
    /// Runs on this side that still exist in the library.
    pub runs: usize,
    /// Runs on this side that were deleted from the library.
    pub missing: usize,
    pub needed: usize,
    /// Average-FPS variation across this side's runs (needs 2+ runs).
    pub cv_pct: Option<f64>,
    pub noisy: bool,
}

impl Side {
    pub fn enough(&self) -> bool {
        self.runs >= self.needed
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Guide {
    pub stage: Stage,
    pub before: Side,
    pub after: Side,
    /// Step number (1 = before runs, 2 = make the change, 3 = after runs, 4 = verdict).
    pub step: u8,
    /// What to do now, in plain words.
    pub next: String,
    /// The user may move to the next stage (enough runs).
    pub can_advance: bool,
    /// Sessions that can be added to the current side.
    pub candidates: Vec<Uuid>,
    /// After the change, while the before side needs more runs: sessions that
    /// can be added to it. Every one of `candidates` is among them, since
    /// Warden can't tell whether the change was undone for a run.
    pub before_candidates: Vec<Uuid>,
    /// Unused runs imported after the change but recorded before it: not
    /// offered as after runs.
    pub recorded_before_change: usize,
    /// Runs imported in the window but from a different game than the trial's
    /// first run: not offered, with the game they belong to.
    pub other_game: Vec<(Uuid, String)>,
}

fn side(ids: &[Uuid], lib: &[SessionMeta]) -> Side {
    let present: Vec<&SessionMeta> = ids.iter().filter_map(|id| lib.iter().find(|m| m.id == *id)).collect();
    let fps: Vec<f64> = present.iter().filter_map(|m| avg_fps(m)).collect();
    let cv = if fps.len() >= 2 { cv_pct(&fps) } else { None };
    let noisy = cv.is_some_and(|c| c > HIGH_CV_PCT);
    Side {
        runs: present.len(),
        missing: ids.len() - present.len(),
        needed: if noisy { MIN_RUNS_NOISY } else { MIN_RUNS },
        cv_pct: cv,
        noisy,
    }
}

/// Pure: where the trial stands and what to do next. `asked`: runs on each
/// side the last verdict asked for (`Verdict::runs_needed`).
pub fn guide(t: &Trial, lib: &[SessionMeta], asked: Option<usize>) -> Guide {
    let mut before = side(&t.before, lib);
    let mut after = side(&t.after, lib);
    let stage = t.stage();
    if stage != Stage::Before {
        let needed = before.needed.max(after.needed).max(asked.unwrap_or(0));
        (before.needed, after.needed) = (needed, needed);
    }
    let in_any_trial = |m: &SessionMeta| t.contains(&m.id);
    let mut candidates: Vec<&SessionMeta> = match stage {
        Stage::Before => lib.iter().filter(|m| run_time(m) >= t.created_at && !in_any_trial(m)).collect(),
        Stage::After => {
            let from = if before.enough() { t.change_at.unwrap_or(u64::MAX) } else { t.created_at };
            lib.iter().filter(|m| run_time(m) >= from && !in_any_trial(m)).collect()
        }
        Stage::Finished => Vec::new(),
    };
    candidates.sort_by_key(|m| run_time(m));
    // The trial's game is its first run's (game name, else program name).
    let first = t.before.iter().chain(&t.after).find_map(|id| lib.iter().find(|m| m.id == *id));
    let want = first.and_then(super::scenario::key);
    let (same, other): (Vec<&SessionMeta>, Vec<&SessionMeta>) =
        candidates.into_iter().partition(|m| want.is_none() || super::scenario::key(m) == want);
    let mut candidates: Vec<Uuid> = same.iter().map(|m| m.id).collect();
    let mut before_candidates = Vec::new();
    let mut recorded_before_change = 0;
    if let (Stage::After, Some(change)) = (stage, t.change_at) {
        if !before.enough() {
            before_candidates = candidates.clone();
        }
        candidates = same.iter().filter(|m| recorded(m) >= change).map(|m| m.id).collect();
        recorded_before_change = same.iter().filter(|m| run_time(m) >= change && recorded(m) < change).count();
    }
    let other_game: Vec<(Uuid, String)> =
        other.iter().map(|m| (m.id, super::scenario::key(m).unwrap_or_else(|| "no game name".into()))).collect();

    let noisy_note = |s: &Side| {
        if s.noisy {
            format!(
                " These runs vary by {:.1}% in average FPS, so {} runs are needed to tell a real difference from \
                 noise.",
                s.cv_pct.unwrap_or(0.0),
                s.needed
            )
        } else if s.needed > MIN_RUNS {
            format!(
                " Your runs vary by more than {HIGH_CV_PCT}% in average FPS or 1% low, so each side needs {} runs.",
                s.needed
            )
        } else {
            String::new()
        }
    };
    let (step, next, can_advance) = match stage {
        Stage::Before if !before.enough() => (
            1,
            format!(
                "Run your test and import the capture, then add it here as a \"before\" run. {} of {} runs so far.{}",
                before.runs,
                before.needed,
                noisy_note(&before)
            ),
            false,
        ),
        Stage::Before => (
            2,
            format!(
                "{} before runs recorded.{} Now make the change, then press \"I've made the change\". Keep \
                 everything else the same: game settings, scene, background programs.",
                before.runs,
                noisy_note(&before)
            ),
            true,
        ),
        Stage::After if !after.enough() => (
            3,
            format!(
                "Run the same test again and add each capture as an \"after\" run. {} of {} runs so far.{}{}",
                after.runs,
                after.needed,
                noisy_note(&after),
                if before.enough() { "" } else { " The before side needs more runs too: record those last." }
            ),
            false,
        ),
        Stage::After if !before.enough() => (
            1,
            format!(
                "Enough after runs, but only {} of {} before runs{}.{} To record more, undo the change first (and \
                 restart if it needs that). Then run the same test and add each capture as a \"before\" run.",
                before.runs,
                before.needed,
                if before.missing > 0 { " remain (some were deleted)" } else { "" },
                noisy_note(&before)
            ),
            true,
        ),
        Stage::After => (4, "Enough runs on both sides. Get the verdict.".into(), true),
        Stage::Finished => (4, "Finished. The result is kept below.".into(), false),
    };
    Guide {
        stage,
        before,
        after,
        step,
        next,
        can_advance,
        candidates,
        before_candidates,
        recorded_before_change,
        other_game,
    }
}

// ---------------------------------------------------------------------------
// Store
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Default)]
struct TrialsFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    trials: Vec<Trial>,
}

#[derive(Clone, Debug, Default)]
pub struct Trials {
    /// Newest first.
    pub list: Vec<Trial>,
    /// Set when the file comes from a newer Warden: nothing is written.
    pub read_only: Option<String>,
    pub notes: Vec<String>,
}

pub fn path(bench_dir: &Path) -> PathBuf {
    bench_dir.join(FILE)
}

/// Pure: parse the file's text into (version, trials).
fn parse(text: &str) -> Result<(u32, Vec<Trial>), String> {
    let f: TrialsFile = serde_json::from_str(crate::backup::strip_bom(text.to_string()).as_str())
        .map_err(|e| format!("The test list couldn't be read ({e})."))?;
    Ok((f.version, f.trials))
}

pub fn load(bench_dir: &Path) -> Trials {
    let p = path(bench_dir);
    let parsed = match std::fs::read(&p) {
        // Bytes that aren't text are damage, like text that isn't a test list.
        Ok(b) => String::from_utf8(b)
            .map_err(|_| "The test list couldn't be read (it isn't text).".to_string())
            .and_then(|t| parse(&t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Trials::default(),
        // Never saved over: the tests in it may be fine.
        Err(e) => {
            return Trials {
                read_only: Some(format!(
                    "The test list couldn't be read ({e}). It's left untouched; restart Warden to try again."
                )),
                ..Default::default()
            }
        }
    };
    match parsed {
        Ok((v, _)) if v > TRIALS_VERSION => Trials {
            list: Vec::new(),
            read_only: Some(
                "The test list was saved by a newer Warden. It's left untouched; update Warden to use it.".into(),
            ),
            notes: Vec::new(),
        },
        Ok((_, mut list)) => {
            list.sort_by_key(|t| std::cmp::Reverse(t.created_at));
            Trials { list, read_only: None, notes: Vec::new() }
        }
        Err(e) => {
            // Keep the unreadable file for inspection; start a fresh list.
            let bad = p.with_extension(format!("bad-{}.json", crate::util::now()));
            match std::fs::rename(&p, &bad) {
                Ok(()) => Trials {
                    notes: vec![format!(
                        "{e} It was renamed to {} and a new list was started.",
                        bad.file_name().and_then(|n| n.to_str()).unwrap_or("a .bad file")
                    )],
                    ..Default::default()
                },
                Err(r) => Trials {
                    read_only: Some(format!("{e} It couldn't be set aside either ({r}); changes won't be saved.")),
                    ..Default::default()
                },
            }
        }
    }
}

pub fn save(bench_dir: &Path, trials: &Trials) -> Result<(), String> {
    if let Some(r) = &trials.read_only {
        return Err(r.clone());
    }
    std::fs::create_dir_all(bench_dir).map_err(|e| e.to_string())?;
    let f = TrialsFile { version: TRIALS_VERSION, trials: trials.list.clone() };
    let json = serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?;
    let p = path(bench_dir);
    crate::safe_fs::replace_file(&p, json.as_bytes()).map_err(|e| format!("Couldn't save the test list ({e})."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bench::store::tests::run_meta as meta;

    fn trial() -> Trial {
        let mut t = Trial::new("Game Mode off", "CS2 benchmark map, 1080p low", 1_000).unwrap();
        t.id = Uuid::from_random_bytes([9; 16]);
        t
    }

    #[test]
    fn needs_a_change_name_and_cleans_text() {
        assert!(Trial::new("  ", "x", 1).is_err());
        let t = Trial::new("A\u{7}B", &"x".repeat(500), 1).unwrap();
        assert_eq!(t.change, "AB");
        assert_eq!(t.test.chars().count(), MAX_TEXT);
        assert_eq!(t.stage(), Stage::Before);
    }

    #[test]
    fn walks_through_the_steps() {
        let lib: Vec<SessionMeta> = vec![
            meta(1, 500, 200.0), // before the trial: never offered
            meta(2, 1_100, 200.0),
            meta(3, 1_200, 201.0),
            meta(4, 1_300, 199.0),
            meta(5, 2_100, 210.0),
            meta(6, 2_200, 211.0),
            meta(7, 2_300, 209.0),
        ];
        let mut t = trial();
        let g = guide(&t, &lib, None);
        assert_eq!((g.step, g.can_advance), (1, false));
        assert_eq!(g.candidates.len(), 6, "only runs imported after the trial started");
        assert!(!g.candidates.contains(&lib[0].id));
        t.before = vec![lib[1].id, lib[2].id, lib[3].id];
        let g = guide(&t, &lib, None);
        assert_eq!((g.step, g.can_advance), (2, true));
        assert!(g.next.contains("make the change"));
        t.change_at = Some(2_000);
        let g = guide(&t, &lib, None);
        assert_eq!(g.step, 3);
        assert_eq!(g.candidates, vec![lib[4].id, lib[5].id, lib[6].id], "only runs after the change");
        assert!(g.other_game.is_empty());
        t.after = vec![lib[4].id, lib[5].id, lib[6].id];
        let g = guide(&t, &lib, None);
        assert_eq!((g.step, g.can_advance), (4, true));
        assert!(g.next.contains("verdict"));
        t.finished_at = Some(3_000);
        let g = guide(&t, &lib, None);
        assert_eq!(g.stage, Stage::Finished);
        assert!(g.candidates.is_empty());
    }

    #[test]
    fn runs_from_another_game_are_not_offered() {
        let mut a = meta(2, 1_100, 200.0);
        a.game = "CS2".into();
        let mut b = meta(3, 1_200, 200.0);
        b.game = "Valorant".into();
        let mut c = meta(4, 1_300, 200.0);
        c.game = " cs2 ".into();
        let lib = vec![a, b, c];
        let mut t = trial();
        t.before = vec![lib[0].id];
        let g = guide(&t, &lib, None);
        assert_eq!(g.candidates, vec![lib[2].id]);
        assert_eq!(g.other_game, vec![(lib[1].id, "valorant".to_string())]);
        // No runs yet: everything is offered.
        let g = guide(&trial(), &lib, None);
        assert_eq!(g.candidates.len(), 3);
    }

    #[test]
    fn noisy_runs_need_more_and_deleted_runs_are_counted() {
        let lib = vec![meta(2, 1_100, 150.0), meta(3, 1_200, 200.0), meta(4, 1_300, 250.0)];
        let mut t = trial();
        t.before = vec![lib[0].id, lib[1].id, lib[2].id, Uuid::from_random_bytes([77; 16])];
        let g = guide(&t, &lib, None);
        assert!(g.before.noisy);
        assert_eq!(g.before.needed, MIN_RUNS_NOISY);
        assert_eq!((g.before.runs, g.before.missing), (3, 1));
        assert!(!g.can_advance);
        assert!(g.next.contains("vary by"));
    }

    #[test]
    fn after_side_with_lost_before_runs_says_so() {
        let lib = vec![meta(5, 2_100, 210.0), meta(6, 2_200, 211.0), meta(7, 2_300, 209.0)];
        let mut t = trial();
        t.before = vec![Uuid::from_random_bytes([70; 16])];
        t.change_at = Some(2_000);
        t.after = lib.iter().map(|m| m.id).collect();
        let g = guide(&t, &lib, None);
        assert!(g.next.contains("deleted") && g.next.contains("undo the change first"), "{}", g.next);
    }

    /// Steady average FPS on both sides, but the verdict asked for 5 runs on
    /// each because the 1% lows vary: the before side can be filled up.
    #[test]
    fn more_before_runs_can_be_added_when_the_verdict_asks_for_them() {
        let mut lib: Vec<SessionMeta> = (0..3).map(|i| meta(i, 1_100 + i as u64, 200.0 + i as f64)).collect();
        lib.extend((0..3).map(|i| meta(10 + i, 2_100 + i as u64, 210.0 + i as f64)));
        let ids = |m: &[SessionMeta]| m.iter().map(|m| m.id).collect::<Vec<_>>();
        let mut t = trial();
        t.before = ids(&lib[..3]);
        t.after = ids(&lib[3..]);
        t.change_at = Some(2_000);
        let g = guide(&t, &lib, None);
        assert_eq!((g.step, g.can_advance, g.before.needed), (4, true, 3));

        // Two more runs with the change still made: after runs, or before runs if it was undone.
        lib.extend((0..2).map(|i| meta(20 + i, 2_200 + i as u64, 211.0)));
        let g = guide(&t, &lib, Some(5));
        assert_eq!((g.step, g.before.needed, g.after.needed), (3, 5, 5));
        assert!(g.next.contains("3 of 5") && g.next.contains("before side needs more runs too"), "{}", g.next);
        assert_eq!(g.candidates, ids(&lib[6..]));
        assert_eq!(g.before_candidates, ids(&lib[6..]));
        t.after.extend(ids(&lib[6..]));
        lib.extend((0..2).map(|i| meta(30 + i, 2_300 + i as u64, 200.0)));
        let g = guide(&t, &lib, Some(5));
        assert_eq!(g.step, 1);
        assert!(g.next.contains("only 3 of 5 before runs. Your runs vary by more than 5%"), "{}", g.next);
        assert!(g.next.contains("undo the change first"), "{}", g.next);
        assert_eq!(g.before_candidates, ids(&lib[8..]));
        t.before.extend(ids(&lib[8..]));
        let g = guide(&t, &lib, Some(5));
        assert_eq!((g.step, g.can_advance), (4, true));
        assert!(g.before_candidates.is_empty());

        // After runs that vary in average FPS need 5 before runs as well, asked or not.
        let noisy = vec![meta(40, 2_100, 150.0), meta(41, 2_101, 200.0), meta(42, 2_102, 250.0)];
        t.before.truncate(3);
        t.after = ids(&noisy);
        lib.extend(noisy);
        assert_eq!(guide(&t, &lib, None).before.needed, MIN_RUNS_NOISY);
    }

    #[test]
    fn a_run_recorded_before_the_change_is_not_offered_as_an_after_run() {
        let mut lib: Vec<SessionMeta> = (0..3).map(|i| meta(i, 1_100 + i as u64, 200.0)).collect();
        let mut late = meta(10, 2_100, 200.0); // recorded before the change, imported after it
        late.captured_at = Some(1_900);
        let mut after = meta(11, 2_200, 210.0);
        after.captured_at = Some(2_050);
        lib.extend([late, after, meta(12, 2_300, 210.0)]); // the last without a capture time
        let mut t = trial();
        t.before = lib[..3].iter().map(|m| m.id).collect();
        t.change_at = Some(2_000);
        let g = guide(&t, &lib, None);
        assert_eq!(g.candidates, vec![lib[4].id, lib[5].id]);
        assert_eq!(g.recorded_before_change, 1);
        // It is a before run, and is offered as one when that side needs more.
        t.before.pop();
        assert!(guide(&t, &lib, None).before_candidates.contains(&lib[3].id));
    }

    #[test]
    fn store_round_trip_and_recovery() {
        let dir = std::env::temp_dir().join(format!("warden-trials-{}", Uuid::new_v4().unwrap()));
        assert!(load(&dir).list.is_empty(), "no file: empty list");
        let mut ts = Trials::default();
        ts.list.push(trial());
        save(&dir, &ts).unwrap();
        let back = load(&dir);
        assert_eq!(back.list, ts.list);
        // Corrupt: set aside with a note, fresh list.
        std::fs::write(path(&dir), "{ not json").unwrap();
        let bad = load(&dir);
        assert!(bad.list.is_empty() && bad.notes[0].contains("renamed"), "{:?}", bad.notes);
        assert!(!path(&dir).exists());
        // Newer: read-only, never written.
        std::fs::write(path(&dir), r#"{"version": 99, "trials": []}"#).unwrap();
        let newer = load(&dir);
        assert!(newer.read_only.is_some());
        assert!(save(&dir, &newer).is_err());
        assert!(std::fs::read_to_string(path(&dir)).unwrap().contains("99"));
        // Can't be read (a folder in its place): read-only, never saved over.
        let blocked = dir.join("blocked");
        std::fs::create_dir_all(path(&blocked)).unwrap();
        let unread = load(&blocked);
        assert!(unread.read_only.is_some() && save(&blocked, &unread).is_err());
        // Older/partial entries still load (missing fields default).
        std::fs::write(
            path(&dir),
            r#"{"version":1,"trials":[{"id":"09090909-0909-4909-8909-090909090909","created_at":5}]}"#,
        )
        .unwrap();
        let partial = load(&dir);
        assert_eq!(partial.list.len(), 1, "{:?}", partial.notes);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
