use eframe::egui::{self, RichText, Ui};

use super::super::onboarding::Target;
use super::super::switch::{pill_switch, switch_state_id, PillSwitch};
use super::super::table::{self, Col};
use super::super::theme::Theme;
use super::super::widgets::{
    self, card, card_title, header_row, primary_button, secondary_button, section_header, status_badge, Tone,
};
use super::super::{After, WardenApp};
use crate::recommend::Recommendation;
use crate::tweaks::{self, Category, Status, Tier, TweakInfo};

impl WardenApp {
    /// Optimize > Tweaks: the whole catalogue, one category at a time.
    pub(in crate::ui) fn page_tweaks(&mut self, ui: &mut Ui) {
        let category = self.tweak_category;
        self.tweak_list(ui, category);
        if category == Category::Performance {
            self.retired_tweaks(ui);
        }
    }

    /// Gaming & Display > Gaming configuration: the read-only Windows audit.
    pub(in crate::ui) fn page_gaming_setup(&mut self, ui: &mut Ui) {
        self.audit_section(ui);
        self.driver_guide_card(ui);
        self.mouse_rate_card(ui);
    }

    /// The opt-in mouse polling-rate measurement (`crate::mouse_rate`): runs
    /// only for a few seconds after Measure, while this page is shown.
    fn mouse_rate_card(&mut self, ui: &mut Ui) {
        use crate::mouse_rate::{Sampler, Step, DURATION_S};
        let t = self.theme;
        let (now, reports, focused) = ui.input(|i| {
            let n = i.events.iter().filter(|e| matches!(e, egui::Event::MouseMoved(_))).count();
            (i.time, n as u32, i.focused)
        });
        if let Some(s) = self.mouse.sampler.as_mut() {
            let taken_at = crate::util::now();
            match s.frame(now, reports, focused, taken_at) {
                Step::Running => ui.ctx().request_repaint(),
                Step::Done(r) => {
                    self.mouse.sampler = None;
                    self.mouse.result = Some(r);
                }
            }
        }
        let running = self.mouse.sampler.as_ref().map(|s| s.elapsed(now));
        let mut start = false;
        section_header(ui, &t, "Mouse", None);
        card(ui, &t, |ui| {
            card_title(ui, &t, "Mouse polling rate");
            widgets::note(
                ui,
                &t,
                "How often the mouse reports its position. Warden counts the reports its own window receives \
                 while you move the mouse, for a few seconds, only when you press Measure. No driver or hook, \
                 nothing in the background, and nothing is changed. Shown as a band, not an exact number.",
            );
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                match running {
                    Some(el) => {
                        widgets::spinner(ui, &t);
                        ui.label(
                            RichText::new(format!(
                                "Move the mouse quickly in circles… {:.0} s",
                                (DURATION_S - el).max(0.0).ceil()
                            ))
                            .color(t.text),
                        );
                    }
                    None => {
                        let label = if self.mouse.result.is_some() { "Measure again" } else { "Measure" };
                        start = ui.add(secondary_button(&t, label)).clicked();
                    }
                }
            });
            if running.is_none() {
                match &self.mouse.result {
                    Some(Ok(m)) => {
                        let f = crate::findings::mouse_finding(m);
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            let tone = if f.severity == crate::findings::Severity::Healthy {
                                Tone::Success
                            } else {
                                Tone::Info
                            };
                            status_badge(ui, &t, m.band.label(), tone);
                            ui.label(RichText::new(&f.found).color(t.text));
                        });
                        widgets::note(ui, &t, &f.why);
                        if let Some(todo) = &f.todo {
                            widgets::note(ui, &t, todo);
                        }
                    }
                    Some(Err(e)) => {
                        widgets::note(ui, &t, e.message());
                    }
                    None => {}
                }
            }
        });
        if start {
            self.mouse.result = None;
            self.mouse.sampler = Some(Sampler::start(now));
            ui.ctx().request_repaint();
        }
    }

    /// One-shot actions (shown on DNS and latency).
    pub(in crate::ui) fn quick_actions(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.busy.is_some();
        let mut flush = false;
        section_header(ui, &t, "Quick actions", Some("One-shot actions. Nothing persistent is changed."));
        card(ui, &t, |ui| {
            // The action and its last result on one line.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let r = ui
                    .add_enabled(!busy, secondary_button(&t, "Flush DNS cache"))
                    .on_hover_text("Same as ipconfig /flushdns. Windows may ask for administrator permission.")
                    .on_disabled_hover_text("Another action is running");
                flush = r.clicked();
                if let Some((ok, text)) = &self.quick_result {
                    ui.label(RichText::new(text).color(if *ok { t.success } else { t.danger }));
                }
            });
        });
        if flush {
            self.spawn_action("Flushing DNS cache", After { quick: true, ..Default::default() }, || {
                match crate::elevated::flush_dns() {
                    Ok(()) => (true, "DNS cache flushed".into()),
                    Err(e) => (false, format!("Flush failed: {e}")),
                }
            });
        }
    }

    /// All tweak cards of one category, with the category and filter chips.
    /// Clear the Tweaks filter of `category` (see [`reset_catalogue_filter`]).
    pub(in crate::ui) fn reset_tweak_filter(&self, category: Category) {
        reset_catalogue_filter(&self.ctx, category);
    }

    pub(in crate::ui) fn tweak_list(&mut self, ui: &mut Ui, category: Category) {
        let t = self.theme;
        let list: Vec<TweakInfo> = self.tweaks.iter().filter(|tw| tw.category == category).cloned().collect();
        if list.is_empty() {
            card(ui, &t, |ui| {
                widgets::empty_state(ui, &t, "No tweaks available in this category", "");
            });
            return;
        }
        let busy = self.busy.is_some();
        let pending = self.pending_tweak();
        let now = ui.input(|i| i.time);
        let recs = self.recommendations();

        // Filter bar (remembered per category for the session).
        let fid = catalogue_filter_id(category);
        let mut filter: CatFilter = ui.data(|d| d.get_temp(fid)).unwrap_or_default();
        let mut cat = category;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            for (c, label) in [(Category::Performance, "Performance"), (Category::Network, "Network")] {
                if ui.add(widgets::chip(&t, label, cat == c)).clicked() {
                    cat = c;
                }
            }
            ui.add_space(2.0);
            ui.separator();
            ui.add_space(2.0);
            for f in CatFilter::ALL {
                if ui.add(widgets::chip(&t, f.label(), filter == f)).clicked() {
                    filter = f;
                }
            }
        });
        ui.data_mut(|d| d.insert_temp(fid, filter));
        self.tweak_category = cat;
        ui.add_space(4.0);

        let mut action = None;
        for (tier, title, note) in [
            (Tier::Recommended, "Recommended", "Start here. Good evidence, clear effects and easy to undo."),
            (
                Tier::Advanced,
                "Advanced / Experimental",
                "Hardware-specific or limited evidence. Read the details (?) before turning one on.",
            ),
            (
                Tier::PerformanceExperimental,
                "Performance Experimental",
                "Possibly better latency or frame-time consistency, but less established. Turning one on asks \
                 you to confirm its trade-offs first. Measure before and after.",
            ),
        ] {
            let rows: Vec<&TweakInfo> = list
                .iter()
                .filter(|tw| tw.tier == tier && filter.keeps(tw, self.status_of(tw.id)))
                .filter(|tw| self.tweak_listed(tw.id))
                .collect();
            if rows.is_empty() {
                continue;
            }
            let top = ui.cursor().top();
            card(ui, &t, |ui| {
                header_row(
                    ui,
                    |ui| {
                        card_title(ui, &t, title);
                        match tier {
                            Tier::Advanced => {
                                status_badge(ui, &t, "Off by default", Tone::Warning);
                            }
                            Tier::PerformanceExperimental => {
                                status_badge(ui, &t, "Opt-in only", Tone::Warning);
                            }
                            Tier::Recommended => {}
                        }
                    },
                    |_| {},
                );
                widgets::note(ui, &t, note);
                ui.add_space(2.0);
                widgets::group(ui, &t, |ui| {
                    // Narrow window: recommendation, then admin / restart, go (both are in the ? popover).
                    let w = table::layout_dropping(ui, &ROW_COLS, &[2, 3]);
                    ui.add_space(4.0);
                    table::header(ui, &t, &w, &["Setting", "Status", "On this PC", "Requires", "", ""]);
                    for (i, tw) in rows.iter().enumerate() {
                        if i > 0 {
                            widgets::divider(ui, &t);
                        }
                        let status = self.status_of(tw.id);
                        let loading = self.loading_tweaks && !self.statuses.contains_key(tw.id);
                        let pending_target = pending.filter(|(id, _)| *id == tw.id).map(|(_, target)| target);
                        let error = track_failed_change(ui, tw.id, pending_target, status, now);
                        let ctx = RowCtx {
                            status,
                            loading,
                            busy,
                            pending: pending_target,
                            error,
                            has_backup: self.tweak_has_backup(tw.id),
                            rec: recs.iter().find(|r| r.id == tw.id),
                        };
                        if let Some(apply) = tweak_row(ui, &t, &w, tw, &ctx) {
                            action = Some((tw.id, apply));
                        }
                    }
                });
            });
            if tier == Tier::Recommended {
                self.tour_mark(ui, Target::Tweaks, top);
            }
        }
        if list.iter().all(|tw| !self.tweak_listed(tw.id) || !filter.keeps(tw, self.status_of(tw.id))) {
            card(ui, &t, |ui| {
                widgets::empty_state(ui, &t, "No settings match this filter", "Choose All to see every setting.")
            });
        }
        if let Some((id, apply)) = action {
            let opt_in = apply && list.iter().any(|tw| tw.id == id && tw.tier.needs_opt_in());
            if opt_in {
                self.confirm_opt_in(id);
            } else if tweaks::drops_connection(id) {
                // The adapter restarts: say so and ask first, both ways.
                if apply {
                    self.confirm_apply_tweak(id);
                } else {
                    self.confirm_revert_tweak(id);
                }
            } else {
                self.run_tweak(id, apply);
            }
        }
    }
}

