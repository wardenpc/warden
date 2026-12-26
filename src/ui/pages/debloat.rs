//! Optimize > Debloat: the catalogue against this PC (`crate::debloat`).
//! Read-only in this version of the page: what is installed or running, what
//! each item does, what stops working, and why an item is or isn't offered.

use eframe::egui::{self, RichText, Ui};

use super::super::theme::Theme;
use super::super::widgets::{self, card, card_title, Tone};
use super::super::{After, GenericConfirm, WardenApp};
use super::system::Loader;
use crate::debloat::{self, Class, Item, Kind, Offer, State, CATALOGUE, EXPLAINED};

/// The standing notice (maintainer condition 4). Always at the top of the page.
const GAMING_ONLY: &str = "Debloating is for PCs used only for gaming. It frees a little memory and background \
                           activity, but everyday features stop working: for example Snipping Tool, Calendar or \
                           printing, depending on what you pick. Independent tests found no meaningful frame-rate \
                           gain from debloating alone; measure your own result with Test a change.";

#[derive(Default)]
pub(in crate::ui) struct DebloatState {
    loader: Loader<State>,
    /// Warden changed something since the lists were read.
    pub(in crate::ui) stale: bool,
}

impl WardenApp {
    pub(in crate::ui) fn debloat_enter(&mut self, force: bool) {
        self.debloat.loader.poll();
        if self.debloat.loader.loading || (self.debloat.loader.data.is_some() && !force && !self.debloat.stale) {
            return;
        }
        self.debloat.stale = false;
        let ctx = self.ctx.clone();
        self.debloat.loader.request(&ctx, "apps and services", debloat::probe::read);
    }

