//! Changes Warden applied that no longer hold (`crate::drift`), as one
//! finding: which changes, the likely cause of each, and one Re-apply that
//! previews exactly what would change first. Pure.

use super::{Area, Confidence, Finding, Fix, Origin, Severity};
use crate::drift::{Cause, Report};
use crate::tweaks::{Elsewhere, TweakInfo};

pub(crate) const KEY: &str = "drift:applied";
const TITLE: &str = "Changes Warden applied";
const BASIS: &str = "Each setting is read directly from Windows. The cause is worked out from the Windows and driver \
                     versions Warden saw at its last start, so it is a likely cause, not a certainty.";

fn name(id: &str) -> String {
    crate::tweaks::display_name(id).map(str::to_string).unwrap_or_else(|| id.to_string())
}

/// The finding for the start-up check. None when Warden holds no change.
pub(super) fn evaluate(r: &Report, catalogue: &[TweakInfo]) -> Option<Finding> {
    if r.items.is_empty() {
        return healthy(r);
    }
    let names: Vec<String> = r.items.iter().map(|d| name(&d.id)).collect();
    let mut causes: Vec<String> = Vec::new();
    for d in &r.items {
        let c = d.cause.short();
        if !causes.contains(&c) {
            causes.push(c);
        }
    }
    let n = r.items.len();
    let (count, verb) = if n == 1 { ("1 setting".to_string(), "is") } else { (format!("{n} settings"), "are") };
    let mut found = format!("{count} you applied with Warden {verb} no longer in place: {}. ", names.join(", "));
    found.push_str(&if causes.len() == 1 {
        format!("Likely cause: {}.", causes[0])
    } else {
        "Likely causes are under Details.".to_string()
    });
    if causes.len() == 1 && r.items[0].cause == Cause::Unknown {
        found = format!(
            "{count} you applied with Warden {verb} no longer in place: {}. This is the first check, so the cause \
             can't be told.",
            names.join(", ")
        );
    }

    let mut evidence = Vec::new();
    for d in &r.items {
        let state = if d.partial { "only partly in place" } else { "no longer in place" };
        evidence.push(format!(
            "{}: {state} (first noticed {}). {}",
            name(&d.id),
            crate::civil::local_stamp(d.since),
            d.cause.sentence()
        ));
    }
    evidence.extend(elsewhere_lines(r));
    evidence.extend(r.since_last.iter().cloned());
    evidence.extend(kept_line(r));
    let others = r.items.iter().filter(|d| !crate::drift::can_reapply(&d.id, catalogue));
    // Debloat offers only Restore while Warden holds the original.
    let (debloat, manual): (Vec<_>, Vec<_>) = others.partition(|d| crate::debloat::is_machine_item(&d.id));
    let names_of = |v: Vec<&crate::drift::Drifted>| v.iter().map(|d| name(&d.id)).collect::<Vec<_>>();
    let (debloat, manual) = (names_of(debloat), names_of(manual));
    let any_reapply = manual.len() + debloat.len() < n;

    let mut todo = String::from(
        "Re-apply shows exactly what it would change before anything is written. If you'd rather keep the settings \
         as they are now, nothing needs doing.",
    );
    if !manual.is_empty() {
        todo.push_str(&format!(
            " Not included in Re-apply: {}. Change {} again from {} own page, which shows the trade-offs first.",
            manual.join(", "),
            if manual.len() == 1 { "it" } else { "them" },
            if manual.len() == 1 { "its" } else { "their" },
        ));
    }
    if !debloat.is_empty() {
        todo.push_str(&format!(
            " Not included in Re-apply: {}. To change {} again, press Restore on Optimize > Debloat first, then change \
             {} there.",
            debloat.join(", "),
            if debloat.len() == 1 { "it" } else { "them" },
            if debloat.len() == 1 { "it" } else { "them" },
        ));
    }
    Some(Finding {
        key: KEY.into(),
        origin: Origin::AppliedChanges,
        area: Area::Windows,
        title: "Settings changed since Warden applied them".into(),
        severity: Severity::PotentialImprovement,
        confidence: Some((Confidence::Likely, BASIS)),
        found,
        evidence,
        why: "Windows updates, driver installs and other programs can put settings back. Warden checks once when it \
              starts and never changes them back on its own."
            .into(),
        todo: Some(todo),
        fix: any_reapply.then_some(Fix::Reapply),
        link: None,
        tradeoffs: None,
        reversibility: Some(
            "Re-applying keeps the backup Warden made the first time, so Revert or History still put back the \
             values you had before Warden."
                .into(),
        ),
        validation: Some(
            "After re-applying, the settings show as applied on their page and this finding moves to Healthy at \
             the next start."
                .into(),
        ),
    })
}

