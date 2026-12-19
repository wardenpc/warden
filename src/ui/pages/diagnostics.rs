//! Performance > Diagnostics (v0.6) and the Overview alerts: every finding
//! from the findings engine (src/findings.rs), most severe first, with the
//! evidence behind it and what can be done.

use eframe::egui::{self, Align, Id, Layout, RichText, Ui};

use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, header_row, small_button, Tone};
use super::super::WardenApp;
use super::readiness::page_for;
use crate::findings::{self, Finding, Findings, Fix, Severity};
use crate::probe::Reading;

/// Badge tone of a severity (the shared mapping in `widgets::Tone`).
fn tone(s: Severity) -> Tone {
    match s {
        Severity::Critical => Tone::Danger,
        Severity::NeedsAttention | Severity::PotentialImprovement => Tone::Warning,
        Severity::Informational => Tone::Info,
        Severity::Healthy => Tone::Success,
        Severity::UnableToVerify => Tone::Muted,
    }
}

pub(super) enum Act {
    Apply(&'static str),
    Open(&'static str),
    /// A Windows Settings page (Fix::Settings).
    Settings(&'static str),
    /// Preview, then re-apply changes that no longer hold (Fix::Reapply).
    Reapply,
    /// Stop reporting one change that no longer holds (the user keeps it).
    Forget(String),
}

/// What a finding row needs to draw its buttons.
pub(super) struct RowCtx {
    busy: bool,
    /// Changes that no longer hold, for Forget: (id, name).
    forget: Vec<(String, String)>,
}

impl WardenApp {
    /// Every finding from what Warden has read so far.
    pub(in crate::ui) fn findings_now(&mut self) -> Findings {
        self.readiness_poll();
        let (_, report) = self.readiness_report();
        let recent = self.recent_investigation();
        let drift = self.drift_now();
        findings::evaluate(&findings::Input {
            readiness: Some(&report),
            drivers: self.drivers_reading(),
            tweaks: &self.tweaks,
            hardware: self.hardware_reading(),
            investigation: recent.as_ref(),
            mouse: self.mouse.result.as_ref().and_then(|r| r.as_ref().ok()),
            drift: drift.as_ref(),
        })
    }

    /// The newest saved investigation if it's under 7 days old.
    fn recent_investigation(&mut self) -> Option<crate::investigate::Report> {
        let saved = self.inv.saved.get_or_insert_with(crate::investigate::load);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        saved.first().filter(|r| now.saturating_sub(r.started) < 7 * 24 * 3600).cloned()
    }

    fn hardware_reading(&self) -> Reading<findings::Hardware<'_>> {
        match (&self.intel.data, &self.intel.error) {
            (Some(i), _) => {
                Reading::Ok(findings::Hardware { platform: &i.platform, inventory: &i.inventory, facts: &i.facts })
            }
            (None, Some(e)) if !self.intel.loading => Reading::Unavailable(e.clone()),
            _ => Reading::Pending,
        }
    }

    fn drivers_reading(&self) -> Reading<&crate::drivers::DriverReport> {
        match (&self.intel.data, &self.intel.error) {
            (Some(i), _) => Reading::Ok(&i.drivers),
            (None, Some(e)) if !self.intel.loading => Reading::Unavailable(e.clone()),
            _ => Reading::Pending,
        }
    }

    pub(in crate::ui) fn page_diagnostics(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let found = self.findings_now();
        let ctx = self.row_ctx();
        let read_ago = self.intel.data.as_ref().map(|i| i.read_at.elapsed());
        let mut act = None;

        let top = ui.cursor().top();
        card(ui, &t, |ui| {
            header_row(ui, |ui| card_title(ui, &t, "Summary"), |_| {});
            // One card per kind of finding that has any: the count is the
            // headline, in its status colour.
            let shown: Vec<Severity> = Severity::ALL.into_iter().filter(|s| found.count(*s) > 0).collect();
            if shown.is_empty() {
                widgets::empty_state(ui, &t, "Nothing checked yet", "Findings appear here as Warden's reads finish.");
            } else {
                // As many across as fit with every heading whole, in even rows.
                let captions: Vec<&str> = shown.iter().map(|s| s.label()).collect();
                let per_row = widgets::metric_cards_per_row(ui, &t, &captions);
                for row in shown.chunks(per_row) {
                    ui.columns(per_row, |cols| {
                        for (col, s) in cols.iter_mut().zip(row) {
                            let n = found.count(*s);
                            let color = match tone(*s) {
                                Tone::Muted => None,
                                tn => Some(widgets::tone_color(&t, tn)),
                            };
                            let what = if n == 1 { "finding" } else { "findings" };
                            widgets::metric_card(col, &t, s.label(), &n.to_string(), color, what, |_| {});
                        }
                    });
                    ui.add_space(4.0);
                }
            }
            if !found.pending.is_empty() {
                widgets::note(ui, &t, format!("Still checking: {}.", found.pending.join(", ")));
            }
            let mut basis = String::from(
                "Built from Competitive readiness, Driver health, the hardware checks, the Windows health checks, the gaming setup checks and the check of changes Warden applied. Findings come only from readings: anything \
                 Warden couldn't read is listed as unable to verify, never as fine.",
            );
            if let Some(d) = read_ago {
                basis.push_str(&format!(" Hardware and drivers were read {}.", ago(d)));
            }
            widgets::note(ui, &t, basis);
        });
        self.tour_mark(ui, super::super::onboarding::Target::Diagnostics, top);

        for s in Severity::ALL {
            let rows: Vec<&Finding> = found.items.iter().filter(|f| f.severity == s).collect();
            if rows.is_empty() {
                continue;
            }
            let show_id = Id::new(("findings_show", s.label()));
            let collapsed_default = s == Severity::Healthy;
            let mut show: bool = ui.data(|d| d.get_temp(show_id)).unwrap_or(!collapsed_default);
            widgets::section_header(ui, &t, s.label(), Some(s.meaning()));
            card(ui, &t, |ui| {
                if collapsed_default {
                    let label = if show {
                        "Hide healthy checks".to_string()
                    } else {
                        format!("Show {} healthy check{}", rows.len(), if rows.len() == 1 { "" } else { "s" })
                    };
                    if ui.add(small_button(&t, &label, t.success)).clicked() {
                        show = !show;
                    }
                }
                if show {
                    widgets::group(ui, &t, |ui| {
                        for (i, f) in rows.iter().enumerate() {
                            if i > 0 {
                                widgets::group_rule(ui, &t);
                            }
                            if let Some(a) = finding_row(ui, &t, f, &ctx) {
                                act = Some(a);
                            }
                        }
                    });
                }
            });
            ui.data_mut(|d| d.insert_temp(show_id, show));
        }
        self.run_finding_act(act);
    }

    /// Overview: critical issues only. Hidden when there are none.
    /// The findings Overview's Alerts card and other-tools line use.
    pub(in crate::ui) fn overview_findings(&self) -> findings::Findings {
        // Readiness never raises a critical issue, and Overview evaluates it for
        // its own card: only the other sources are needed here.
        findings::evaluate(&findings::Input {
            readiness: None,
            drivers: self.drivers_reading(),
            tweaks: &self.tweaks,
            hardware: self.hardware_reading(),
            investigation: None,
            mouse: None,
            drift: None,
        })
    }

    pub(in crate::ui) fn alerts_card(&mut self, ui: &mut Ui, found: &findings::Findings) {
        let t = self.theme;
        let alerts: Vec<&Finding> = found.alerts().collect();
        if alerts.is_empty() {
            return;
        }
        let ctx = self.row_ctx();
        let mut act = None;
        let mut open_all = false;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Alerts"),
                |ui| {
                    open_all = ui.add(small_button(&t, "Open Diagnostics", t.text)).clicked();
                },
            );
            widgets::group(ui, &t, |ui| {
                for (i, f) in alerts.iter().enumerate() {
                    if i > 0 {
                        widgets::group_rule(ui, &t);
                    }
                    if let Some(a) = finding_row(ui, &t, f, &ctx) {
                        act = Some(a);
                    }
                }
            });
        });
        if open_all {
            self.go_to(super::Page::Diagnostics);
        }
        self.run_finding_act(act);
    }

    pub(super) fn row_ctx(&self) -> RowCtx {
        RowCtx { busy: self.busy.is_some(), forget: self.drift_forgettable() }
    }

    /// Opens a Windows Settings page. Only "ms-settings:" pages: Warden never
    /// launches anything else from a finding.
    pub(super) fn open_windows_settings(&mut self, uri: &'static str) {
        if !is_settings_uri(uri) {
            return;
        }
        // Started, not waited for: it's Windows' own window.
        if let Err(e) = std::process::Command::new(crate::util::tool_path("explorer.exe")).arg(uri).spawn() {
            self.toast(false, format!("Couldn't open Settings: {e}"));
        }
    }

    pub(super) fn run_finding_act(&mut self, act: Option<Act>) {
        // Test builds with simulated hardware: the findings describe a
        // simulated or staged PC, so they never lead to a change on this one.
        if matches!(act, Some(Act::Apply(_) | Act::Reapply)) && crate::util::test_hardware().is_some() {
            self.toast(false, "Simulated hardware (test build): Apply and Re-apply are off.".to_string());
            return;
        }
        match act {
            None => {}
            Some(Act::Open(dest)) => self.open_dest(dest),
            Some(Act::Settings(uri)) => self.open_windows_settings(uri),
            Some(Act::Reapply) => self.confirm_reapply(),
            Some(Act::Forget(id)) => self.forget_drift(&id),
            Some(Act::Apply(id)) => match apply_route(&self.tweaks, id) {
                Route::OptIn => self.confirm_opt_in(id),
                Route::Confirm => self.confirm_apply_tweak(id),
            },
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Route {
    /// The Performance Experimental opt-in dialog (trade-offs, "I understand").
    OptIn,
    /// The standard confirmation, then `tweaks::apply` (backup, verify, History).
    Confirm,
}

/// Which confirmation an Apply from a finding opens. Performance Experimental
/// settings always go through their opt-in, whatever asked for them.
fn apply_route(tweaks: &[crate::tweaks::TweakInfo], id: &str) -> Route {
    if tweaks.iter().any(|tw| tw.id == id && tw.tier.needs_opt_in()) {
        Route::OptIn
    } else {
        Route::Confirm
    }
}

/// One finding: badge, title and what was found; Details opens the rest.
fn open_id(key: &str) -> Id {
    Id::new(("finding_open", key))
}

fn scroll_id(key: &str) -> Id {
    Id::new(("finding_scroll", key))
}

/// Opens a finding's details (e.g. when Overview links to it) and scrolls the
/// page to it once, the next time it is drawn.
pub(super) fn open_finding(ctx: &egui::Context, key: &str) {
    ctx.data_mut(|d| {
        d.insert_temp(open_id(key), true);
        d.insert_temp(scroll_id(key), true);
    });
}

pub(super) fn finding_row(ui: &mut Ui, t: &Theme, f: &Finding, c: &RowCtx) -> Option<Act> {
    let mut act = None;
    let open_id = open_id(&f.key);
    let mut open: bool = ui.data(|d| d.get_temp(open_id)).unwrap_or(false);
    ui.add_space(2.0);
    let header = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        // Shape and colour: a tick for healthy, "!" for a problem, "i" for
        // information, a hollow ring for what couldn't be verified.
        severity_glyph(ui, t, f.severity).on_hover_text(format!("{}: {}", f.severity.label(), f.severity.meaning()));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add(widgets::quiet_button(t, if open { "Hide" } else { "Details" })).clicked() {
                open = !open;
            }
            match &f.fix {
                Some(Fix::Tweak(id)) => {
                    let r = ui
                        .add_enabled(!c.busy, small_button(t, "Apply", t.accent))
                        .on_disabled_hover_text("Another action is running");
                    if r.clicked() {
                        act = Some(Act::Apply(id));
                    }
                }
                Some(Fix::Reapply) => {
                    let r = ui
                        .add_enabled(!c.busy, small_button(t, "Re-apply…", t.accent))
                        .on_hover_text("Shows exactly what would change first. Nothing is written until you confirm.")
                        .on_disabled_hover_text("Another action is running");
                    if r.clicked() {
                        act = Some(Act::Reapply);
                    }
                }
                Some(Fix::Settings(uri)) => {
                    if ui
                        .add(small_button(t, "Open Settings", t.text))
                        .on_hover_text("Opens the Windows Settings page. Warden changes nothing there.")
                        .clicked()
                    {
                        act = Some(Act::Settings(uri));
                    }
                }
                Some(Fix::Open(dest)) => {
                    if let Some(page) = page_for(dest) {
                        if ui.add(small_button(t, &format!("Open {}", page.nav_label()), t.text)).clicked() {
                            act = Some(Act::Open(dest));
                        }
                    }
                }
                None => {}
            }
            // The title last, in the width the buttons leave (truncated, never
            // drawn under them).
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                ui.add(egui::Label::new(RichText::new(&f.title).font(semibold(14.0)).color(t.text)).truncate());
            });
        });
    });
    let scroll_id = scroll_id(&f.key);
    if ui.data_mut(|d| d.remove_temp::<bool>(scroll_id)).unwrap_or(false) {
        header.response.scroll_to_me(Some(Align::TOP));
    }
    // What was found, aligned with the title (past the glyph).
    ui.horizontal_top(|ui| {
        ui.add_space(GLYPH_INDENT);
        ui.add(egui::Label::new(RichText::new(&f.found).size(widgets::NOTE_SIZE).color(t.text_muted)).wrap());
    });
    if open {
        ui.horizontal_top(|ui| {
            ui.add_space(GLYPH_INDENT);
            widgets::panel(ui, t, |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                for e in &f.evidence {
                    widgets::labelled_line(ui, t, "Evidence", e);
                }
                if let Some((level, basis)) = f.confidence {
                    widgets::labelled_line(ui, t, "Confidence", &format!("{}. {basis}", level.label()));
                }
                widgets::labelled_line(ui, t, "Why it matters", &f.why);
                if let Some(s) = &f.todo {
                    widgets::labelled_line(ui, t, "What you can do", s);
                }
                if let Some(s) = &f.tradeoffs {
                    widgets::labelled_line(ui, t, "Trade-offs", s);
                }
                if let Some(s) = &f.reversibility {
                    widgets::labelled_line(ui, t, "Undoing it", s);
                }
                if let Some(s) = &f.validation {
                    widgets::labelled_line(ui, t, "Checking it worked", s);
                }
                widgets::labelled_line(ui, t, "Area", f.area.label());
                widgets::labelled_line(ui, t, "Checked by", f.origin.label());
                if let Some(url) = f.link {
                    ui.hyperlink_to(RichText::new("Manufacturer page").size(widgets::NOTE_SIZE), url);
                }
            });
        });
        if f.origin == findings::Origin::AppliedChanges && f.severity != Severity::Healthy {
            if let Some(id) = forget_rows(ui, t, c) {
                act = Some(Act::Forget(id));
            }
        }
    }
    ui.data_mut(|d| d.insert_temp(open_id, open));
    ui.add_space(2.0);
    act
}

