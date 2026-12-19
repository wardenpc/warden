//! System intelligence shared by several pages (v0.5): hardware facts, the
//! inventory and the driver health report. Read once in the background after
//! start-up and again only when the user presses Refresh: no polling.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::drivers::Assessment;
use crate::hw::HwFacts;

/// The shared reading is the system snapshot (`crate::snapshot`).
pub(in crate::ui) type Intel = crate::snapshot::SystemSnapshot;

type FolderSlot = Arc<Mutex<Option<Option<Result<crate::probe::folder::FolderPlace, String>>>>>;
type DiskOutcome = (String, Result<crate::probe::diskbench::BenchResult, String>);

type Slot = Arc<Mutex<Option<(u64, Result<Intel, String>)>>>;

/// How long a hardware read may run before Refresh is offered again. A
/// normal read takes a few seconds. Its PowerShell parts each have their own
/// limit (20 + 30 + 30 + 20 s, run one after another), so this only ends a
/// read stuck in an unbounded call such as a stalled WMI query.
pub(in crate::ui) const READ_TIMEOUT: Duration = Duration::from_secs(120);

const TIMED_OUT: &str = "Reading the hardware details timed out. Press Refresh above to try again.";

#[derive(Default)]
pub(in crate::ui) struct IntelState {
    slot: Slot,
    gen: u64,
    pub loading: bool,
    /// When the running read started (for its timeout).
    started: Option<Instant>,
    /// The newest read timed out; its result is still used if it arrives
    /// before a newer read starts.
    timed_out: bool,
    /// A timeout not yet shown to the user.
    timeout_note: bool,
    pub data: Option<Arc<Intel>>,
    pub error: Option<String>,
    /// User-started memory bandwidth measurement: latest result, and the slot a run reports to.
    pub bandwidth: Option<Result<crate::probe::membw::Bandwidth, String>>,
    bw_slot: Arc<Mutex<Option<Result<crate::probe::membw::Bandwidth, String>>>>,
    pub bw_running: bool,
    /// User-started storage speed test: latest result per volume letter.
    pub disk_results: Vec<DiskOutcome>,
    disk_slot: Arc<Mutex<Option<DiskOutcome>>>,
    pub disk_running: Option<String>,
    pub disk_pick: Option<String>,
    /// Folder storage assessment (R13): the last folder the user picked, kept
    /// in memory only.
    pub folder: Option<Result<crate::probe::folder::FolderPlace, String>>,
    folder_slot: FolderSlot,
    pub folder_busy: bool,
    /// The hardware change notice was dismissed for this start.
    pub hw_notice_dismissed: bool,
}