impl WardenApp {
    /// Retired tweaks that Warden still holds a backup for: shown only so the
    /// earlier change stays identifiable and can be reverted. Never applicable.
    fn retired_tweaks(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let list: Vec<tweaks::RetiredTweak> =
            tweaks::retired().into_iter().filter(|r| self.tweak_has_backup(r.id)).collect();
        if list.is_empty() {
            return;
        }
        section_header(
            ui,
            &t,
            "Retired optimisations",
            Some("No longer offered. Revert restores your earlier values."),
        );
        let busy = self.busy.is_some();
        let mut revert = None;
        // One section, one hairline-separated row per retired tweak.
        card(ui, &t, |ui| {
            for (i, r) in list.iter().enumerate() {
                if i > 0 {
                    widgets::divider(ui, &t);
                }
                header_row(
                    ui,
                    |ui| {
                        card_title(ui, &t, r.name);
                        widgets::tag(ui, &t, "Retired");
                    },
                    |ui| {
                        let hint = "Another action is running";
                        let b = ui
                            .add_enabled(!busy, secondary_button(&t, "Revert"))
                            .on_hover_text("Restore the values you had before Warden changed them")
                            .on_disabled_hover_text(hint);
                        if b.clicked() {
                            revert = Some(r.id);
                        }
                    },
                );
                widgets::note(ui, &t, r.reason);
            }
        });
        if let Some(id) = revert {
            self.revert_retired(id);
        }
    }
}

