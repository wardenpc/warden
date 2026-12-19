//! Mouse polling-rate estimate (0.9.0). Read-only and opt-in: it runs only
//! for a few seconds after the user presses Measure, while Warden's window
//! has focus, and stops by itself.
//!
//! How: winit, which owns Warden's window, already registers for Raw Input
//! from mice (foreground only, no background sink) and turns each mouse
//! report with movement into one `egui::Event::MouseMoved`. The measurement
//! counts those events per frame. It adds no Windows call of its own: no
//! hook, no driver, no extra Raw Input registration, nothing in the
//! background, so it is invisible to anti-cheat and other programs.
//!
//! Limits (why only bands are reported):
//! - egui hands events over per frame, without their own timestamps, so the
//!   rate is counted over 250 ms windows of frame time (about ±7% at 60 FPS).
//! - A mouse only reports when it moves, so slow movement reads low. The
//!   busiest windows are used, and the UI asks for quick, continuous movement.
//! - There is no reliable Windows API for the configured rate
//!   (`RID_DEVICE_INFO_MOUSE::dwSampleRate` is a legacy field).

/// How long a measurement runs, in seconds.
pub const DURATION_S: f64 = 5.0;
/// Counting window, in seconds.
const WINDOW_S: f64 = 0.25;
/// A window below this many reports per second is a pause, not movement.
const ACTIVE_RATE: f64 = 50.0;
/// Windows of movement needed for an answer (one second's worth).
const MIN_ACTIVE_WINDOWS: usize = 4;
/// A gap between frames longer than this means the page wasn't drawn (the
/// user left it, or Warden was minimised): the measurement is abandoned.
const MAX_FRAME_GAP_S: f64 = 0.5;

/// The polling-rate band a measurement falls in. Boundaries sit between the
/// standard rates (125/250/500, 1000, 2000/4000/8000 Hz).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Band {
    /// 125-500 Hz.
    Low,
    /// About 1000 Hz.
    Standard,
    /// 2000 Hz or more.
    High,
}

impl Band {
    fn of(rate: f64) -> Band {
        if rate < 750.0 {
            Band::Low
        } else if rate < 1500.0 {
            Band::Standard
        } else {
            Band::High
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Band::Low => "125-500 Hz",
            Band::Standard => "About 1000 Hz",
            Band::High => "2000 Hz or higher",
        }
    }
}

/// A finished measurement.
#[derive(Clone, Debug, PartialEq)]
pub struct Measurement {
    pub band: Band,
    /// Seconds of movement it is based on.
    pub moving_s: f64,
    /// When it was taken (Unix seconds), for the evidence line.
    pub taken_at: u64,
}

/// Why a measurement gave no answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoResult {
    /// Not enough movement while it ran.
    TooLittleMovement,
    /// Warden lost focus: Windows stops sending it mouse input.
    LostFocus,
    /// The page stopped being drawn (left, or Warden minimised).
    Interrupted,
}

impl NoResult {
    pub fn message(self) -> &'static str {
        match self {
            NoResult::TooLittleMovement => {
                "Not enough movement to measure. Press Measure and move the mouse quickly in circles until it \
                 finishes."
            }
            NoResult::LostFocus => {
                "Stopped: Warden's window lost focus, and Windows only sends mouse input to the window in front. \
                 Press Measure again and keep Warden in front."
            }
            NoResult::Interrupted => "Stopped because the page was left. Press Measure to try again.",
        }
    }
}

/// The measurement's state on the page (kept for the session only).
#[derive(Default)]
pub struct MouseCheck {
    pub sampler: Option<Sampler>,
    pub result: Option<Result<Measurement, NoResult>>,
}

/// A running measurement: mouse reports counted per frame.
#[derive(Clone, Debug)]
pub struct Sampler {
    start: f64,
    last: f64,
    /// (seconds since start, reports received in that frame).
    frames: Vec<(f64, u32)>,
}

pub enum Step {
    Running,
    Done(Result<Measurement, NoResult>),
}

impl Sampler {
    pub fn start(now: f64) -> Sampler {
        Sampler { start: now, last: now, frames: Vec::new() }
    }

    /// Seconds since the start.
    pub fn elapsed(&self, now: f64) -> f64 {
        (now - self.start).max(0.0)
    }

