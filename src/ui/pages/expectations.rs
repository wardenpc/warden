//! Readiness expectations editor (v0.4).
//! Data type: `crate::settings::Expectations`.
//!
//! Everything here is optional: "Not set" means no expectation, which is never
//! counted for or against the user. The editor only stores what the user
//! expects; it never changes a Windows setting. Changes are saved through the
//! app's debounced settings save (`settings_dirty`).

use std::time::Instant;

use eframe::egui::{ComboBox, Grid, RichText, Ui};

use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, header_row, small_button};
use super::super::WardenApp;
use crate::audit::PowerPlan;
use crate::display::{fmt_hz, fmt_res, monitor_label, Monitor};
use crate::settings::{expectation_for, DisplayExpectation, Expectations};

impl WardenApp {
    /// Shown under the readiness card when "Edit expectations" is open.
    pub(in crate::ui) fn expectations_editor(&mut self, ui: &mut Ui) {
        // Power plan names come from a read-only `powercfg /list` (the checklist
        // read); fetch it once when the editor opens without one. Asking while
        // a read runs would ask for another after it, on every frame.
        if self.readiness_facts().is_none() && !self.readiness_facts_loading() {
            self.readiness_request_facts();
        }
        let t = self.theme;
        let plans: Option<Result<Vec<PowerPlan>, String>> = self.readiness_facts().map(|f| f.power_plans.clone());
        let plans_loading = self.readiness_facts_loading();
        let monitors: Option<Vec<Monitor>> = self.display_report().map(|r| r.monitors.clone());
        let read_only = self.settings.read_only;
        let unreadable = self.settings.unreadable;
        let mut exp = self.settings.expectations.clone();
        let mut close = false;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Your expectations"),
                |ui| {
                    if ui.add(small_button(&t, "Done", t.text)).clicked() {
                        close = true;
                    }
                    let hint = "Remove every expectation (nothing in Windows changes)";
                    if widgets::delete_with_confirm(ui, &t, "expectations", "Clear all", "Yes, clear all", Some(hint)) {
                        exp = Expectations::default();
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Optional. Set only what you care about. Anything left at \u{201C}Not set\u{201D} isn't counted. \
                 Warden compares these with your setup when you run the checklist and never changes the settings.",
            );
            if unreadable {
                widgets::note(ui, &t, "Warden couldn't read its settings file, so changes here won't be saved.");
            } else if read_only {
                widgets::note(ui, &t, "Settings were saved by a newer Warden, so changes here won't be saved.");
            }

            // The form itself sits in an inset well: it is an editor, so it
            // gets the one frame on this part of the page.
            widgets::panel(ui, &t, |ui| {
                section(ui, &t, "Displays");
                match &monitors {
                    None => {
                        widgets::loading_line(ui, &t, "Reading the display configuration…");
                    }
                    Some(list) if list.is_empty() => {
                        widgets::muted(ui, &t, "Windows reported no active display.");
                    }
                    Some(list) => {
                        for (i, m) in list.iter().enumerate() {
                            if i > 0 {
                                widgets::divider(ui, &t);
                            }
                            display_row(ui, &t, &mut exp, m, list);
                        }
                    }
                }
                // Saved monitors that are not connected right now: keep or remove.
                let list = monitors.as_deref().unwrap_or_default();
                let connected: Vec<usize> =
                    list.iter().filter_map(|m| expectation_for(&exp.displays, m, list)).collect();
                let mut remove: Option<DisplayExpectation> = None;
                for (i, d) in exp.displays.iter().enumerate() {
                    if monitors.is_none() || connected.contains(&i) {
                        continue;
                    }
                    widgets::divider(ui, &t);
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let name = d.friendly_name.clone().unwrap_or_else(|| d.device_name.clone());
                        ui.label(RichText::new(name).color(t.text));
                        widgets::note(ui, &t, format!("{} · not connected right now", saved_summary(d)));
                        if ui.add(widgets::small_danger_button(&t, "Remove")).clicked() {
                            remove = Some(d.clone());
                        }
                    });
                }
                if let Some(gone) = remove {
                    exp.displays.retain(|d| *d != gone);
                }

                ui.add_space(4.0);
                section(ui, &t, "System");
                // Labels in one column, controls aligned in the next.
                Grid::new("exp_system").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
                    ui.label(RichText::new("Power plan").color(t.text));
                    power_plan_combo(ui, &mut exp.power_plan, plans.as_ref(), plans_loading);
                    ui.end_row();
                    ui.label(RichText::new("Game Mode").color(t.text));
                    on_off_combo(ui, "exp_game_mode", &mut exp.game_mode);
                    ui.end_row();
                    ui.label(RichText::new("Background recording").color(t.text))
                        .on_hover_text("Game Bar's \"Record what happened\" (Settings > Gaming > Captures)");
                    on_off_combo(ui, "exp_game_dvr", &mut exp.background_recording);
                    ui.end_row();
                });
                if let Some(Err(e)) = &plans {
                    widgets::note(ui, &t, format!("Power plans could not be listed: {e}"));
                }
            });
        });

        if exp != self.settings.expectations {
            self.settings.expectations = exp;
            self.settings_dirty = Some(Instant::now());
        }
        if close {
            self.readiness_close_editor();
        }
    }
}