/// How long the danger outline stays on a switch whose change was not confirmed.
const ERROR_FLASH_SECS: f64 = 1.6;

/// Remembers (in egui memory) the target of a running switch change and, once
/// the operation has finished, flags the switch as failed for a moment if the
/// verified state does not match the target. Returns whether to show the error.
fn track_failed_change(ui: &Ui, id: &'static str, pending: Option<bool>, status: Status, now: f64) -> bool {
    let target_key = switch_state_id(id).with("target");
    let error_key = switch_state_id(id).with("error_until");
    let remaining = ui.ctx().data_mut(|d| {
        if let Some(target) = pending {
            d.insert_temp(target_key, target);
            d.remove::<f64>(error_key);
            return None;
        }
        if let Some(target) = d.get_temp::<bool>(target_key) {
            d.remove::<bool>(target_key);
            if (status == Status::Applied) != target {
                d.insert_temp(error_key, now + ERROR_FLASH_SECS);
            }
        }
        match d.get_temp::<f64>(error_key) {
            Some(until) if now < until => Some(until - now),
            Some(_) => {
                d.remove::<f64>(error_key);
                None
            }
            None => None,
        }
    });
    // Outside `data_mut`: the context lock must not be re-entered.
    if let Some(secs) = remaining {
        ui.ctx().request_repaint_after_secs(secs as f32);
    }
    remaining.is_some()
}