/// Under the drift finding's details: one Forget per change that no longer
/// holds, which asks once more. Returns the id to forget.
fn forget_rows(ui: &mut Ui, t: &Theme, c: &RowCtx) -> Option<String> {
    if c.forget.is_empty() {
        return None;
    }
    let mut out = None;
    ui.horizontal_top(|ui| {
        ui.add_space(GLYPH_INDENT);
        ui.vertical(|ui| {
            widgets::note(
                ui,
                t,
                "Keeping a setting as it is now? Forget stops Warden reporting it. Nothing on your PC, in the \
                 backups or in History changes.",
            );
            for (id, name) in &c.forget {
                header_row(
                    ui,
                    |ui| {
                        ui.add(egui::Label::new(RichText::new(name).color(t.text)).truncate());
                    },
                    |ui| {
                        let step = widgets::TwoStep {
                            label: "Forget",
                            confirm: "Stop reporting it",
                            hover: Some(
                                "Keep this setting as it is now. Warden stops reporting it until you apply it again.",
                            ),
                            danger: false,
                            enabled: if c.busy { Err("Another action is running") } else { Ok(()) },
                        };
                        if widgets::confirm_twice(ui, t, ("drift_forget", id), step) {
                            out = Some(id.clone());
                        }
                    },
                );
            }
        });
    });
    out
}