impl IntelState {
    /// Start a read (ignored while one is running). A read that hasn't
    /// finished after [`READ_TIMEOUT`] stops counting as running (see
    /// [`Self::poll`]), so a stalled WMI query never keeps Refresh disabled.
    pub fn request(&mut self, ctx: &egui::Context) {
        if crate::ui::READS_OFF {
            return;
        }
        let Some(gen) = self.begin(Instant::now()) else { return };
        let slot = Arc::clone(&self.slot);
        let wake = ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-intel".into()).spawn(move || {
            let r = std::panic::catch_unwind(crate::snapshot::collect)
                .map_err(|_| "Reading the hardware details failed unexpectedly".to_string());
            deliver(&slot, gen, r);
            wake.request_repaint();
        });
        if spawned.is_err() {
            self.loading = false;
            self.started = None;
            self.error = Some("Could not start reading the hardware details".into());
        } else {
            // Wake up for the timeout even if nothing else repaints.
            ctx.request_repaint_after(READ_TIMEOUT);
        }
    }

    /// Bookkeeping for a new read: its generation, or None while one runs.
    fn begin(&mut self, now: Instant) -> Option<u64> {
        if self.loading {
            return None;
        }
        self.gen += 1;
        self.loading = true;
        self.started = Some(now);
        self.timed_out = false;
        Some(self.gen)
    }

    /// Pick up a finished read. Returns the new findings to notify about.
    pub fn poll(&mut self) -> Vec<Assessment> {
        self.poll_at(Instant::now())
    }

    /// [`Self::poll`] at `now`. A result is used only if it belongs to the
    /// newest read; that includes a read that timed out and finished later
    /// with no newer one started. An older read's result is dropped.
    fn poll_at(&mut self, now: Instant) -> Vec<Assessment> {
        let taken = self.slot.lock().unwrap_or_else(|p| p.into_inner()).take();
        match taken {
            Some((g, r)) if g == self.gen && (self.loading || self.timed_out) => {
                self.loading = false;
                self.started = None;
                self.timed_out = false;
                match r {
                    #[allow(unused_mut)]
                    Ok(mut v) => {
                        #[cfg(feature = "test-instance")]
                        super::devtools::demo_snapshot(&mut v);
                        let fresh = v.new_findings.clone();
                        self.data = Some(Arc::new(v));
                        self.error = None;
                        return fresh;
                    }
                    Err(e) => {
                        self.error = Some(e);
                        return Vec::new();
                    }
                }
            }
            _ => {}
        }
        if self.loading && self.started.is_some_and(|s| now.saturating_duration_since(s) >= READ_TIMEOUT) {
            self.loading = false;
            self.started = None;
            self.timed_out = true;
            self.timeout_note = true;
            // Pages without an earlier reading show it with "Press Refresh";
            // an earlier reading stays on screen.
            if self.data.is_none() {
                self.error = Some(TIMED_OUT.into());
            }
        }
        Vec::new()
    }

    /// Once after a read timed out: the note to show.
    pub fn take_timeout_note(&mut self) -> Option<&'static str> {
        std::mem::take(&mut self.timeout_note).then_some(TIMED_OUT)
    }

    /// Start the memory bandwidth measurement (ignored while one runs).
    pub fn measure_bandwidth(&mut self, ctx: &egui::Context) {
        if self.bw_running {
            return;
        }
        self.bw_running = true;
        let slot = Arc::clone(&self.bw_slot);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-membw-run".into()).spawn(move || {
            let r = std::panic::catch_unwind(crate::probe::membw::measure)
                .unwrap_or_else(|_| Err("the measurement failed unexpectedly".into()));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
            ctx.request_repaint();
        });
        if spawned.is_err() {
            self.bw_running = false;
            self.bandwidth = Some(Err("couldn't start the measurement".into()));
        }
    }

    /// Start the storage speed test on a volume (ignored while one runs).
    pub fn run_disk_test(&mut self, ctx: &egui::Context, letter: String, system: bool) {
        if self.disk_running.is_some() {
            return;
        }
        self.disk_running = Some(letter.clone());
        let slot = Arc::clone(&self.disk_slot);
        let ctx = ctx.clone();
        let l2 = letter.clone();
        let spawned = std::thread::Builder::new().name("warden-diskbench".into()).spawn(move || {
            let r = std::panic::catch_unwind(|| crate::probe::diskbench::run(&l2, system))
                .unwrap_or_else(|_| Err("the test failed unexpectedly".into()));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some((l2, r));
            ctx.request_repaint();
        });
        if spawned.is_err() {
            self.disk_running = None;
            self.disk_results.push((letter, Err("couldn't start the test".into())));
        }
    }

    /// Ask for a folder and locate it (worker thread: the picker blocks).
    pub fn check_folder(&mut self, ctx: &egui::Context) {
        if self.folder_busy {
            return;
        }
        self.folder_busy = true;
        let slot = Arc::clone(&self.folder_slot);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-folder".into()).spawn(move || {
            let r = std::panic::catch_unwind(|| {
                crate::util::pick_folder("Choose a folder to check (for example where you keep games)")
                    .map(|p| crate::probe::folder::locate(&p))
            })
            .unwrap_or_else(|_| Some(Err("the check failed unexpectedly".into())));
            *slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(r);
            ctx.request_repaint();
        });
        if spawned.is_err() {
            self.folder_busy = false;
        }
    }

    /// Pick up a located folder (a cancelled picker keeps the last result).
    pub fn poll_folder(&mut self) {
        if let Some(r) = self.folder_slot.lock().unwrap_or_else(|p| p.into_inner()).take() {
            self.folder_busy = false;
            if r.is_some() {
                self.folder = r;
            }
        }
    }

    /// Pick up a finished storage speed test.
    pub fn poll_disk_test(&mut self) {
        if self.disk_running.is_some() {
            if let Some((l, r)) = self.disk_slot.lock().unwrap_or_else(|p| p.into_inner()).take() {
                self.disk_running = None;
                self.disk_results.retain(|(x, _)| *x != l);
                self.disk_results.push((l, r));
            }
        }
    }

    /// Pick up a finished bandwidth measurement.
    pub fn poll_bandwidth(&mut self) {
        if self.bw_running {
            if let Some(r) = self.bw_slot.lock().unwrap_or_else(|p| p.into_inner()).take() {
                self.bw_running = false;
                self.bandwidth = Some(r);
            }
        }
    }

    pub fn facts(&self) -> Option<&HwFacts> {
        self.data.as_deref().map(|d| &d.facts)
    }
}