/// Per-row state passed to [`tweak_row`].
struct RowCtx<'a> {
    status: Status,
    loading: bool,
    busy: bool,
    /// Target of a change to *this* tweak that is still running.
    pending: Option<bool>,
    /// The last change to this tweak was not confirmed by Windows.
    error: bool,
    /// Warden holds a backup, so the setting can be reverted. False when the
    /// setting was already in place before Warden (nothing of Warden's to undo).
    has_backup: bool,
    rec: Option<&'a Recommendation>,
}

/// Hover for a switch or Revert that is greyed out because the setting was
/// already this way in Windows (no backup: nothing of Warden's to undo). Says
/// where to change it back, in the direction that is right for the tweak.
fn nothing_to_undo(id: &str) -> &'static str {
    match id {
        "game_dvr_off" => {
            "Background recording is already off in Windows. Warden didn't turn it off, so there is nothing to undo \
             here. To turn it on, use \"Record what happened\" in Settings > Gaming > Captures."
        }
        "network_throttling" | "nagle_off" => {
            "Already set this way, by another tool or by hand. Warden didn't change it, so there is nothing to undo \
             here."
        }
        id if id.starts_with("nic_") => {
            "Already set this way in the network driver. Warden didn't change it, so there is nothing to undo here. \
             To change it, use the Advanced tab of the adapter's properties in Device Manager."
        }
        _ => {
            "Already set this way in Windows. Warden didn't change it, so there is nothing to undo here. To change \
             it back, use Windows Settings."
        }
    }
}

/// Tweaks shown as an on/off switch: genuine reversible binary settings where
/// "on" means the optimisation is active and revert restores the original.
///
/// `power_plan` is deliberately NOT here: applying it switches the *active
/// power plan* to a high-performance one and revert restores whatever plan was
/// active before, so it is a change of selection rather than a single on/off
/// value. It keeps the explicit Apply / Revert buttons.
const SWITCH_TWEAKS: [&str; 9] = [
    "game_mode",
    "game_dvr_off",
    "hags",
    "network_throttling",
    "nagle_off",
    "windowed_opt",
    "nic_rss_on",
    "nic_eee_off",
    "nic_im_off",
];

/// Where the catalogue filter of `category` is kept (egui temp data, per session).
fn catalogue_filter_id(category: Category) -> egui::Id {
    egui::Id::new(("catalogue_filter", category == Category::Network))
}

/// Show every setting of `category` again, so a link that opens the catalogue
/// (Recommendations, Overview) never lands on a filtered list without its row.
fn reset_catalogue_filter(ctx: &egui::Context, category: Category) {
    ctx.data_mut(|d| d.insert_temp(catalogue_filter_id(category), CatFilter::All));
}

/// Catalogue filter (v0.5).
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum CatFilter {
    #[default]
    All,
    Applied,
    Available,
    Restart,
}

impl CatFilter {
    const ALL: [CatFilter; 4] = [CatFilter::All, CatFilter::Applied, CatFilter::Available, CatFilter::Restart];