// ---------------------------------------------------------------------------
// Widgets
// ---------------------------------------------------------------------------

/// Group label inside the editor well (caption size, semibold, muted).
fn section(ui: &mut Ui, t: &Theme, title: &str) {
    ui.label(RichText::new(title).font(semibold(widgets::CAPTION_SIZE)).color(t.text_muted));
}

fn display_row(ui: &mut Ui, t: &Theme, exp: &mut Expectations, m: &Monitor, connected: &[Monitor]) {
    let saved = expectation_for(&exp.displays, m, connected).map(|i| exp.displays[i].clone());
    let (mut res, mut hz) = saved.as_ref().map(|d| (d.resolution, d.refresh_hz)).unwrap_or((None, None));
    let label = monitor_label(m);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(RichText::new(&label).color(t.text));
        let mut where_ = m.device_name.trim_start_matches(r"\\.\").to_string();
        if m.primary {
            where_.push_str(", primary");
        }
        widgets::note(ui, t, format!("({where_})"));

        // Duplicated displays share a device name.
        ComboBox::from_id_salt(("exp_res", &m.device_name, &m.device_path))
            .icon(widgets::combo_icon)
            .selected_text(res.map(fmt_res).unwrap_or_else(|| "Resolution: not set".into()))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut res, None, "Not set");
                for r in resolution_options(m, res) {
                    ui.selectable_value(&mut res, Some(r), fmt_res(r));
                }
            });
        ComboBox::from_id_salt(("exp_hz", &m.device_name, &m.device_path))
            .icon(widgets::combo_icon)
            .selected_text(hz.map(fmt_hz).unwrap_or_else(|| "Refresh rate: not set".into()))
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut hz, None, "Not set");
                for r in refresh_options(m, hz) {
                    ui.selectable_value(&mut hz, Some(r), fmt_hz(r));
                }
            });
        let current_known = m.resolution.is_some() || m.refresh_hz.is_some();
        if ui
            .add_enabled(current_known, widgets::quiet_button(t, "Use current"))
            .on_hover_text("Expect what this monitor runs at right now")
            .clicked()
        {
            res = m.resolution;
            hz = m.refresh_hz;
        }
    });
    let before = saved.map(|d| (d.resolution, d.refresh_hz)).unwrap_or((None, None));
    if (res, hz) != before {
        set_display(&mut exp.displays, m, connected, res, hz);
    }
}