/// A worker's result, unless the slot already holds a newer read's: a late
/// result from a read that timed out never replaces a newer one.
fn deliver(slot: &Slot, gen: u64, r: Result<Intel, String>) {
    let mut s = slot.lock().unwrap_or_else(|p| p.into_inner());
    if s.as_ref().is_none_or(|(held, _)| *held < gen) {
        *s = Some((gen, r));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reading() -> Result<Intel, String> {
        Err("a reading".into())
    }

    // 0.8.0: a hung hardware read kept Refresh disabled until restart.
    #[test]
    fn a_hung_read_times_out_and_frees_refresh() {
        let mut s = IntelState::default();
        let t0 = Instant::now();
        assert_eq!(s.begin(t0), Some(1));
        assert_eq!(s.begin(t0), None, "one read at a time");
        let _ = s.poll_at(t0 + READ_TIMEOUT - Duration::from_secs(1));
        assert!(s.loading, "still within the timeout");
        assert!(s.take_timeout_note().is_none());
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        assert!(!s.loading, "Refresh is enabled again");
        assert_eq!(s.error.as_deref(), Some(TIMED_OUT), "no earlier reading: the page says why");
        assert_eq!(s.take_timeout_note(), Some(TIMED_OUT));
        assert!(s.take_timeout_note().is_none(), "the note shows once");
        assert_eq!(s.begin(t0 + READ_TIMEOUT), Some(2), "a new read can start");
    }

    #[test]
    fn a_late_result_from_an_older_read_is_ignored() {
        let mut s = IntelState::default();
        let t0 = Instant::now();
        let old = s.begin(t0).unwrap();
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        let new = s.begin(t0 + READ_TIMEOUT).unwrap();
        assert!(new > old);

        // The new read finishes first; the old one's late result can't replace it.
        deliver(&s.slot, new, Err("new".into()));
        deliver(&s.slot, old, Err("old".into()));
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        assert_eq!(s.error.as_deref(), Some("new"));
        assert!(!s.loading);

        // The old one finishes while a newer read runs: dropped, the newer still runs.
        let newest = s.begin(t0 + READ_TIMEOUT).unwrap();
        deliver(&s.slot, old, reading());
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        assert!(s.loading, "the stale result didn't end the newer read");
        assert_eq!(s.error.as_deref(), Some("new"), "and wasn't applied");
        deliver(&s.slot, newest, Err("newest".into()));
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        assert_eq!(s.error.as_deref(), Some("newest"));
    }

    #[test]
    fn a_late_result_of_the_newest_read_is_still_used() {
        let mut s = IntelState::default();
        let t0 = Instant::now();
        let g = s.begin(t0).unwrap();
        let _ = s.poll_at(t0 + READ_TIMEOUT);
        assert_eq!(s.error.as_deref(), Some(TIMED_OUT));
        deliver(&s.slot, g, Err("late".into()));
        let _ = s.poll_at(t0 + READ_TIMEOUT * 2);
        assert_eq!(s.error.as_deref(), Some("late"), "no newer read started, so it's the newest");
        assert!(!s.loading && !s.timed_out);
        // Once used, nothing else is waiting.
        deliver(&s.slot, g, Err("again".into()));
        let _ = s.poll_at(t0 + READ_TIMEOUT * 2);
        assert_eq!(s.error.as_deref(), Some("late"));
    }
}