    fn label(self) -> &'static str {
        match self {
            CatFilter::All => "All",
            CatFilter::Applied => "Applied",
            CatFilter::Available => "Available",
            CatFilter::Restart => "Requires restart",
        }
    }

    /// Pure: does a tweak with this state pass the filter?
    fn keeps(self, tw: &TweakInfo, status: Status) -> bool {
        match self {
            CatFilter::All => true,
            CatFilter::Applied => status == Status::Applied,
            CatFilter::Available => !matches!(status, Status::Applied | Status::Unsupported | Status::Unknown),
            CatFilter::Restart => tw.needs_reboot,
        }
    }
}

/// How Revert works for this tweak (info popover).
fn restore_text(id: &str) -> &'static str {
    match id {
        "power_plan" => {
            "Revert re-activates the power plan you had before. A plan Warden created is removed only if \
                         it is no longer active."
        }
        "windowed_opt" => {
            "Revert puts the value back exactly as it was. If you changed other graphics preferences \
                           in the same value since, only Warden's entry is put back and your changes are kept. If the \
                           entry itself was changed outside Warden, it is left alone."
        }
        "fix_pagefile" => {
            "Revert writes back the page file setting you had (or removes the value if there was none). Takes \
             effect after a restart."
        }
        crate::corrections::TCP_DEFAULTS => {
            "Revert puts back each TCP setting Warden changed to the value you had. A setting changed again after \
             Warden's change is left as it is."
        }
        crate::corrections::OFFLOADS => {
            "Revert writes back each offload's exact earlier value and restarts the adapter (the connection drops \
             for a few seconds; not while a game runs). A setting changed again after Warden's change is left as it \
             is."
        }
        id if crate::corrections::is_power_value(id) => {
            "Revert writes back the value the power plan had before, in the plan Warden changed, even if another \
             plan is active now. If that plan was deleted, there is nothing left to restore."
        }
        "nic_rss_on" | "nic_eee_off" | "nic_im_off" => {
            "Revert restores each adapter's exact original value, or removes Warden's value so the driver default \
             applies again. Takes effect after a restart or re-enabling the adapter."
        }
        _ => {
            "Revert restores the exact values (and their registry types) recorded before Warden changed them, or \
              removes values that didn't exist before. Failed restores are reported and the backup is kept."
        }
    }
}

/// Short text next to the switch describing what its current state means.
fn switch_caption(id: &str, on: bool) -> &'static str {
    match (id, on) {
        ("game_dvr_off", true) => "Recording off",
        ("game_dvr_off", false) => "Recording on",
        ("game_mode", true) => "Game Mode on",
        ("game_mode", false) => "Game Mode off",
        ("hags", true) => "GPU scheduling on",
        ("hags", false) => "Not set by Warden",
        ("nic_eee_off", true) => "EEE off",
        ("nic_eee_off", false) => "EEE on",
        ("nic_im_off", true) => "Moderation off",
        ("nic_im_off", false) => "Moderation on",
        ("nic_rss_on", true) => "RSS on",
        ("nic_rss_on", false) => "RSS off somewhere",
        ("windowed_opt", true) => "On",
        ("windowed_opt", false) => "Off",
        (_, true) => "Active",
        (_, false) => "Off",
    }
}

/// [`switch_caption`], plus HAGS left to the driver: when no value is stored
/// and the driver reports it running, say so, as Gaming configuration does
/// (the switch stays off: it shows Warden's value, which isn't set).
fn state_caption(id: &str, on: bool, status: Status) -> &'static str {
    let driver_on = || {
        crate::tweaks::hags_caps_seen().is_some_and(|c| c.supported && !c.mixed && c.enabled && c.enabled_by_default)
    };
    match (id, status) {
        ("hags", Status::WindowsDefault) if driver_on() => "On (driver default)",
        // No value stored: Windows decides, so "Off" would be a guess.
        ("windowed_opt", Status::WindowsDefault) => "Not set by Warden",
        // Two values that contradict each other.
        ("game_mode", Status::Partial) => "Unclear",
        _ => switch_caption(id, on),
    }
}

/// Width of the status column.
pub(in crate::ui) const STATUS_COL: f32 = 112.0;