fn on_off_combo(ui: &mut Ui, id: &str, value: &mut Option<bool>) {
    ComboBox::from_id_salt(id).icon(widgets::combo_icon).selected_text(tri_text(*value)).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "Not set");
        ui.selectable_value(value, Some(true), "On");
        ui.selectable_value(value, Some(false), "Off");
    });
}

fn power_plan_combo(
    ui: &mut Ui,
    value: &mut Option<String>,
    plans: Option<&Result<Vec<PowerPlan>, String>>,
    loading: bool,
) {
    let list: &[PowerPlan] = match plans {
        Some(Ok(l)) => l,
        _ => &[],
    };
    let selected = match value.as_deref() {
        None => "Not set".to_string(),
        Some(g) => plan_text(list, g),
    };
    ComboBox::from_id_salt("exp_power_plan").icon(widgets::combo_icon).selected_text(selected).show_ui(ui, |ui| {
        ui.selectable_value(value, None, "Not set");
        for p in list {
            let mut text = p.label();
            if p.active {
                text.push_str(" (active now)");
            }
            ui.selectable_value(value, Some(p.guid.clone()), text);
        }
        if list.is_empty() {
            ui.label(if loading { "Listing power plans…" } else { "No power plans listed" });
        }
    });
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn tri_text(v: Option<bool>) -> &'static str {
    match v {
        None => "Not set",
        Some(true) => "On",
        Some(false) => "Off",
    }
}

/// Name of a saved plan GUID ("Balanced"), or a note when it is not listed.
fn plan_text(plans: &[PowerPlan], guid: &str) -> String {
    match plans.iter().find(|p| p.guid.eq_ignore_ascii_case(guid)) {
        Some(p) => p.label(),
        None if plans.is_empty() => format!("Plan {guid}"),
        None => format!("Plan {guid} (not listed)"),
    }
}

/// "2560 × 1440 · 144 Hz" for a saved expectation.
fn saved_summary(d: &DisplayExpectation) -> String {
    let mut parts = Vec::new();
    if let Some(r) = d.resolution {
        parts.push(fmt_res(r));
    }
    if let Some(hz) = d.refresh_hz {
        parts.push(fmt_hz(hz));
    }
    if parts.is_empty() {
        "nothing set".into()
    } else {
        parts.join(" · ")
    }
}

/// Store (or clear) one monitor's expectation. An entry with nothing set is
/// removed, so it can never count as an expectation.
fn set_display(
    list: &mut Vec<DisplayExpectation>,
    m: &Monitor,
    connected: &[Monitor],
    resolution: Option<(u32, u32)>,
    refresh_hz: Option<f64>,
) {
    let saved = expectation_for(list, m, connected);
    if resolution.is_none() && refresh_hz.is_none() {
        if let Some(i) = saved {
            list.remove(i);
        }
        return;
    }
    let new = DisplayExpectation {
        device_name: m.device_name.clone(),
        friendly_name: Some(monitor_label(m)),
        device_path: m.device_path.clone(),
        resolution,
        refresh_hz,
    };
    match saved {
        Some(i) => list[i] = new,
        None => list.push(new),
    }
}

/// Resolutions offered for a monitor: current, native, the one with the
/// highest refresh rate, and the saved one (so it stays selectable).
fn resolution_options(m: &Monitor, saved: Option<(u32, u32)>) -> Vec<(u32, u32)> {
    let mut out: Vec<(u32, u32)> = Vec::new();
    for r in [m.resolution, m.native_resolution, m.max_refresh_any.map(|(_, r)| r), saved].into_iter().flatten() {
        if !out.contains(&r) {
            out.push(r);
        }
    }
    out
}