    pub(in crate::ui) fn page_debloat(&mut self, ui: &mut Ui) {
        let t = self.theme;
        self.debloat.loader.poll();
        let top = ui.cursor().top();
        widgets::callout(ui, &t, widgets::Tone::Warning, Some("For gaming-only PCs"), GAMING_ONLY);
        self.tour_mark_span(ui, super::super::onboarding::Target::Debloat, top, ui.cursor().top());
        ui.add_space(8.0);

        let l = &self.debloat.loader;
        let Some(state) = l.data.as_ref() else {
            card(ui, &t, |ui| {
                if let Some(e) = &l.error {
                    widgets::error_line(ui, &t, e, "Press Refresh above to try again.");
                } else {
                    widgets::loading_line(ui, &t, "Checking apps and services…");
                }
            });
            return;
        };

        let assessed: Vec<(&'static Item, Offer)> = CATALOGUE.iter().map(|i| (i, debloat::assess(i, state))).collect();
        let pick =
            |f: fn(&Offer) -> bool| -> Vec<&(&'static Item, Offer)> { assessed.iter().filter(|(_, o)| f(o)).collect() };
        let changed = pick(|o| matches!(o, Offer::ChangedByWarden));
        let available = pick(|o| matches!(o, Offer::Available));
        let no_gain = pick(|o| matches!(o, Offer::NothingToGain(_)));
        let other = pick(|o| matches!(o, Offer::Done(_) | Offer::NotApplicable(_) | Offer::Unknown(_)));
        let busy = self.busy.is_some();
        let mut act: Option<&'static Item> = None;

        if !changed.is_empty() {
            card(ui, &t, |ui| {
                card_title(ui, &t, "Changed by Warden");
                widgets::note(
                    ui,
                    &t,
                    "Warden recorded the values these had before and puts those values back exactly. Service \
                     changes take effect after a restart.",
                );
                if let Some(i) = item_group(ui, &t, &changed, false, busy) {
                    act = Some(i);
                }
            });
        }

        card(ui, &t, |ui| {
            card_title(ui, &t, "Can be removed or turned off on this PC");
            widgets::note(
                ui,
                &t,
                "Each item says what stops working. Apps are removed for your account only, with anything they \
                 kept only on this PC; services and the \
                 Widgets policy need administrator rights, and Restore puts their values back exactly as they \
                 were (an empty policy registry key Warden created may remain).",
            );
            if available.is_empty() {
                widgets::muted(ui, &t, "Nothing in Warden's list applies to this PC.");
            }
            if let Some(i) = item_group(ui, &t, &available, true, busy) {
                act = Some(i);
            }
        });

        if !no_gain.is_empty() {
            card(ui, &t, |ui| {
                card_title(ui, &t, "Nothing to gain here");
                widgets::note(
                    ui,
                    &t,
                    "These are on this PC but only start when something needs them, so turning them off would \
                     change nothing you could measure.",
                );
                // Rows here offer nothing to click.
                let _ = item_group(ui, &t, &no_gain, false, busy);
            });
        }

        card(ui, &t, |ui| {
            egui::CollapsingHeader::new(
                RichText::new(format!("Already off or not on this PC ({})", other.len())).color(t.text),
            )
            .id_salt("debloat_other")
            .default_open(false)
            .show(ui, |ui| {
                // Rows here offer nothing to click.
                let _ = item_group(ui, &t, &other, false, busy);
            });
            egui::CollapsingHeader::new(RichText::new("Looked at and not offered").color(t.text))
                .id_salt("debloat_explained")
                .default_open(false)
                .show(ui, |ui| {
                    for e in EXPLAINED {
                        widgets::labelled_line(ui, &t, e.name, e.why);
                        ui.add_space(2.0);
                    }
                });
        });

        if let Some(item) = act {
            let restore = changed.iter().any(|(i, _)| i.id == item.id);
            self.debloat_confirm(item, restore);
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn debloat_test_confirm(&mut self, id: &str, restore: bool) {
        self.debloat_confirm(CATALOGUE.iter().find(|i| i.id == id).unwrap(), restore);
    }

    /// Ask first, listing exactly what changes and what stops working.
    fn debloat_confirm(&mut self, item: &'static Item, restore: bool) {
        let refresh =
            After { tweaks: true, then: Some(|app: &mut WardenApp| app.debloat_enter(true)), ..Default::default() };
        let name = item.name;
        let id = item.id;
        let when = takes_effect(&item.kind);
        let c = if restore {
            GenericConfirm {
                title: format!("Restore {name}"),
                lines: vec![format!("Put back the setting Warden recorded before changing {name}.")],
                note: Some(format!("Needs administrator rights. Takes effect {when}.")),
                confirm_label: "Restore".into(),
                danger: false,
                busy_label: format!("Restoring {name}"),
                after: refresh,
                action: Box::new(move || {
                    let r = crate::elevated::revert_tweak(id);
                    match (r, crate::tweaks::has_backup(id)) {
                        (Ok(()), false) => (true, format!("Restored {name}. Takes full effect {when}.")),
                        (Ok(()), true) => (false, format!("{name}: some values are still waiting to be restored")),
                        (Err(e), _) => (false, format!("{name}: {e}")),
                    }
                }),
            }
        } else {
            let (what, label, note) = match item.kind {
                Kind::App { store_id: Some(_), .. } => (
                    format!("Remove {name} for your account."),
                    "Remove",
                    "Anything the app kept only on this PC is deleted with it. To get the app back, reinstall it \
                     from the Microsoft Store (the link is in the item's details). Warden records the removal in \
                     History.",
                ),
                Kind::App { store_id: None, .. } => (
                    format!("Remove {name} for your account."),
                    "Remove",
                    "This can't be undone: Microsoft has retired this app, so it can't be reinstalled. Anything \
                     the app kept only on this PC is deleted with it. Warden records the removal in History.",
                ),
                Kind::Service { target: debloat::StartType::Manual, .. } => (
                    format!("Set {name} to start only when needed."),
                    "Set to Manual",
                    "Needs administrator rights. Warden asks Windows for a restore point first. Takes effect \
                     after a restart. Restore puts back exactly what was there.",
                ),
                Kind::Service { .. } => (
                    format!("Disable {name}."),
                    "Disable",
                    "Needs administrator rights. Warden asks Windows for a restore point first. Takes effect \
                     after a restart. Restore puts back exactly what was there.",
                ),
                Kind::Policy { .. } => (
                    format!("Turn off {name} with Microsoft's documented policy."),
                    "Turn off",
                    "Needs administrator rights. Warden asks Windows for a restore point first. Takes effect \
                     after signing out. Restore puts back exactly the value that was there (an empty policy \
                     registry key Warden created may remain).",
                ),
            };
            let app = matches!(item.kind, Kind::App { .. });
            GenericConfirm {
                title: format!("{label}: {name}"),
                lines: confirm_lines(item, what),
                note: Some(note.into()),
                confirm_label: label.into(),
                danger: true,
                busy_label: format!("Changing {name}"),
                after: refresh,
                action: Box::new(move || {
                    if app {
                        return match debloat::remove_app(id) {
                            Ok(()) => (true, format!("Removed {name} for your account.")),
                            Err(e) => (false, format!("{name}: {e}")),
                        };
                    }
                    // A Windows restore point first, as for profile switches.
                    // Warden's own record is what Restore uses; this is extra.
                    // One batch: a refused Windows prompt isn't asked again.
                    let (rp, r) = crate::elevated::batch(|| {
                        let rp = match crate::elevated::create_restore_point(&format!("before debloat {name}")) {
                            Ok(_) => "A restore point was requested first.",
                            Err(_) => "No restore point could be made; Warden's own record restores it.",
                        };
                        (rp, crate::elevated::apply_tweak(id))
                    });
                    match (r, crate::tweaks::status(id)) {
                        (Err(e), _) => (false, format!("{name}: {e}")),
                        (Ok(()), crate::tweaks::Status::Applied) => {
                            (true, format!("Changed and verified: {name}. Takes full effect {when}. {rp}"))
                        }
                        (Ok(()), _) => (false, format!("{name}: Windows doesn't show the new setting yet")),
                    }
                }),
            }
        };
        self.confirm_generic(c);
    }
}

/// The confirmation's lines for a change: what happens, what stops working,
/// and for a retired app that it can't be reinstalled.
fn confirm_lines(item: &Item, what: String) -> Vec<String> {
    let mut lines = vec![what, format!("Stops working: {}", item.loses)];
    if matches!(item.kind, Kind::App { .. }) && !debloat::reinstallable(item) {
        lines.push(format!("Can't be reinstalled: {}", debloat::RETIRED));
    }
    lines.push("For gaming-only PCs.".into());
    lines
}

/// When a change or restore takes full effect: a policy (Widgets) after
/// signing out, a service after a restart.
fn takes_effect(kind: &Kind) -> &'static str {
    match kind {
        Kind::Policy { .. } => "after signing out",
        Kind::App { .. } | Kind::Service { .. } => "after a restart",
    }
}

fn offer_badge(o: &Offer) -> (&'static str, Tone, Option<&str>) {
    match o {
        Offer::ChangedByWarden => ("Changed by Warden", Tone::Info, None),
        Offer::Available => ("Can change", Tone::Info, None),
        Offer::Done(w) => ("Already off", Tone::Success, Some(w)),
        Offer::NothingToGain(w) => ("Nothing to gain", Tone::Muted, Some(w)),
        Offer::NotApplicable(w) => ("Not on this PC", Tone::Muted, Some(w)),
        Offer::Unknown(w) => ("Couldn't check", Tone::Warning, Some(w)),
    }
}

/// `full`: show what stops working up front (items that can be changed); the
/// other lists keep it in the details. True when its button was pressed.
/// Rows on one raised group; the item whose button was pressed, if any.
fn item_group(
    ui: &mut Ui,
    t: &Theme,
    items: &[&(&'static Item, Offer)],
    full: bool,
    busy: bool,
) -> Option<&'static Item> {
    if items.is_empty() {
        return None;
    }
    let mut act = None;
    widgets::group(ui, t, |ui| {
        for (n, (item, offer)) in items.iter().enumerate() {
            if n > 0 {
                widgets::group_rule(ui, t);
            }
            if item_row(ui, t, item, offer, full, busy) {
                act = Some(*item);
            }
        }
    });
    act
}

fn item_row(ui: &mut Ui, t: &Theme, item: &Item, offer: &Offer, full: bool, busy: bool) -> bool {
    let button = match (offer, &item.kind) {
        (Offer::ChangedByWarden, _) => Some("Restore"),
        (Offer::Available, Kind::App { .. }) => Some("Remove"),
        (Offer::Available, Kind::Service { target: debloat::StartType::Manual, .. }) => Some("Set to Manual"),
        (Offer::Available, Kind::Service { .. }) => Some("Disable"),
        (Offer::Available, Kind::Policy { .. }) => Some("Turn off"),
        _ => None,
    };
    let mut pressed = false;
    if let Some(label) = button {
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                pressed = ui
                    .add_enabled(!busy, widgets::secondary_button(t, label))
                    .on_disabled_hover_text("Another action is running")
                    .clicked();
                // The name last, in the width the button leaves.
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.add(egui::Label::new(widgets::title_text(t, item.name)).truncate());
                });
            });
        });
    }
    ui.horizontal_wrapped(|ui| {
        if button.is_none() {
            ui.label(widgets::title_text(t, item.name));
        }
        let tone = match item.class {
            Class::Recommended => Tone::Success,
            Class::Situational => Tone::Warning,
        };
        widgets::status_badge(ui, t, item.class.label(), tone);
        let (label, tone, _) = offer_badge(offer);
        widgets::status_badge(ui, t, label, tone);
        let kind = match item.kind {
            Kind::App { .. } => "App, your account",
            Kind::Service { .. } => "Service, administrator",
            Kind::Policy { .. } => "Policy, administrator",
        };
        widgets::tag(ui, t, kind);
    });
    if let (_, _, Some(why)) = offer_badge(offer) {
        widgets::note(ui, t, why);
    }
    if full {
        widgets::labelled_line(ui, t, "Stops working", item.loses);
    }
    // A retired app can't come back: say so up front, not only in the details.
    if matches!(item.kind, Kind::App { .. }) && !debloat::reinstallable(item) {
        widgets::labelled_line(ui, t, "Can't be reinstalled", debloat::RETIRED);
    }
    egui::CollapsingHeader::new(RichText::new("Details and how to restore").color(t.text_muted))
        .id_salt(("debloat_item", item.id))
        .default_open(false)
        .show(ui, |ui| {
            widgets::labelled_line(ui, t, "What it is", item.what);
            if !full {
                widgets::labelled_line(ui, t, "Stops working", item.loses);
            }
            widgets::labelled_line(ui, t, "Benefit", item.benefit);
            widgets::labelled_line(ui, t, "Restore", item.restore);
            ui.horizontal_wrapped(|ui| {
                if let Kind::App { store_id: Some(store_id), .. } = item.kind {
                    let url = format!("https://apps.microsoft.com/detail/{store_id}");
                    ui.hyperlink_to(RichText::new("Microsoft Store page").size(widgets::NOTE_SIZE), &url)
                        .on_hover_text(&url);
                }
                for (i, url) in item.sources.iter().enumerate() {
                    ui.hyperlink_to(RichText::new(format!("Source {}", i + 1)).size(widgets::NOTE_SIZE), *url)
                        .on_hover_text(*url);
                }
            });
        });
    pressed
}