/// Name | status | recommendation | admin / restart | ? | control.
const ROW_COLS: [Col; 6] = [
    Col::Flex { weight: 1.0, min: 150.0 },
    Col::Fixed(STATUS_COL),
    Col::Fixed(120.0),
    // Fits "Admin" and "Restart" side by side: they need about 118 pt (114
    // overflowed; a cell now clips instead of widening the row).
    Col::Fixed(124.0),
    Col::Fixed(24.0),
    Col::Fixed(172.0),
];

/// One compact catalogue row. Returns Some(true) to apply, Some(false) to revert.
fn tweak_row(ui: &mut Ui, t: &Theme, w: &[f32], tw: &TweakInfo, c: &RowCtx) -> Option<bool> {
    let mut action = None;
    let hover = if c.loading {
        "Checking current state…"
    } else if c.pending.is_some() {
        "Applying the change and checking the result…"
    } else if c.busy {
        "Another action is running"
    } else if c.status == Status::Unsupported {
        tweaks::unsupported_reason(tw.id)
    } else {
        "Current state could not be read, so it can't be changed safely"
    };
    // The switch can't show an undo then, but Warden still holds the original.
    let undo_hint;
    let hover = if c.has_backup && !c.busy && !c.loading && matches!(c.status, Status::Unsupported | Status::Unknown) {
        undo_hint = format!("{hover}\n\nWarden changed this before. You can undo that on the History page.");
        &undo_hint
    } else {
        hover
    };
    let row_h = 30.0;
    // Widths come from the caller, so the rows line up under its column header.
    table::row(ui, w, row_h, |i, ui| match i {
        0 => {
            table::text_rows(
                ui,
                RichText::new(tw.name).color(t.text),
                &format!("{}\n\n{}", tw.name, tw.impact),
                egui::Sense::hover(),
                2,
            );
        }
        // C11: changed since Windows started, so Windows still uses the earlier value.
        1 if tw.needs_reboot && !c.loading && crate::restart_pending::is_pending(tw.id) => {
            status_badge(ui, t, "Restart needed", Tone::Warning).on_hover_text(if tw.category == Category::Network {
                "Changed since Windows started. Windows uses the new value after a restart, or after re-enabling \
                 the network adapter."
            } else {
                "Changed since Windows started. Windows uses the new value after a restart."
            });
        }
        1 => widgets::status_pill(ui, t, c.status, c.loading),
        2 => {
            if let Some(r) = c.rec {
                let reasons = r.reasons.join("\n\n");
                super::optimize::rec_pill(ui, t, r.status).on_hover_text(reasons);
            }
        }
        3 => {
            ui.spacing_mut().item_spacing.x = 4.0;
            if tw.needs_admin {
                widgets::tag(ui, t, "Admin").on_hover_text(crate::elevated::ASKS_HOVER);
            }
            if tw.needs_reboot {
                status_badge(ui, t, "Restart", Tone::Warning).on_hover_text(if tw.category == Category::Network {
                    "Takes effect after restarting Windows, or after re-enabling the network adapter"
                } else {
                    "Takes effect after restarting Windows"
                });
            }
        }
        4 => info_button(ui, t, tw, c),
        _ => {
            table::trailing(ui, |ui| {
                if SWITCH_TWEAKS.contains(&tw.id) {
                    // On = optimisation verified as active. Partial shows as off
                    // (clicking applies fully); Unknown / Unsupported / loading
                    // cannot be toggled.
                    let on = c.status == Status::Applied;
                    let known = !c.loading && !matches!(c.status, Status::Unknown | Status::Unsupported);
                    // Turning off = reverting Warden's change; only possible with a backup.
                    let undoable = !on || c.has_backup;
                    let enabled = known && !c.busy && undoable;
                    let sw = PillSwitch::new(on, tw.name).pending(c.pending).enabled(enabled).error(c.error);
                    let disabled_hint = if known && !c.busy && !undoable { nothing_to_undo(tw.id) } else { hover };
                    let r = pill_switch(ui, t, sw).on_disabled_hover_text(disabled_hint);
                    let r = if enabled {
                        r.on_hover_text(if on {
                            "Turn off (restores the value you had before Warden)"
                        } else {
                            "Turn on"
                        })
                    } else {
                        r
                    };
                    if r.clicked() {
                        action = Some(!on);
                    }
                    if known {
                        let caption =
                            if c.pending.is_some() { "Checking…" } else { state_caption(tw.id, on, c.status) };
                        let cap = table::caption(ui, t, caption);
                        // A greyed switch says why next to it too, not only on the switch.
                        if !enabled {
                            cap.on_hover_text(disabled_hint);
                        }
                    }
                } else {
                    // Conventional buttons (see SWITCH_TWEAKS for why).
                    let apply = c.status != Status::Applied;
                    let btn = if apply { primary_button(t, "Apply") } else { secondary_button(t, "Revert") };
                    let undoable = apply || c.has_backup;
                    let disabled_hint = if !c.busy && !c.loading && !undoable { nothing_to_undo(tw.id) } else { hover };
                    let r =
                        ui.add_enabled(!c.busy && !c.loading && undoable, btn).on_disabled_hover_text(disabled_hint);
                    let r = if tw.id == "power_plan" {
                        r.on_hover_text(if apply {
                            "Switch to a high-performance power plan"
                        } else {
                            "Restore your previous power plan"
                        })
                    } else {
                        r
                    };
                    if r.clicked() {
                        action = Some(apply);
                    }
                }
            });
        }
    });
    action
}