    /// One frame: the time, the mouse reports that arrived with it, and
    /// whether Warden's window has focus. `taken_at` stamps a finished result.
    pub fn frame(&mut self, now: f64, reports: u32, focused: bool, taken_at: u64) -> Step {
        if !focused {
            return Step::Done(Err(NoResult::LostFocus));
        }
        if now - self.last > MAX_FRAME_GAP_S {
            return Step::Done(Err(NoResult::Interrupted));
        }
        self.last = now;
        let t = now - self.start;
        if t < DURATION_S {
            self.frames.push((t, reports));
            return Step::Running;
        }
        Step::Done(estimate(&self.frames).map(|(band, moving_s)| Measurement { band, moving_s, taken_at }))
    }
}

/// The band from per-frame counts, and the seconds of movement behind it.
/// Pure: tested with synthetic frame sequences.
fn estimate(frames: &[(f64, u32)]) -> Result<(Band, f64), NoResult> {
    let n = (DURATION_S / WINDOW_S) as usize;
    let mut counts = vec![0u32; n];
    for &(t, c) in frames {
        if let Some(w) = counts.get_mut((t / WINDOW_S) as usize) {
            *w += c;
        }
    }
    let mut active: Vec<f64> = counts.iter().map(|&c| f64::from(c) / WINDOW_S).filter(|&r| r >= ACTIVE_RATE).collect();
    if active.len() < MIN_ACTIVE_WINDOWS {
        return Err(NoResult::TooLittleMovement);
    }
    active.sort_by(f64::total_cmp);
    // The 75th percentile of the moving windows: slow stretches read low, and
    // the single busiest window may hold reports delayed from a slow frame.
    let rate = active[(active.len() * 3 / 4).min(active.len() - 1)];
    Ok((Band::of(rate), active.len() as f64 * WINDOW_S))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Frames at `fps`, with reports at `rate` per second while `moving(t)`.
    fn run(fps: f64, rate: f64, moving: impl Fn(f64) -> bool) -> Result<Measurement, NoResult> {
        let mut s = Sampler::start(100.0);
        let dt = 1.0 / fps;
        let (mut t, mut carry) = (0.0, 0.0);
        loop {
            t += dt;
            if moving(t) {
                carry += rate * dt;
            }
            let reports = carry.floor();
            carry -= reports;
            if let Step::Done(r) = s.frame(100.0 + t, reports as u32, true, 7) {
                return r;
            }
        }
    }

    #[test]
    fn standard_rates_land_in_their_bands() {
        for (rate, band) in [
            (125.0, Band::Low),
            (250.0, Band::Low),
            (500.0, Band::Low),
            (1000.0, Band::Standard),
            (2000.0, Band::High),
            (4000.0, Band::High),
            (8000.0, Band::High),
        ] {
            for fps in [30.0, 60.0, 144.0] {
                let m = run(fps, rate, |_| true).unwrap();
                assert_eq!(m.band, band, "{rate} Hz at {fps} FPS");
                assert_eq!(m.taken_at, 7);
            }
        }
    }

    #[test]
    fn pauses_are_ignored_but_too_little_movement_gives_no_answer() {
        // Moving for half the time, in bursts: still read from the moving windows.
        let m = run(60.0, 1000.0, |t| (t % 1.0) < 0.5).unwrap();
        assert_eq!(m.band, Band::Standard);
        assert!((2.0..=3.5).contains(&m.moving_s), "{}", m.moving_s);
        // Under a second of movement in total.
        assert_eq!(run(60.0, 1000.0, |t| t < 0.6), Err(NoResult::TooLittleMovement));
        assert_eq!(run(60.0, 0.0, |_| true), Err(NoResult::TooLittleMovement));
        // A trickle of reports (very slow movement) is a pause.
        assert_eq!(run(60.0, 30.0, |_| true), Err(NoResult::TooLittleMovement));
    }

    #[test]
    fn one_delayed_burst_does_not_raise_the_band() {
        // 1000 Hz, but a 250 ms stall across a window boundary delivers its
        // reports in one late frame: that window alone reads about 1600 Hz.
        let mut frames: Vec<(f64, u32)> = (1..300).map(|i| (i as f64 / 60.0, 17)).collect();
        frames.retain(|&(t, _)| !(1.85..2.1).contains(&t));
        frames.push((2.1, 250));
        assert_eq!(estimate(&frames).unwrap().0, Band::Standard);
    }

    #[test]
    fn focus_loss_or_a_gap_stops_it() {
        let mut s = Sampler::start(0.0);
        assert!(matches!(s.frame(0.1, 10, true, 0), Step::Running));
        assert!(matches!(s.frame(0.2, 10, false, 0), Step::Done(Err(NoResult::LostFocus))));
        let mut s = Sampler::start(0.0);
        assert!(matches!(s.frame(0.1, 10, true, 0), Step::Running));
        assert!(matches!(s.frame(1.5, 10, true, 0), Step::Done(Err(NoResult::Interrupted))));
    }
}
