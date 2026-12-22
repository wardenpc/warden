//! Mouse polling-rate finding (0.9.0), from the opt-in measurement on
//! Gaming & Display > Gaming configuration (`crate::mouse_rate`). Bands only,
//! never an exact number, and informational: Warden can't change the rate,
//! which is set in the mouse's own software.
//!
//! Research: reports/Warden network and tweak research.md (mouse report-rate
//! sampler); research_notes "followups_ecores_polling_df.md" section 2.

use super::{Area, Confidence, Finding, Fix, Origin, Severity};
use crate::mouse_rate::{Band, Measurement};
use crate::util::lower_first;

const MEASURED_MOUSE: &str = "Measured from the mouse reports Warden's own window received while you moved the \
    mouse. Slow movement reads low, so only a band is given.";

pub(crate) fn polling_rate(m: &Measurement) -> Finding {
    let severity = match m.band {
        Band::Standard => Severity::Healthy,
        Band::Low | Band::High => Severity::Informational,
    };
    let mut f = super::hardware::base_finding("mouse_rate", Area::Gaming, "", severity);
    f.key = "game:mouse_rate".into();
    f.origin = Origin::GamingSetup;
    f.title = format!("Mouse polling rate: {}", lower_first(m.band.label()));
    f.confidence = Some((Confidence::Likely, MEASURED_MOUSE));
    f.evidence = vec![format!(
        "Measured on {} from {:.1} seconds of movement.",
        crate::civil::local_stamp(m.taken_at),
        m.moving_s
    )];
    f.fix = Some(Fix::Open("gaming_setup"));
    match m.band {
        Band::Low => {
            f.found = "The mouse you moved reports about 125-500 times a second.".into();
            f.why = "Each report waits for the next poll, so a slower rate adds delay: NVIDIA's latency guidance \
                     puts 125 Hz at up to 3 ms more than 1000 Hz. At 500 Hz it's well under that. Many mice, and most \
                     touchpads, are fine for everyday use at this rate."
                .into();
            f.todo = Some(
                "Optional: if your mouse supports it, choose 1000 Hz in its own software (Windows has no setting \
                 for it, and Warden doesn't change it). Slow movement reads low, so if this looks wrong, measure \
                 again moving the mouse quickly."
                    .into(),
            );
        }
        Band::Standard => {
            f.found = "The mouse you moved reports about 1000 times a second, the usual rate for gaming mice.".into();
            f.why = "1000 Hz keeps the delay from polling under a millisecond and is handled well by games.".into();
        }
        Band::High => {
            f.found = "The mouse you moved reports 2000 times a second or more.".into();
            f.why = "Every report is a message the game has to handle. Many games are fine, but on some PCs and in \
                     some games very high rates cost frame rate or cause stutter while the mouse moves; mouse \
                     makers such as Razer say so too. The gain over 1000 Hz is under a millisecond."
                .into();
            f.todo = Some(
                "Nothing to do if games run smoothly. If you see stutter while moving the mouse quickly, try 1000 Hz \
                 in the mouse's own software as a test."
                    .into(),
            );
        }
    }
    f
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(band: Band) -> Measurement {
        Measurement { band, moving_s: 4.5, taken_at: 1_700_000_000 }
    }

    #[test]
    fn bands_are_informational_and_never_exact() {
        let low = polling_rate(&m(Band::Low));
        assert_eq!(low.severity, Severity::Informational);
        assert_eq!(low.title, "Mouse polling rate: 125-500 Hz");
        assert!(low.why.contains("125 Hz at up to 3 ms more"));
        assert!(low.todo.as_deref().unwrap().starts_with("Optional"));

        let std = polling_rate(&m(Band::Standard));
        assert_eq!(std.severity, Severity::Healthy);
        assert_eq!(std.title, "Mouse polling rate: about 1000 Hz");
        assert!(std.todo.is_none());

        let high = polling_rate(&m(Band::High));
        assert_eq!(high.severity, Severity::Informational);
        assert!(high.todo.as_deref().unwrap().contains("try 1000 Hz"));

        for f in [low, std, high] {
            assert_eq!(f.key, "game:mouse_rate");
            assert_eq!(f.fix, Some(Fix::Open("gaming_setup")));
            assert!(f.evidence[0].contains("4.5 seconds of movement"));
        }
    }
}