/// The "?" popover: what, how, evidence, benefit, applicability, trade-offs,
/// restoration and requirements.
fn info_button(ui: &mut Ui, t: &Theme, tw: &TweakInfo, c: &RowCtx) {
    // Compact padding: the theme's 14 px button padding would overflow its column.
    ui.spacing_mut().button_padding = egui::vec2(7.0, 2.0);
    let q = ui
        .add(egui::Button::new(RichText::new("?").strong().color(t.text_muted)).small().corner_radius(10))
        .on_hover_text("What it does, evidence, trade-offs and how to undo it");
    let id = ui.make_persistent_id(("tweak_info", tw.id));
    if q.clicked() {
        ui.memory_mut(|m| m.toggle_popup(id));
    }
    egui::popup_below_widget(ui, id, &q, egui::PopupCloseBehavior::CloseOnClickOutside, |ui| {
        ui.set_max_width(460.0);
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal_wrapped(|ui| {
            ui.label(widgets::title_text(t, tw.name));
            widgets::tag(ui, t, tw.tier.label());
            widgets::class_pill(ui, t, tw.class);
        });
        widgets::labelled_line(ui, t, "What it changes", tw.description);
        widgets::labelled_line(ui, t, "How it works and evidence", tw.rationale);
        widgets::labelled_line(ui, t, "Expected benefit", tw.advantages);
        widgets::labelled_line(ui, t, "Applies to", tw.applies_to);
        if let Some(r) = c.rec {
            let why = r.reasons.join(" ");
            widgets::labelled_line(ui, t, &format!("On this PC: {}", r.status.label()), &why);
        }
        widgets::labelled_line(ui, t, "Trade-offs", tw.downsides);
        widgets::labelled_line(ui, t, "Restoration", restore_text(tw.id));
        let mut req = Vec::new();
        if tw.needs_admin {
            req.push("administrator");
        }
        if tw.needs_reboot {
            req.push("a restart to take effect");
        }
        if !req.is_empty() {
            widgets::labelled_line(ui, t, "Requires", &req.join(", "));
        }
        if c.status == Status::WindowsDefault && tw.id == "hags" {
            widgets::note(
                ui,
                t,
                "HwSchMode isn't set, so Windows and your GPU driver decide whether it is on. Check Settings > System \
                 > Display > Graphics.",
            );
        }
        if c.status == Status::Applied
            && tw.id == "hags"
            && crate::tweaks::hags_caps_seen().is_some_and(|caps| !caps.supported)
        {
            widgets::note(
                ui,
                t,
                "HwSchMode is set to on, but this graphics card's driver doesn't support it, so it has no effect. \
                 If Warden set it, turning the switch off restores the value you had before.",
            );
        }
        if c.status == Status::Partial {
            let note = if tw.id == "hags" {
                "HwSchMode has a value Windows doesn't document (1 is off, 2 is on). Turning it on sets 2."
            } else {
                "Only partly applied. Turning it on applies it fully."
            };
            widgets::note(ui, t, note);
        }
    });
}