/// A read is running (the page header disables Refresh meanwhile).
impl DebloatState {
    pub(super) fn reading(&self) -> bool {
        self.loader.loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn policies_take_effect_after_sign_out_services_after_restart() {
        for item in CATALOGUE {
            let when = takes_effect(&item.kind);
            match item.kind {
                Kind::Policy { .. } => assert_eq!(when, "after signing out", "{}", item.id),
                Kind::Service { .. } => assert_eq!(when, "after a restart", "{}", item.id),
                Kind::App { .. } => {}
            }
        }
        assert!(CATALOGUE.iter().any(|i| matches!(i.kind, Kind::Policy { .. })));
    }

    #[test]
    fn a_retired_app_confirmation_says_it_cant_be_reinstalled() {
        let mut retired = 0;
        for item in CATALOGUE.iter().filter(|i| matches!(i.kind, Kind::App { .. })) {
            let text = confirm_lines(item, "x".into()).join(" ");
            assert!(text.contains(item.loses), "{}", item.id);
            if debloat::reinstallable(item) {
                assert!(!text.contains("Can't be reinstalled"), "{}", item.id);
            } else {
                retired += 1;
                assert!(text.contains("Can't be reinstalled") && text.contains("retired"), "{}", item.id);
            }
        }
        assert!(retired >= 2, "Cortana and Skype have no Store page");
    }
}