/// The changes nobody undid that aren't in effect on what is in use now.
fn elsewhere_lines(r: &Report) -> Vec<String> {
    r.elsewhere.iter().map(|(id, e)| format!("{}: {}", name(id), e.note())).collect()
}

/// The changes the user chose to keep as they are ("Forget"), if any.
fn kept_line(r: &Report) -> Option<String> {
    if r.accepted.is_empty() {
        return None;
    }
    let names: Vec<String> = r.accepted.iter().map(|i| name(i)).collect();
    Some(format!(
        "Not reported because you chose to keep {} as {} now: {}. Applying {} with Warden again ends that.",
        if names.len() == 1 { "it" } else { "them" },
        if names.len() == 1 { "it is" } else { "they are" },
        names.join(", "),
        if names.len() == 1 { "it" } else { "one" },
    ))
}

/// Nothing changed back: a healthy line, so it's visible this was checked. A
/// note when a change went with its network adapter.
fn healthy(r: &Report) -> Option<Finding> {
    let gone = r.elsewhere.iter().any(|(_, e)| *e == Elsewhere::AdapterGone);
    if r.holding == 0 && !gone {
        return None;
    }
    let n = r.holding;
    let mut found = if n == 0 {
        String::new()
    } else if !r.accepted.is_empty() {
        // Not "all": the ones the user kept as they are aren't in place.
        let kept = r.accepted.len();
        format!(
            "{n} setting{} you applied with Warden {} still in place; {kept} you chose to keep as {} now.",
            if n == 1 { "" } else { "s" },
            if n == 1 { "is" } else { "are" },
            if kept == 1 { "it is" } else { "they are" },
        )
    } else if n == 1 {
        "The setting you applied with Warden is still in place.".to_string()
    } else {
        format!("All {n} settings you applied with Warden are still in place.")
    };
    if let [(id, e)] = r.elsewhere.as_slice() {
        found.push_str(&format!(" {}: {}", name(id), e.note()));
    } else if !r.elsewhere.is_empty() {
        let who = if n == 0 { "Settings you applied with Warden" } else { "Some" };
        found.push_str(&format!(
            " {who} aren't in effect on the network adapter or power plan in use now: see Details."
        ));
    }
    let found = found.trim_start().to_string();
    let mut evidence = elsewhere_lines(r);
    evidence.extend(r.since_last.iter().cloned());
    evidence.extend(kept_line(r));
    if !r.unreadable.is_empty() {
        let names: Vec<String> = r.unreadable.iter().map(|i| name(i)).collect();
        evidence.push(format!("Couldn't be read: {}.", names.join(", ")));
    }
    Some(Finding {
        key: KEY.into(),
        origin: Origin::AppliedChanges,
        area: Area::Windows,
        title: TITLE.into(),
        severity: if gone { Severity::Informational } else { Severity::Healthy },
        confidence: Some((Confidence::Confirmed, super::READ_DIRECTLY)),
        found,
        evidence,
        why: "Windows updates, driver installs and other programs can put settings back. Warden checks once when it \
              starts."
            .into(),
        todo: gone.then(|| {
            "If you want the setting on the adapter you use now, turn it on again on Optimize > Tweaks. If not, \
             nothing needs doing."
                .into()
        }),
        fix: None,
        link: None,
        tradeoffs: None,
        reversibility: None,
        validation: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drift::Drifted;

    fn item(id: &str, cause: Cause) -> Drifted {
        Drifted { id: id.into(), partial: false, cause, since: 1_700_000_000 }
    }

    #[test]
    fn nothing_applied_gives_no_finding_and_holding_is_healthy() {
        let all = crate::tweaks::all();
        assert!(evaluate(&Report::default(), &all).is_none());
        let f = evaluate(&Report { holding: 3, ..Default::default() }, &all).unwrap();
        assert_eq!(f.severity, Severity::Healthy);
        assert!(f.found.contains("All 3 settings"), "{}", f.found);
        assert!(f.fix.is_none());
    }

    #[test]
    fn a_change_that_holds_elsewhere_is_healthy_and_says_where() {
        let all = crate::tweaks::all();
        let mut r =
            Report { holding: 1, elsewhere: vec![("nagle_off".into(), Elsewhere::OtherAdapter)], ..Default::default() };
        let f = evaluate(&r, &all).unwrap();
        assert_eq!(f.severity, Severity::Healthy);
        assert!(f.found.contains("not on the one in use now"), "{}", f.found);
        assert!(f.fix.is_none() && f.evidence.len() == 1);
        r.holding = 2;
        r.elsewhere.push((crate::corrections::BOOST.into(), Elsewhere::OtherPlan));
        let f = evaluate(&r, &all).unwrap();
        assert!(f.found.contains("see Details") && f.evidence.len() == 2, "{f:?}");
        // Its adapter was removed or reinstalled: said, never as healthy.
        let mut gone = Report { elsewhere: vec![("nagle_off".into(), Elsewhere::AdapterGone)], ..Default::default() };
        for holding in [0, 1] {
            gone.holding = holding;
            let f = evaluate(&gone, &all).unwrap();
            assert_eq!(f.severity, Severity::Informational);
            assert!(
                f.found.contains("removed or reinstalled") && !f.found.starts_with(' ') && f.todo.is_some(),
                "{f:?}"
            );
        }
        // Only a deleted power plan: nothing to say here.
        let plan = Report { elsewhere: vec![("nagle_off".into(), Elsewhere::PlanGone)], ..Default::default() };
        assert!(evaluate(&plan, &all).is_none());
    }

    #[test]
    fn one_cause_is_named_in_the_summary() {
        let all = crate::tweaks::all();
        let r = Report {
            items: vec![
                item("game_mode", Cause::FeatureUpdate { from: Some("24H2".into()), to: Some("25H2".into()) }),
                item("hags", Cause::FeatureUpdate { from: Some("24H2".into()), to: Some("25H2".into()) }),
            ],
            ..Default::default()
        };
        let f = evaluate(&r, &all).unwrap();
        assert_eq!(f.severity, Severity::PotentialImprovement);
        assert!(f.found.contains("2 settings"), "{}", f.found);
        assert!(f.found.contains("after the 25H2 feature update"), "{}", f.found);
        assert_eq!(f.evidence.len(), 2);
        assert_eq!(f.fix, Some(Fix::Reapply));
        assert_eq!(f.confidence.map(|c| c.0), Some(Confidence::Likely));
    }

    #[test]
    fn mixed_causes_point_to_details_and_opt_ins_are_left_to_their_page() {
        let all = crate::tweaks::all();
        let r = Report {
            items: vec![
                item("nic_im_off", Cause::NetworkDriver { adapters: vec!["Intel I226-V".into()] }),
                item("game_mode", Cause::Outside),
            ],
            ..Default::default()
        };
        let f = evaluate(&r, &all).unwrap();
        assert!(f.found.contains("Details"), "{}", f.found);
        assert!(f.todo.as_deref().unwrap().contains("Not included in Re-apply"));
        assert_eq!(f.fix, Some(Fix::Reapply), "game_mode can still be re-applied");

        let only_opt_in = Report { items: vec![r.items[0].clone()], ..Default::default() };
        assert_eq!(evaluate(&only_opt_in, &all).unwrap().fix, None, "nothing the button may include");
    }

    #[test]
    fn debloat_changes_name_the_steps_that_work() {
        let all = crate::tweaks::all();
        let r = Report { items: vec![item("svc_maps", Cause::Outside)], ..Default::default() };
        let f = evaluate(&r, &all).unwrap();
        let todo = f.todo.unwrap();
        assert!(todo.contains("press Restore on Optimize > Debloat first"), "{todo}");
        assert!(!todo.contains("own page"), "{todo}");
        assert_eq!(f.fix, None);
    }

    #[test]
    fn first_check_says_the_cause_cant_be_told() {
        let r = Report { items: vec![item("game_mode", Cause::Unknown)], first_check: true, ..Default::default() };
        let f = evaluate(&r, &crate::tweaks::all()).unwrap();
        assert!(f.found.contains("1 setting you applied with Warden is no longer in place"), "{}", f.found);
        assert!(f.found.contains("can't be told"), "{}", f.found);
    }

    #[test]
    fn forgotten_changes_are_named_never_called_in_place() {
        let all = crate::tweaks::all();
        let r = Report { holding: 2, accepted: vec!["game_mode".into()], ..Default::default() };
        let f = evaluate(&r, &all).unwrap();
        assert_eq!(f.severity, Severity::Healthy);
        assert!(!f.found.starts_with("All"), "{}", f.found);
        assert!(f.found.contains("2 settings") && f.found.contains("1 you chose to keep"), "{}", f.found);
        assert!(
            f.evidence.iter().any(|e| e.starts_with("Not reported because you chose to keep it")),
            "{:?}",
            f.evidence
        );

        let r = Report { accepted: vec!["game_mode".into()], ..Default::default() };
        assert!(evaluate(&r, &all).is_none(), "nothing applied is in place and nothing to report");
    }
}