/// Body of the explicit opt-in shown before a Performance Experimental tweak
/// is applied: what it changes, where it applies, the evidence, the
/// trade-offs, how it is restored and how to measure it. `ack` is the
/// "I understand" tick that enables the Turn on button.
pub(in crate::ui) fn opt_in_body(ui: &mut Ui, t: &Theme, tw: &TweakInfo, ack: &mut bool) {
    // The dialog title already names the tier; the name and class pill share one line.
    ui.horizontal(|ui| {
        ui.label(widgets::title_text(t, tw.name));
        widgets::class_pill(ui, t, tw.class);
    });
    ui.label(
        RichText::new(
            "Less established than Warden's other settings. It may make no difference on your PC, and Warden \
             makes no promise that it raises FPS, improves 1% lows or lowers latency.",
        )
        .size(12.5)
        .color(t.warning),
    );
    egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        widgets::labelled_line(ui, t, "What it changes", tw.description);
        widgets::labelled_line(ui, t, "Supported hardware", tw.applies_to);
        widgets::labelled_line(ui, t, "Possible benefit", tw.advantages);
        widgets::labelled_line(ui, t, "Evidence", tw.rationale);
        widgets::labelled_line(ui, t, "Trade-offs and warnings", tw.downsides);
        widgets::labelled_line(ui, t, "Restoration", restore_text(tw.id));
        widgets::labelled_line(ui, t, "How to tell whether it helped", MEASURE_TEXT);
        let mut req = Vec::new();
        if tw.needs_admin {
            req.push("administrator rights");
        }
        if tw.needs_reboot {
            req.push("a restart (or re-enabling the adapter) to take effect");
        }
        if !req.is_empty() {
            widgets::labelled_line(ui, t, "Requires", &req.join(", "));
        }
    });
    ui.checkbox(ack, "I understand this is experimental and may not help");
}

/// How to judge a Performance Experimental setting (also docs/optimizations.md).
const MEASURE_TEXT: &str = "Record at least 3 runs of the same scene with the same game settings before turning it \
     on and 3 after (5 or more if your runs vary a lot), with the PC warmed up and nothing else running, then \
     compare them on Benchmarks. One run each can't separate a change from normal variation. Driver or game \
     updates between the runs make the comparison meaningless.";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters() {
        let all = tweaks::all();
        let hags = all.iter().find(|t| t.id == "hags").unwrap();
        let gm = all.iter().find(|t| t.id == "game_mode").unwrap();
        assert!(CatFilter::Applied.keeps(gm, Status::Applied));
        assert!(!CatFilter::Applied.keeps(gm, Status::NotApplied));
        assert!(CatFilter::Available.keeps(gm, Status::WindowsDefault));
        assert!(!CatFilter::Available.keeps(gm, Status::Unsupported), "unsupported is not 'available'");
        // A caption never says Off where Warden doesn't know that.
        assert_eq!(state_caption("windowed_opt", false, Status::WindowsDefault), "Not set by Warden");
        assert_eq!(state_caption("windowed_opt", false, Status::NotApplied), "Off");
        assert_eq!(state_caption("game_mode", false, Status::Partial), "Unclear");
        // Advice someone can follow: Windows Settings has no switch for these.
        for id in ["network_throttling", "nagle_off", "nic_rss_on"] {
            assert!(!nothing_to_undo(id).contains("Windows Settings"), "{id}");
        }
        assert!(CatFilter::Restart.keeps(hags, Status::Applied));
        assert!(!CatFilter::Restart.keeps(gm, Status::NotApplied));
    }

    #[test]
    fn every_binary_tweak_is_a_switch_and_every_tweak_has_restore_text() {
        for tw in tweaks::all() {
            assert!(
                tw.id == "power_plan" || crate::corrections::is_correction(tw.id) || SWITCH_TWEAKS.contains(&tw.id),
                "{}",
                tw.id
            );
            assert!(!restore_text(tw.id).is_empty());
        }
    }
}