/// Glyph column width plus its gap: detail lines start under the title.
const GLYPH_INDENT: f32 = 24.0;

/// The severity as a small tinted glyph (16 pt).
fn severity_glyph(ui: &mut Ui, t: &Theme, s: Severity) -> egui::Response {
    let color = match tone(s) {
        Tone::Muted => t.text_muted,
        tn => widgets::tone_color(t, tn),
    };
    let r = ui.scope(|ui| match s {
        Severity::Healthy => widgets::ok_glyph(ui, t, color),
        Severity::Informational => widgets::info_glyph(ui, t, color),
        Severity::UnableToVerify => widgets::unknown_glyph(ui, t, color),
        _ => widgets::alert_glyph(ui, t, color),
    });
    r.response
}

fn ago(d: std::time::Duration) -> String {
    match d.as_secs() {
        0..=59 => "just now".into(),
        s if s < 3600 => format!("{} min ago", s / 60),
        s => format!("{} h ago", s / 3600),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_severity_has_a_tone_and_alerts_stand_out() {
        assert_eq!(tone(Severity::Critical), Tone::Danger);
        assert_eq!(tone(Severity::Healthy), Tone::Success);
        assert_eq!(tone(Severity::UnableToVerify), Tone::Muted);
    }

    #[test]
    fn every_finding_link_resolves_to_a_page() {
        for dest in ["performance", "network", "system", "games", "display", "drivers", "bios"] {
            assert!(page_for(dest).is_some(), "{dest}");
        }
    }

    #[test]
    fn apply_from_a_finding_never_skips_the_opt_in() {
        let all = crate::tweaks::all();
        for tw in &all {
            let want = if tw.tier.needs_opt_in() { Route::OptIn } else { Route::Confirm };
            assert_eq!(apply_route(&all, tw.id), want, "{}", tw.id);
        }
        assert_eq!(apply_route(&all, "nic_im_off"), Route::OptIn);
        assert_eq!(apply_route(&all, "game_mode"), Route::Confirm);
    }

    #[test]
    fn ages_read_naturally() {
        assert_eq!(ago(std::time::Duration::from_secs(10)), "just now");
        assert_eq!(ago(std::time::Duration::from_secs(600)), "10 min ago");
        assert_eq!(ago(std::time::Duration::from_secs(7300)), "2 h ago");
    }
}

/// A Windows Settings page address: "ms-settings:" followed by a page name of
/// letters, digits and dashes only.
fn is_settings_uri(uri: &str) -> bool {
    uri.strip_prefix("ms-settings:")
        .is_some_and(|page| !page.is_empty() && page.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

#[cfg(test)]
mod settings_uri_tests {
    use super::is_settings_uri;

    #[test]
    fn only_plain_settings_pages() {
        assert!(is_settings_uri(crate::findings::hardware::LOCATION_SETTINGS));
        for bad in ["", "ms-settings:", "https://example.com", "ms-settings:x&calc", "ms-settings:a b", "file:///c:/x"]
        {
            assert!(!is_settings_uri(bad), "{bad}");
        }
    }
}
