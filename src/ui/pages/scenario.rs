//! Benchmarks > "Scenario history": one game's runs over time, split where
//! the recorded setup changed (engine: `crate::bench::scenario`).

use eframe::egui::{ComboBox, RichText, Ui};

use super::super::widgets::{self, card, card_title, status_badge, Tone};
use super::super::WardenApp;
use crate::bench::model::SessionMeta;
use crate::bench::scenario::{self, History, Step};

#[derive(Default)]
pub(in crate::ui) struct ScenarioState {
    chosen: Option<String>,
}

fn tone(s: Step) -> Tone {
    match s {
        Step::Faster => Tone::Success,
        Step::Slower => Tone::Danger,
        Step::WithinVariation => Tone::Neutral,
        Step::NotEnoughRuns | Step::SetupUnknown => Tone::Muted,
        Step::NotComparable => Tone::Warning,
    }
}

fn day(secs: u64) -> String {
    crate::civil::local_stamp(secs)
}

fn period_text(p: &scenario::Period) -> String {
    let when = if p.first == p.last { day(p.first) } else { format!("{} to {}", day(p.first), day(p.last)) };
    let fps = match p.range() {
        Some((a, b)) if p.fps.len() > 1 => format!("{a:.1}–{b:.1} FPS avg"),
        Some((a, _)) => format!("{a:.1} FPS avg"),
        None => "no usable frame data".into(),
    };
    let n = p.runs.len();
    format!("{when} · {n} run{} · {fps}", if n == 1 { "" } else { "s" })
}

/// Plain-text copy of the history (for notes or a forum post).
pub(super) fn as_text(name: &str, h: &History) -> String {
    let mut s = format!("Warden scenario history: {name}\n\n");
    for (i, p) in h.periods.iter().enumerate() {
        s.push_str(&format!("Period {}: {}\n", i + 1, period_text(p)));
        if p.context.is_none() {
            s.push_str("  Setup not known.\n");
        }
        if let Some(b) = h.boundaries.get(i) {
            s.push_str(&format!("  Then: {}\n", b.step.label()));
            for c in &b.changes {
                s.push_str(&format!("    - {c}\n"));
            }
            s.push_str(&format!("    {}\n", b.explain));
        }
    }
    s.push_str(
        "\nAverage FPS from each run's frame times. A setup change listed next to a difference is not proof it \
         caused it.\n",
    );
    s
}

impl WardenApp {
    pub(super) fn scenario_card(&mut self, ui: &mut Ui, sessions: &[SessionMeta]) {
        let t = self.theme;
        let list = scenario::scenarios(sessions);
        if list.is_empty() {
            return;
        }
        let chosen = self
            .scenariop
            .chosen
            .clone()
            .filter(|c| list.iter().any(|(k, _, _)| k == c))
            .unwrap_or_else(|| list[0].0.clone());
        let name = list.iter().find(|(k, _, _)| *k == chosen).map(|(_, n, _)| n.clone()).unwrap_or_default();
        let h = scenario::history(sessions, &chosen);
        card(ui, &t, |ui| {
            widgets::header_row(
                ui,
                |ui| card_title(ui, &t, "Scenario history"),
                |ui| {
                    if ui
                        .add(widgets::quiet_button(&t, "Copy as text"))
                        .on_hover_text("Copy this history to the clipboard")
                        .clicked()
                    {
                        ui.ctx().copy_text(as_text(&name, &h));
                        self.toast(true, "Scenario history copied.");
                    }
                },
            );
            widgets::muted(
                ui,
                &t,
                "Runs of the same game over time, split wherever the recorded setup changed. Runs are grouped by the \
                 game name you give them (or the program name in the capture); edit a run's game name to move it.",
            );
            ComboBox::from_id_salt("scenario_pick")
                .icon(widgets::combo_icon)
                .selected_text(format!("{name} ({})", crate::util::count(h_runs(&h), "run", "runs")))
                .show_ui(ui, |ui| {
                    for (k, n, c) in &list {
                        if ui
                            .selectable_label(*k == chosen, format!("{n} ({})", crate::util::count(*c, "run", "runs")))
                            .clicked()
                        {
                            self.scenariop.chosen = Some(k.clone());
                        }
                    }
                });
            if let Some(i) = h.regression {
                ui.add_space(2.0);
                ui.horizontal_wrapped(|ui| {
                    status_badge(ui, &t, "Slower lately", Tone::Danger);
                    widgets::muted(
                        ui,
                        &t,
                        format!("The latest comparable step (after period {}) measured slower.", i + 1),
                    );
                });
            }
            ui.add_space(4.0);
            for (i, p) in h.periods.iter().enumerate() {
                ui.label(RichText::new(format!("Period {}: {}", i + 1, period_text(p))).color(t.text));
                if p.context.is_none() {
                    widgets::note(ui, &t, "Setup not known for these runs.");
                }
                if let Some(b) = h.boundaries.get(i) {
                    ui.horizontal_wrapped(|ui| {
                        ui.add_space(12.0);
                        status_badge(ui, &t, b.step.label(), tone(b.step));
                    });
                    for c in &b.changes {
                        widgets::bullet(ui, &t, c, t.warning);
                    }
                    widgets::note(ui, &t, &b.explain);
                    ui.add_space(4.0);
                }
            }
            widgets::note(
                ui,
                &t,
                "Average FPS from each run's frame times. Compare runs for 1% lows. Delete runs from the list above; \
                 everything stays on this PC.",
            );
        });
    }
}

fn h_runs(h: &History) -> usize {
    h.periods.iter().map(|p| p.runs.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_copy_is_plain_and_hedged() {
        let h = History { periods: Vec::new(), boundaries: Vec::new(), regression: None };
        let s = as_text("CS2", &h);
        assert!(s.starts_with("Warden scenario history: CS2"));
        assert!(s.contains("not proof"));
    }
}