/// Refresh rates offered for a monitor (highest first): what Windows lists at
/// the current resolution, the current rate and the saved one. Fractional
/// rates are kept as Windows reports them (59.94 stays 59.94).
fn refresh_options(m: &Monitor, saved: Option<f64>) -> Vec<f64> {
    let mut out: Vec<f64> = Vec::new();
    for r in m.refresh_rates.iter().copied().chain(m.refresh_hz).chain(saved) {
        if r.is_finite() && r > 0.0 && !out.iter().any(|o| (o - r).abs() < 0.005) {
            out.push(r);
        }
    }
    out.sort_by(|a, b| b.total_cmp(a));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon() -> Monitor {
        Monitor {
            device_name: r"\\.\DISPLAY1".into(),
            resolution: Some((1920, 1080)),
            native_resolution: Some((2560, 1440)),
            refresh_hz: Some(59.94),
            refresh_rates: vec![60.0, 59.94, 144.0],
            max_refresh_any: Some((165.0, (2560, 1440))),
            ..Default::default()
        }
    }

    #[test]
    fn set_display_adds_updates_and_clears() {
        let on = |dev: &str, path: &str| Monitor {
            device_name: dev.into(),
            device_path: Some(path.into()),
            friendly_name: Some("Mon".into()),
            ..Default::default()
        };
        // Saved by 0.9.0, without a device path.
        let mut list = vec![DisplayExpectation {
            device_name: r"\\.\display1".into(),
            friendly_name: Some("Mon".into()),
            resolution: Some((2560, 1440)),
            ..Default::default()
        }];
        // Device names match case-insensitively; a change also saves the path.
        set_display(&mut list, &on(r"\\.\DISPLAY1", "A"), &[], Some((2560, 1440)), Some(144.0));
        assert_eq!(list.len(), 1);
        assert_eq!((list[0].refresh_hz, list[0].device_path.as_deref()), (Some(144.0), Some("A")));
        // An identical monitor that has the number now keeps its own entry.
        set_display(&mut list, &on(r"\\.\DISPLAY1", "B"), &[], None, Some(60.0));
        assert_eq!(list.len(), 2);
        // Nothing set => entry removed (never an empty expectation).
        set_display(&mut list, &on(r"\\.\DISPLAY2", "A"), &[], None, None);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].device_path.as_deref(), Some("B"));
        // Clearing a monitor with no entry is a no-op.
        set_display(&mut list, &on(r"\\.\DISPLAY9", "C"), &[], None, None);
        assert_eq!(list.len(), 1);
    }

    #[test]
    fn options_are_deduplicated_and_keep_saved_values() {
        let m = mon();
        assert_eq!(resolution_options(&m, None), vec![(1920, 1080), (2560, 1440)]);
        assert_eq!(resolution_options(&m, Some((1280, 720))), vec![(1920, 1080), (2560, 1440), (1280, 720)]);
        // 59.94 and 60 are distinct entries (both are real Windows modes), highest first.
        assert_eq!(refresh_options(&m, None), vec![144.0, 60.0, 59.94]);
        assert_eq!(refresh_options(&m, Some(240.0)), vec![240.0, 144.0, 60.0, 59.94]);
        assert_eq!(refresh_options(&m, Some(f64::NAN)), vec![144.0, 60.0, 59.94]);
        assert!(refresh_options(&Monitor::default(), None).is_empty());
    }

    #[test]
    fn labels() {
        assert_eq!(tri_text(None), "Not set");
        assert_eq!(tri_text(Some(true)), "On");
        assert_eq!(tri_text(Some(false)), "Off");
        let plans = vec![PowerPlan { guid: "aaa".into(), name: Some("Balanced".into()), active: true }];
        assert_eq!(plan_text(&plans, "AAA"), "Balanced");
        assert_eq!(plan_text(&plans, "bbb"), "Plan bbb (not listed)");
        assert_eq!(plan_text(&[], "bbb"), "Plan bbb");
        let d = DisplayExpectation { refresh_hz: Some(59.94), ..Default::default() };
        assert_eq!(saved_summary(&d), "59.94 Hz");
        assert_eq!(saved_summary(&DisplayExpectation::default()), "nothing set");
    }
}
