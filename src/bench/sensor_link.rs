//! A sensor log attached to a benchmark run (v0.6 phase 6).
//!
//! The user picks an existing HWiNFO CSV or CapFrameX JSON log; Warden reads
//! it once (see [`super::sensors`]), summarises the part that covers the run
//! and keeps only that summary next to the run as `<id>.sensors.json`
//! (versioned). The log itself is never copied or kept, and nothing is
//! recorded in the background.
//!
//! Lining up (pure, [`window`]):
//! - The run's window is its capture start plus its length. Without a capture
//!   time there's nothing to line up with.
//! - HWiNFO writes local clock time; it's converted with the UTC offset of the
//!   run's own date ([`run_offset`]), so a daylight-saving change since then
//!   doesn't matter.
//! - A log whose dates fit both day/month and month/day is read the way that
//!   covers the run.
//! - Logs timed from their own start (CapFrameX) can't be placed in time.
//! - Then the log has to cover most of the run; a log that misses the run is
//!   refused, never summarised as if it belonged to it.
//!
//! Without a usable window the user can still attach the log "whole", and
//! every view then says the figures are for the whole log, not this run.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::sensors::{self, SensorFormat, SensorLog, Summary, TimeBase};
use crate::ident::Uuid;

pub const LINK_VERSION: u32 = 1;
/// The log must cover at least this share of the run to be lined up with it.
pub const MIN_RUN_COVERAGE: f64 = 0.8;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Scope {
    /// Summary over the run's own time window.
    Run,
    /// Summary over the whole log, with the reason it couldn't be lined up.
    WholeLog(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Attachment {
    #[serde(default)]
    pub version: u32,
    pub file_name: String,
    pub format: SensorFormat,
    pub attached_at: u64,
    pub scope: Scope,
    pub summary: Summary,
    /// Notes from reading the log (date order, skipped rows, ...).
    #[serde(default)]
    pub log_notes: Vec<String>,
}

/// The run's time window as Unix seconds (UTC).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RunWindow {
    pub start: f64,
    pub len_s: f64,
}

/// The local UTC offset when the run was captured (now's without a capture time).
pub fn run_offset(run: Option<RunWindow>) -> i64 {
    run.map_or_else(crate::civil::local_offset, |r| crate::civil::local_offset_at(r.start as i64))
}

/// Pure: the log's time span that covers the run, in the log's own time scale.
/// `offset_s` is the local UTC offset (local = UTC + offset).
pub fn window(log: &SensorLog, run: Option<RunWindow>, offset_s: i64) -> Result<(f64, f64), String> {
    let Some(run) = run else {
        return Err("This run has no capture time, so the log can't be lined up with it.".into());
    };
    // Clock times the log's own zero can stand for.
    let zeros: &[f64] = if log.time_base == TimeBase::LocalClock { &[0.0] } else { &log.starts };
    if zeros.is_empty() {
        return Err(
            "This log is timed from its own start, not by the clock, so it can't be lined up with the run.".into()
        );
    }
    let Some((first, last)) = log.span() else {
        return Err("The log has no samples.".into());
    };
    // Local clock stored as if UTC: run start in the same scale.
    let placed = zeros.iter().map(|zero| {
        let from = run.start + offset_s as f64 - zero;
        let to = from + run.len_s;
        (from, to, (last.min(to) - first.max(from)).max(0.0))
    });
    let (from, to, covered) = placed.max_by(|a, b| a.2.total_cmp(&b.2)).unwrap_or_default();
    if run.len_s <= 0.0 || covered / run.len_s < MIN_RUN_COVERAGE {
        return Err(format!(
            "The log doesn't cover this run: it covers {:.0}% of it. Pick the log recorded while this run was \
             captured.",
            covered / run.len_s.max(1.0) * 100.0
        ));
    }
    Ok((from, to))
}

/// Read a log and summarise it for a run. `whole`: summarise the whole log
/// when it can't be lined up (the user chose that knowingly).
pub fn attach_from(
    log: &SensorLog,
    file_name: &str,
    run: Option<RunWindow>,
    offset_s: i64,
    whole: bool,
    now: u64,
) -> Result<Attachment, String> {
    let (scope, summary) = match window(log, run, offset_s) {
        Ok((from, to)) => (Scope::Run, sensors::summarize(log, Some(from), Some(to))),
        // Keep why, not the advice to pick another log: the user chose this.
        Err(e) if whole => {
            let why = e.split(" Pick ").next().unwrap_or(&e).to_string();
            (Scope::WholeLog(why), sensors::summarize(log, None, None))
        }
        Err(e) => return Err(e),
    };
    Ok(Attachment {
        version: LINK_VERSION,
        file_name: file_name.chars().filter(|c| !c.is_control()).take(200).collect(),
        format: log.source,
        attached_at: now,
        scope,
        summary,
        log_notes: log.notes.clone(),
    })
}

pub fn path(bench_dir: &Path, id: &Uuid) -> PathBuf {
    bench_dir.join(format!("{id}.sensors.json"))
}

pub fn save(bench_dir: &Path, id: &Uuid, a: &Attachment) -> Result<(), String> {
    let p = path(bench_dir, id);
    let json = serde_json::to_string_pretty(a).map_err(|e| e.to_string())?;
    crate::safe_fs::replace_file(&p, json.as_bytes()).map_err(|e| format!("Couldn't save the sensor summary ({e})."))
}

/// None: nothing attached. Err: attached but unreadable (or from a newer Warden).
pub fn load(bench_dir: &Path, id: &Uuid) -> Option<Result<Attachment, String>> {
    let text = match std::fs::read_to_string(path(bench_dir, id)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return Some(Err(format!("The sensor summary couldn't be read ({e})."))),
    };
    Some(match serde_json::from_str::<Attachment>(&crate::backup::strip_bom(text)) {
        Ok(a) if a.version > LINK_VERSION => {
            Err("The sensor summary was saved by a newer Warden; update Warden to show it.".into())
        }
        Ok(a) => Ok(a),
        Err(e) => Err(format!("The sensor summary is damaged ({e}). Remove it and attach the log again.")),
    })
}

pub fn remove(bench_dir: &Path, id: &Uuid) -> Result<(), String> {
    match std::fs::remove_file(path(bench_dir, id)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("Couldn't remove the sensor summary ({e}).")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// HWiNFO-style log: 1 s samples of CPU temperature, local clock.
    fn log(start_local: &str, secs: usize) -> SensorLog {
        let mut csv = String::from("Date,Time,CPU (Tctl/Tdie) [°C],Total CPU Usage [%]\n");
        let (d, t) = start_local.split_once(' ').unwrap();
        let (h, m) = t.split_once(':').unwrap();
        let (h, m): (usize, usize) = (h.parse().unwrap(), m.parse().unwrap());
        for i in 0..secs {
            let total = h * 3600 + m * 60 + i;
            csv.push_str(&format!(
                "{d},{}:{:02}:{:02}.000,{},{}\n",
                total / 3600,
                total % 3600 / 60,
                total % 60,
                60 + i % 10,
                40 + i % 5
            ));
        }
        sensors::parse_hwinfo_csv(&csv).expect("synthetic log parses")
    }

    /// 13.12.2026 20:00:00 as local-clock-as-UTC seconds.
    fn local(h: u64, m: u64) -> f64 {
        // 2026-12-13 is day 20800 since 1970-01-01.
        (20_800 * 86_400 + h * 3600 + m * 60) as f64
    }

    #[test]
    fn lines_up_with_the_run_using_the_utc_offset() {
        let l = log("13.12.2026 20:00", 600);
        // Run captured 20:02 local = 19:02 UTC with offset +1 h, 120 s long.
        let run = RunWindow { start: local(19, 2), len_s: 120.0 };
        let (from, to) = window(&l, Some(run), 3600).unwrap();
        assert_eq!((from, to), (local(20, 2), local(20, 4)));
        let a = attach_from(&l, "log.csv", Some(run), 3600, false, 1).unwrap();
        assert_eq!(a.scope, Scope::Run);
        assert!(a.summary.samples >= 119 && a.summary.samples <= 121, "{}", a.summary.samples);
    }

    /// Summer and winter runs both line up, whatever today's offset is.
    #[test]
    fn the_offset_is_the_run_dates_own() {
        for month in [1, 7] {
            let clock =
                crate::bench::capture_time::LocalStamp { year: 2026, month, day: 13, hour: 20, minute: 2, second: 0 };
            let start = crate::bench::capture_time::local_to_utc(clock).unwrap() as f64;
            let run = RunWindow { start, len_s: 120.0 };
            let l = log(&format!("13.{month}.2026 20:00"), 600);
            let (from, _) = window(&l, Some(run), run_offset(Some(run))).unwrap();
            assert_eq!(from - l.span().unwrap().0, 120.0, "month {month}");
        }
    }

    /// 12/05/2026 is 5 December or 12 May: the run says which.
    #[test]
    fn an_ambiguous_date_is_read_the_way_that_covers_the_run() {
        let l = log("12/05/2026 20:00", 600);
        assert_eq!(l.time_base, TimeBase::SinceStart);
        for (m, d) in [(12, 5), (5, 12)] {
            let start = (crate::civil::to_days(2026, m, d) * 86_400 + 20 * 3600 + 120) as f64;
            assert_eq!(window(&l, Some(RunWindow { start, len_s: 120.0 }), 0), Ok((120.0, 240.0)), "{m}/{d}");
        }
        let other = RunWindow { start: local(20, 2), len_s: 120.0 };
        assert!(window(&l, Some(other), 0).unwrap_err().contains("doesn't cover"));
    }

    #[test]
    fn refuses_logs_that_miss_the_run_unless_whole_is_chosen() {
        let l = log("13.12.2026 20:00", 600);
        let late = RunWindow { start: local(23, 0), len_s: 120.0 };
        let e = window(&l, Some(late), 0).unwrap_err();
        assert!(e.contains("doesn't cover"), "{e}");
        // Wrong offset (e.g. daylight saving): partly covered, still refused.
        let edge = RunWindow { start: local(20, 9), len_s: 120.0 };
        assert!(window(&l, Some(edge), 0).is_err());
        assert!(attach_from(&l, "x", Some(late), 0, false, 1).is_err());
        let a = attach_from(&l, "x", Some(late), 0, true, 1).unwrap();
        assert!(matches!(a.scope, Scope::WholeLog(ref r) if r.contains("doesn't cover") && !r.contains("Pick")));
        assert!(window(&l, None, 0).unwrap_err().contains("no capture time"));
    }

    #[test]
    fn file_round_trip_and_damage() {
        let dir = std::env::temp_dir().join(format!("warden-sensorlink-{}", Uuid::new_v4().unwrap()));
        std::fs::create_dir_all(&dir).unwrap();
        let id = Uuid::new_v4().unwrap();
        assert!(load(&dir, &id).is_none());
        let l = log("13.12.2026 20:00", 60);
        let a = attach_from(&l, "a\u{7}.csv", None, 0, true, 5).unwrap();
        assert_eq!(a.file_name, "a.csv");
        save(&dir, &id, &a).unwrap();
        assert_eq!(load(&dir, &id).unwrap().unwrap(), a);
        std::fs::write(path(&dir, &id), "{broken").unwrap();
        assert!(load(&dir, &id).unwrap().unwrap_err().contains("damaged"));
        let mut newer = serde_json::to_value(&a).unwrap();
        newer["version"] = serde_json::json!(99);
        std::fs::write(path(&dir, &id), newer.to_string()).unwrap();
        assert!(load(&dir, &id).unwrap().unwrap_err().contains("newer"));
        remove(&dir, &id).unwrap();
        remove(&dir, &id).unwrap();
        assert!(load(&dir, &id).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
