//! Wi-Fi scan-spike line under the latency monitor (0.9.0). Shown only while
//! the monitor's run is on a Wi-Fi link; the counting is `net_scanspike`, the
//! listening `net_scanwatch`. Advice only: Warden changes no Wi-Fi setting.

use eframe::egui::Ui;

use super::super::theme::Theme;
use super::super::widgets::{self, Tone};
use crate::net_scanspike::{Summary, Verdict, MIN_NEAR, MIN_SPIKES};

/// What to show for a run's summary: (callout title, body), or a plain note.
#[derive(Debug, PartialEq)]
enum Line {
    Note(String),
    Callout(String, String),
}

const ADVICE: &str = "Windows looks for Wi-Fi networks in the background, often about once a minute. Some Wi-Fi \
     adapters pause your traffic for a moment while they look, and this pattern is known on them. An Ethernet \
     cable avoids it. Some adapter driver settings, such as roaming aggressiveness, can help, but Warden doesn't \
     change them.";

fn line(s: &Summary, running: bool) -> Option<Line> {
    let spikes = |n: usize| if n == 1 { "lag spike" } else { "lag spikes" };
    match s.verdict {
        Verdict::Linked => Some(Line::Callout(
            format!("{} of {} {} came right after a Wi-Fi scan", s.near_scan, s.spikes, spikes(s.spikes)),
            ADVICE.into(),
        )),
        Verdict::Partly => Some(Line::Note(format!(
            "Wi-Fi scan check: {} of {} {} came right after a Wi-Fi scan. {}",
            s.near_scan,
            s.spikes,
            spikes(s.spikes),
            if s.near_scan >= MIN_NEAR {
                "That is more than chance would give, but not most of them: scans may be part of the cause."
            } else {
                "That is too few to tell from chance."
            }
        ))),
        Verdict::NotLinked => Some(Line::Note(format!(
            "Wi-Fi scan check: {} of {} {} came right after a Wi-Fi scan, about what chance alone would give. \
             Wi-Fi scans don't look like the cause.",
            s.near_scan,
            s.spikes,
            spikes(s.spikes)
        ))),
        Verdict::NotEnough if !running => None,
        Verdict::NotEnough if s.spikes >= MIN_SPIKES => {
            Some(Line::Note("Wi-Fi scan check: Windows hasn't reported a Wi-Fi scan during this run yet.".into()))
        }
        Verdict::NotEnough => Some(Line::Note(format!(
            "Wi-Fi scan check: {} {} so far. With at least {MIN_SPIKES}, Warden compares them with Windows' \
             background Wi-Fi scans.",
            s.spikes,
            spikes(s.spikes)
        ))),
    }
}

/// Draws the scan-spike line, if there is anything to say.
pub(super) fn scan_spike_note(ui: &mut Ui, t: &Theme, summary: Option<&Summary>, running: bool) {
    match summary.and_then(|s| line(s, running)) {
        Some(Line::Note(text)) => {
            widgets::note(ui, t, text);
        }
        Some(Line::Callout(title, body)) => widgets::callout(ui, t, Tone::Info, Some(&title), &body),
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sum(spikes: usize, near_scan: usize, scans: usize, verdict: Verdict) -> Summary {
        Summary { spikes, near_scan, scans, chance: 0.1, verdict }
    }

    #[test]
    fn linked_run_names_the_pattern_and_calm_advice() {
        let Some(Line::Callout(title, body)) = line(&sum(7, 6, 7, Verdict::Linked), true) else { panic!() };
        assert_eq!(title, "6 of 7 lag spikes came right after a Wi-Fi scan");
        assert!(body.contains("Ethernet") && body.contains("roaming aggressiveness"));
        assert!(body.contains("Warden doesn't change them"));
        // Still shown after the run stops.
        assert!(line(&sum(7, 6, 7, Verdict::Linked), false).is_some());
    }

    #[test]
    fn other_verdicts() {
        let Some(Line::Note(n)) = line(&sum(6, 1, 5, Verdict::NotLinked), true) else { panic!() };
        assert!(n.contains("1 of 6 lag spikes") && n.contains("chance"));
        let Some(Line::Note(n)) = line(&sum(10, 4, 10, Verdict::Partly), true) else { panic!() };
        assert!(n.contains("4 of 10 lag spikes") && n.contains("more than chance"), "{n}");
        let Some(Line::Note(n)) = line(&sum(6, 2, 10, Verdict::Partly), true) else { panic!() };
        assert!(n.contains("too few to tell") && !n.contains("more than"), "{n}");
        let Some(Line::Note(n)) = line(&sum(1, 0, 2, Verdict::NotEnough), true) else { panic!() };
        assert!(n.contains("1 lag spike so far") && n.contains("at least 5"));
        let Some(Line::Note(n)) = line(&sum(6, 0, 0, Verdict::NotEnough), true) else { panic!() };
        assert!(n.contains("hasn't reported a Wi-Fi scan"));
        assert_eq!(line(&sum(2, 0, 2, Verdict::NotEnough), false), None);
    }
}
