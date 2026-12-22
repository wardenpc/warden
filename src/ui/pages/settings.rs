use eframe::egui::{
    self, pos2, vec2, Align, Align2, CornerRadius, FontId, Layout, Rect, RichText, Sense, Stroke, StrokeKind, Ui,
};

use super::super::surface;
use super::super::switch::{self, pill_switch, PillSwitch, TRACK_SIZE};
use super::super::theme::{self, contrast_ratio, mix, semibold, Theme, ThemeId, ACCENT_PRESETS};
use super::super::widgets::{self, line_graph, primary_button, secondary_button, LineGraph, Series};
use super::super::{WardenApp, APP_VERSION, TAGLINE};
use crate::app_update::Found;
use crate::settings::Motion;

/// What "Check for updates" is doing or last found.
#[derive(Clone, Debug, Default, PartialEq)]
pub(in crate::ui) enum Update {
    #[default]
    NotChecked,
    Checking,
    Done(Result<Found, String>),
}

pub(in crate::ui) type UpdateCheck = std::sync::Arc<std::sync::Mutex<Update>>;

const PREVIEW_SIZE: [f32; 2] = [140.0, 88.0];
/// Space between a settings row's text and its control.
const ROW_GAP: f32 = 24.0;
/// Narrowest text column next to a control; below it the control moves under
/// the text instead of squeezing it.
const MIN_TEXT_WIDTH: f32 = 220.0;

impl WardenApp {
    pub(in crate::ui) fn page_settings(&mut self, ui: &mut Ui) {
        self.general_card(ui);
        let top = ui.cursor().top();
        self.knowledge_card(ui);
        // The tour highlights Hardware knowledge and the Performance Mode row
        // (marked in appearance_card), leaving room for its callout between them.
        self.tour_mark_span(
            ui,
            super::super::onboarding::Target::Settings,
            top,
            ui.cursor().top() - theme::tokens::SP_XL,
        );
        self.appearance_card(ui);
        self.accent_card(ui);
        self.help_card(ui);
        self.about_card(ui);
    }

    /// The hardware knowledge catalogue: online updates on or off, the
    /// version in use and the last check.
    fn knowledge_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let on = self.settings.catalogue_updates;
        let catalogue = crate::knowledge::catalogue::active();
        let status = crate::knowledge::update::status_text(on);
        let mut set = None;
        widgets::grouped(ui, &t, "Hardware knowledge", |ui| {
            setting_row(
                ui,
                &t,
                "Online updates",
                "BIOS settings, menu paths and board facts come from a signed catalogue built into Warden. When \
                 online updates are set up and on, Warden checks at most once a day for a newer one. Requests \
                 never include anything about this PC.",
                TRACK_SIZE.x,
                |ui| {
                    ui.add_space(2.0);
                    widgets::note(ui, &t, &status);
                },
                |ui| {
                    // A build without an update address can't check online:
                    // the switch shows off and greyed, matching the line beside it.
                    let available = crate::knowledge::update::base_url().is_some();
                    let hover = if !available {
                        "Online updates aren't set up in this build, so there is nothing to turn on"
                    } else if on {
                        "Turn off: keep using the catalogue Warden has"
                    } else {
                        "Turn on: check for a newer catalogue at most once a day"
                    };
                    let r = pill_switch(ui, &t, PillSwitch::new(on && available, "Online updates").enabled(available))
                        .on_hover_text(hover)
                        .on_disabled_hover_text(hover);
                    if available && r.clicked() {
                        set = Some(!on);
                    }
                },
            );
            row_rule(ui, &t);
            // The catalogue in use: its version as a badge, where it came from below.
            let badge = format!("Version {}", catalogue.version);
            let badge_w = ui.fonts(|f| {
                f.layout_no_wrap(badge.clone(), FontId::proportional(widgets::CAPTION_SIZE), egui::Color32::PLACEHOLDER)
                    .size()
                    .x
            }) + 30.0;
            setting_row(
                ui,
                &t,
                "Catalogue in use",
                &format!("{}.", crate::util::capitalise(&catalogue.describe())),
                badge_w,
                |ui| {
                    if catalogue.skipped > 0 {
                        widgets::note(
                            ui,
                            &t,
                            format!("{} entries need a newer Warden and are left out.", catalogue.skipped),
                        );
                    }
                },
                |ui| {
                    widgets::status_badge(ui, &t, &badge, widgets::Tone::Info);
                },
            );
        });
        if let Some(v) = set {
            self.settings.catalogue_updates = v;
            self.settings_dirty = Some(std::time::Instant::now());
            if v {
                crate::knowledge::update::start(true);
            }
        }
    }

    /// Reopen the welcome screen or the guided tour.
    fn help_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let mut welcome = false;
        let mut tour = false;
        let mut whats_new = false;
        let control_w = button_width(ui, "Take the tour", semibold(13.5), 14.0)
            + 8.0
            + button_width(ui, "Show welcome screen", FontId::proportional(13.5), 12.0);
        widgets::grouped(ui, &t, "Help", |ui| {
            setting_row(
                ui,
                &t,
                "New to Warden?",
                "The tour shows the main pages in about a minute.",
                control_w,
                |_| {},
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    // Right-to-left: the primary action ends up on the left.
                    welcome = ui.add(secondary_button(&t, "Show welcome screen")).clicked();
                    tour = ui.add(primary_button(&t, "Take the tour")).clicked();
                },
            );
            row_rule(ui, &t);
            let new_w = button_width(ui, "Show what's new", FontId::proportional(13.5), 12.0);
            setting_row(
                ui,
                &t,
                "What's new",
                &format!("The highlights of Warden {}.", super::super::onboarding::WHATS_NEW_VERSION),
                new_w,
                |_| {},
                |ui| {
                    whats_new = ui.add(secondary_button(&t, "Show what's new")).clicked();
                },
            );
        });
        if tour {
            self.start_tour();
        } else if welcome {
            self.open_welcome();
        } else if whats_new {
            self.open_whats_new();
        }
    }

    /// Close to tray (with its failure explanation and Try again) and Motion.
    fn general_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let tray_on = self.settings.minimize_to_tray;
        let tray_error = self.life.tray_error.clone();
        let motion = self.settings.motion;
        let perf = self.settings.performance_mode;
        let mut set_tray = None;
        let mut retry = false;
        let mut set_motion = None;
        let motion_w = Motion::ALL.iter().map(|m| button_width(ui, m.label(), semibold(12.5), 10.0)).sum::<f32>()
            + 6.0 * (Motion::ALL.len() - 1) as f32;

        widgets::grouped(ui, &t, "General", |ui| {
            setting_row(
                ui,
                &t,
                "Close to tray",
                "Closing Warden hides it to the notification area instead of exiting. Choose Exit in the icon's \
                 menu to close it. Warden is never added to Windows startup.",
                TRACK_SIZE.x,
                |ui| {
                    if let Some(err) = &tray_error {
                        ui.add_space(2.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            ui.label(RichText::new(err).color(t.danger));
                            if tray_on
                                && ui
                                    .add(secondary_button(&t, "Try again"))
                                    .on_hover_text("Add the notification-area icon again")
                                    .clicked()
                            {
                                retry = true;
                            }
                        });
                    }
                },
                |ui| {
                    let sw = PillSwitch::new(tray_on, "Close to tray").error(tray_on && tray_error.is_some());
                    let r = pill_switch(ui, &t, sw).on_hover_text(if tray_on {
                        "Turn off: closing Warden exits it"
                    } else {
                        "Turn on: closing Warden hides it in the notification area"
                    });
                    if r.clicked() {
                        set_tray = Some(!tray_on);
                    }
                },
            );

            row_rule(ui, &t);
            setting_row(
                ui,
                &t,
                "Motion",
                if perf {
                    "Off while Performance Mode is on. Your choice is kept for when you turn it off."
                } else {
                    "Animation of switches, page changes and other controls. Follow Windows uses the \"Animation \
                     effects\" setting in Windows."
                },
                motion_w,
                |_| {},
                |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    // Right-to-left layout: add in reverse so they read left to right.
                    for m in Motion::ALL.iter().rev().copied() {
                        let selected = m == motion;
                        let r = ui.add_enabled(!perf, widgets::chip(&t, m.label(), selected));
                        r.widget_info(|| {
                            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, m.label())
                        });
                        let r = r.on_hover_text(match m {
                            Motion::FollowWindows => "Animate when Windows' animation effects are on",
                            Motion::On => "Always animate",
                            Motion::Reduced => "No animation",
                        });
                        if r.clicked() && !selected {
                            set_motion = Some(m);
                        }
                    }
                },
            );
        });

        if let Some(on) = set_tray {
            self.set_minimize_to_tray(on);
        }
        if retry {
            self.retry_tray();
        }
        if let Some(m) = set_motion {
            self.settings.motion = m;
            switch::set_motion(m);
            // egui's own animation time follows Motion too.
            self.appearance_changed();
        }
    }

    fn appearance_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let perf = self.settings.performance_mode;
        let glass_setting = self.settings.glass;
        let mut pick = None;
        let mut glass = None;
        let mut set_perf = None;
        let accent_override = self.settings.accent_color();
        widgets::grouped(ui, &t, "Appearance", |ui| {
            widgets::note(ui, &t, "Choose a theme. Changes apply instantly and are saved automatically.");
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = vec2(10.0, 10.0);
                for id in ThemeId::ALL {
                    // Previews follow glass and Performance Mode, so they show what you get.
                    let preview = Theme::build(id, accent_override).with_lite(perf).with_glass(t.glass);
                    let r = theme_preview(ui, &t, &preview, id == t.id).on_hover_text(id.describe());
                    if r.clicked() && id != t.id {
                        pick = Some(id);
                    }
                }
            });
            row_rule(ui, &t);
            let perf_top = ui.cursor().top();
            setting_row(
                ui,
                &t,
                "Performance Mode",
                "Changes only how Warden looks, not Windows or your games: no glass, shadows, gradients or animation, \
                 and fewer repaints while something loads. Every feature stays, and it works with any theme.",
                TRACK_SIZE.x,
                |_| {},
                |ui| {
                    let r = pill_switch(ui, &t, PillSwitch::new(perf, "Performance Mode")).on_hover_text(if perf {
                        "Turn off: glass, depth and motion come back as you had them"
                    } else {
                        "Turn on: the lightest way to draw Warden"
                    });
                    if r.clicked() {
                        set_perf = Some(!perf);
                    }
                },
            );
            self.tour_mark_span(ui, super::super::onboarding::Target::Settings, perf_top, ui.cursor().top());
            row_rule(ui, &t);
            setting_row(
                ui,
                &t,
                "Glass effects",
                if perf {
                    "Off while Performance Mode is on. Your choice is kept for when you turn it off."
                } else {
                    "Frosted menus, tooltips and dialogs, and Windows' own backdrop behind the sidebar when \
                     Windows transparency effects are on. Content stays crisp. Turn it off for fully opaque \
                     surfaces with the same layout."
                },
                TRACK_SIZE.x,
                |_| {},
                |ui| {
                    let sw = PillSwitch::new(glass_setting, "Glass effects").enabled(!perf);
                    let r = pill_switch(ui, &t, sw)
                        .on_hover_text(if glass_setting {
                            "Turn off: fully opaque surfaces, same layout"
                        } else {
                            "Turn on: frosted floating surfaces and a translucent sidebar"
                        })
                        .on_disabled_hover_text("Performance Mode turns glass off");
                    if r.clicked() {
                        glass = Some(!glass_setting);
                    }
                },
            );
        });
        if let Some(id) = pick {
            self.set_theme(id);
        }
        if let Some(on) = glass {
            self.settings.glass = on;
            self.appearance_changed();
        }
        if let Some(on) = set_perf {
            self.settings.performance_mode = on;
            switch::set_performance_mode(on);
            self.appearance_changed();
        }
    }

    fn accent_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let mut new_accent: Option<Option<egui::Color32>> = None;
        let mut typed: Option<egui::Color32> = None;
        let has_override = self.settings.accent.is_some();

        widgets::grouped(ui, &t, "Accent", |ui| {
            widgets::note(ui, &t, "Used for primary buttons, selection and graphs. Status colours stay semantic.");

            // Preset swatches
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                for (name, color) in ACCENT_PRESETS {
                    let (rect, resp) = ui.allocate_exact_size(vec2(30.0, 30.0), Sense::click());
                    let selected = t.accent == color;
                    resp.widget_info(|| {
                        egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, name)
                    });
                    let p = ui.painter();
                    p.circle_filled(rect.center(), 11.0, color);
                    p.circle_stroke(rect.center(), 11.0, Stroke::new(1.0_f32, t.border));
                    if selected {
                        p.circle_stroke(rect.center(), 14.0, Stroke::new(2.0_f32, t.text));
                    } else if resp.hovered() {
                        p.circle_stroke(rect.center(), 14.0, Stroke::new(1.0_f32, t.text_muted));
                    }
                    // Keyboard focus: the shared accent focus ring, also on
                    // the selected swatch.
                    if resp.has_focus() {
                        p.circle_stroke(rect.center(), 16.5, Stroke::new(1.5_f32, t.accent_ink));
                    }
                    if resp.on_hover_text(name).clicked() {
                        new_accent = Some(Some(color));
                    }
                }
            });

            // Custom colour: picker + hex field
            row_rule(ui, &t);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new("Custom").color(t.text));
                ui.add_space(4.0);
                let mut rgb = self.accent_edit.rgb;
                if egui::color_picker::color_edit_button_srgb(ui, &mut rgb).changed() {
                    self.accent_edit.rgb = rgb;
                    new_accent = Some(Some(egui::Color32::from_rgb(rgb[0], rgb[1], rgb[2])));
                }
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.accent_edit.hex)
                        .hint_text("#RRGGBB")
                        .desired_width(96.0)
                        .char_limit(7)
                        .margin(egui::Margin::symmetric(8, 6)),
                );
                if edit.changed() || edit.lost_focus() {
                    let text = self.accent_edit.hex.trim().to_string();
                    match theme::parse_hex(&text) {
                        Some(c) => {
                            self.accent_edit.hex_error = None;
                            if edit.changed() {
                                typed = Some(c);
                            }
                        }
                        // Don't nag while a short value is still being typed.
                        None if text.trim_start_matches('#').len() >= 6 || edit.lost_focus() => {
                            self.accent_edit.hex_error = Some("Enter a colour as #RRGGBB (e.g. #6495FF)".into());
                        }
                        None => self.accent_edit.hex_error = None,
                    }
                }
                if edit.lost_focus() && self.accent_edit.hex_error.is_none() {
                    self.accent_edit.hex = theme::to_hex(t.accent);
                }
                let r = ui
                    .add_enabled(has_override, secondary_button(&t, "Reset to theme default"))
                    .on_disabled_hover_text("Already using the theme's own accent");
                if r.clicked() {
                    new_accent = Some(None);
                }
            });
            if let Some(err) = &self.accent_edit.hex_error {
                ui.label(RichText::new(err).size(widgets::NOTE_SIZE).color(t.danger));
            }

            let ratio = contrast_ratio(t.accent, t.card);
            if ratio < 3.0 {
                ui.label(
                    RichText::new(format!(
                        "Low contrast against this theme ({ratio:.1}:1). Lines, outlines and the selection marker use a stronger shade of it so they stay visible; button text stays readable."
                    ))
                    .size(widgets::NOTE_SIZE)
                    .color(t.warning),
                );
            }

            // Live preview: the controls and a graph line in the chosen accent.
            row_rule(ui, &t);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                widgets::note(ui, &t, "Preview");
                ui.add_space(4.0);
                let _ = ui.add(primary_button(&t, "Primary action"));
                let _ = ui.add(secondary_button(&t, "Secondary"));
                widgets::accent_pill(ui, &t, "Selected");
                widgets::status_badge(ui, &t, "Applied", widgets::Tone::Success);
            });
            let sample: Vec<Option<f64>> = (0..60)
                .map(|i| {
                    let x = i as f64 * 0.21;
                    Some(18.0 + 6.0 * x.sin() + 3.0 * (x * 2.7).cos())
                })
                .collect();
            let mut g = LineGraph::new(vec![Series { values: &sample, color: t.graph_primary, loss_ticks: false }], 60);
            g.height = 80.0;
            g.unit = "ms";
            g.min_y_max = 23.0;
            line_graph(ui, &t, &g);
        });

        if let Some(c) = typed {
            self.set_accent(Some(c), false);
        } else if let Some(a) = new_accent {
            self.set_accent(a, true);
        }
    }

    /// Ask GitHub for the newest version, on a worker thread. Only ever
    /// called from the button.
    fn check_for_updates(&mut self, ctx: &egui::Context) {
        *self.update_check.lock().unwrap_or_else(|p| p.into_inner()) = Update::Checking;
        #[cfg(test)]
        {
            let _ = ctx;
            self.test_actions.push("Checking for updates".into());
        }
        #[cfg(not(test))]
        {
            let (slot, ctx) = (std::sync::Arc::clone(&self.update_check), ctx.clone());
            std::thread::spawn(move || {
                let r = std::panic::catch_unwind(crate::app_update::check)
                    .unwrap_or_else(|_| Err("the check stopped unexpectedly".into()));
                *slot.lock().unwrap_or_else(|p| p.into_inner()) = Update::Done(r);
                ctx.request_repaint();
            });
        }
    }

    fn about_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let dir = self.data_dir.clone();
        let mut open = false;
        let mut check = false;
        let update = self.update_check.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let check_w = button_width(ui, "Check for updates", FontId::proportional(13.5), 12.0);
        let open_w = button_width(ui, "Open folder", FontId::proportional(13.5), 12.0);
        widgets::grouped(ui, &t, "About", |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                ui.label(RichText::new(format!("Warden v{APP_VERSION}")).font(semibold(14.0)).color(t.text));
                widgets::note(ui, &t, TAGLINE);
            });
            row_rule(ui, &t);
            setting_row(
                ui,
                &t,
                "Updates",
                "Asks GitHub for the newest version when you press the button, never by itself. Nothing is downloaded, \
                 and nothing about your PC is sent.",
                check_w,
                |ui| {
                    let page = |ui: &mut Ui| {
                        let link = RichText::new("Open the releases page").size(widgets::NOTE_SIZE);
                        ui.hyperlink_to(link, crate::app_update::PAGE).on_hover_text(crate::app_update::PAGE);
                    };
                    match &update {
                        Update::NotChecked => {}
                        Update::Checking => {
                            widgets::note(ui, &t, "Checking…");
                        }
                        Update::Done(Ok(Found::UpToDate)) => {
                            widgets::bullet(ui, &t, "You have the newest version.", t.success);
                        }
                        Update::Done(Ok(Found::Newer(v))) => {
                            widgets::bullet(ui, &t, &format!("Warden {v} is out. You have {APP_VERSION}."), t.accent);
                            page(ui);
                        }
                        Update::Done(Err(e)) => {
                            widgets::bullet(ui, &t, &format!("Couldn't check: {e}."), t.warning);
                            page(ui);
                        }
                    }
                },
                |ui| {
                    let b = secondary_button(&t, "Check for updates");
                    check = ui.add_enabled(update != Update::Checking, b).clicked();
                },
            );
            row_rule(ui, &t);
            setting_row(
                ui,
                &t,
                "Data folder",
                "",
                open_w,
                |ui| {
                    ui.add(
                        egui::Label::new(RichText::new(dir.display().to_string()).monospace().color(t.text_muted))
                            .selectable(true)
                            .wrap(),
                    );
                    widgets::note(
                        ui,
                        &t,
                        "Settings are backed up before they change. Revert them one at a time, or all at once with “Revert everything” on Overview. Removed apps, Windows repairs and display modes you kept aren't part of that.",
                    );
                },
                |ui| {
                    if ui
                        .add(secondary_button(&t, "Open folder"))
                        .on_hover_text("Backups, history and settings live here")
                        .clicked()
                    {
                        open = true;
                    }
                },
            );
        });
        if check {
            self.check_for_updates(&ui.ctx().clone());
        }
        if open {
            if let Err(e) = std::process::Command::new(crate::util::tool_path("explorer.exe")).arg(&dir).spawn() {
                self.toast(false, format!("Could not open the folder: {e}"));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Settings list rows
// ---------------------------------------------------------------------------

/// Hairline between two rows of a settings list.
fn row_rule(ui: &mut Ui, t: &Theme) {
    ui.add_space(2.0);
    widgets::divider(ui, t);
    ui.add_space(2.0);
}

/// Width of a `WButton` with `text` in `font` and `pad` on each side.
fn button_width(ui: &Ui, text: &str, font: FontId, pad: f32) -> f32 {
    ui.fonts(|f| f.layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER).size().x) + 2.0 * pad + 1.0
}

/// One row of a native-style settings list: the label and a muted
/// description on the left (plus anything `below` adds), the control on the
/// right, centred on the text. `control` runs right-to-left, so add several
/// controls in reverse. When the window is too narrow for both side by side,
/// the control moves under the text (still right-aligned).
fn setting_row<R>(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    desc: &str,
    control_w: f32,
    below: impl FnOnce(&mut Ui),
    control: impl FnOnce(&mut Ui) -> R,
) -> R {
    let width = ui.available_width();
    let text_w = width - control_w - ROW_GAP;
    let text = |ui: &mut Ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(label).color(t.text));
        if !desc.is_empty() {
            ui.add(egui::Label::new(RichText::new(desc).size(widgets::NOTE_SIZE).color(t.text_muted)).wrap());
        }
        below(ui);
    };
    if text_w < MIN_TEXT_WIDTH {
        ui.vertical(|ui| {
            ui.set_width(width);
            text(ui);
        });
        return ui
            .allocate_ui_with_layout(vec2(width, widgets::BUTTON_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
                ui.set_min_height(widgets::BUTTON_HEIGHT);
                control(ui)
            })
            .inner;
    }
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = ROW_GAP;
        let left = ui.vertical(|ui| {
            ui.set_width(text_w);
            text(ui);
        });
        let h = left.response.rect.height().max(widgets::BUTTON_HEIGHT);
        ui.allocate_ui_with_layout(vec2(control_w, h), Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_size(vec2(control_w, h));
            control(ui)
        })
        .inner
    })
    .inner
}

// ---------------------------------------------------------------------------
// Theme preview
// ---------------------------------------------------------------------------

/// Miniature of a theme in Warden's layout: the base layer with the sidebar's
/// navigation, and the content sheet (translucent with glass, solid without)
/// holding a page title and hairline-separated rows. Drawn only from the
/// previewed theme's tokens; the outline uses the active theme.
fn theme_preview(ui: &mut Ui, current: &Theme, p: &Theme, selected: bool) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(PREVIEW_SIZE[0], PREVIEW_SIZE[1]), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, p.name));
    let painter = ui.painter_at(rect.expand(2.0));
    let r = CornerRadius::same(8);
    let at = |x: f32, y: f32| rect.min + vec2(x, y);

    // Base layer (title bar and sidebar), with the soft accent light of glass.
    painter.rect_filled(rect, r, p.base());
    if p.glass {
        painter.add(surface::glow_rect(Rect::from_center_size(at(36.0, 22.0), vec2(96.0, 64.0)), p.glow()));
    }

    // Sidebar navigation: the selected item with its accent marker, then two more.
    let quiet = mix(p.base(), p.text_muted, 0.45);
    let nav = Rect::from_min_size(at(5.0, 16.0), vec2(20.0, 7.0));
    painter.rect_filled(nav, CornerRadius::same(2), p.nav_selected());
    painter.rect_filled(Rect::from_min_size(nav.min + vec2(0.0, 1.5), vec2(1.5, 4.0)), CornerRadius::ZERO, p.accent);
    for i in 1..3 {
        let item = Rect::from_min_size(at(8.0, 18.0 + 10.0 * i as f32), vec2(14.0, 3.0));
        painter.rect_filled(item, CornerRadius::same(1), quiet);
    }

    // Content sheet, rounded where it meets the title bar and sidebar.
    let sheet = Rect::from_min_max(at(30.0, 9.0), rect.max);
    let sheet_fill = if p.glass { p.sheet() } else { p.sheet_solid() };
    painter.rect(
        sheet,
        CornerRadius { nw: 6, ne: 0, sw: 0, se: 8 },
        sheet_fill,
        Stroke::new(1.0_f32, p.separator()),
        StrokeKind::Inside,
    );
    let x0 = sheet.left() + 8.0;
    let x1 = sheet.right() - 8.0;
    let hair = Stroke::new(1.0_f32, p.separator());

    // Page title and the rule under it.
    painter.rect_filled(
        Rect::from_min_size(pos2(x0, sheet.top() + 7.0), vec2(30.0, 5.0)),
        CornerRadius::same(2),
        p.text,
    );
    painter.hline(sheet.x_range(), sheet.top() + 17.5, hair);

    // Three settings-style rows: label, then a control on the right.
    for i in 0..3 {
        let y = sheet.top() + 23.0 + 11.0 * i as f32;
        let label_w = [40.0, 52.0, 32.0][i];
        painter.rect_filled(Rect::from_min_size(pos2(x0, y), vec2(label_w, 4.0)), CornerRadius::same(2), p.text_muted);
        match i {
            0 => {
                // A switch that is on.
                let track = Rect::from_min_size(pos2(x1 - 12.0, y - 1.0), vec2(12.0, 6.0));
                painter.rect_filled(track, CornerRadius::same(3), p.accent);
                painter.circle_filled(pos2(track.right() - 3.0, track.center().y), 2.0, p.on_accent);
            }
            1 => {
                // A status pill.
                let pill = Rect::from_min_size(pos2(x1 - 14.0, y - 0.5), vec2(14.0, 5.0));
                painter.rect_filled(pill, CornerRadius::same(2), p.tint(p.success));
                painter.rect_filled(pill.shrink2(vec2(3.5, 1.5)), CornerRadius::same(1), p.success);
            }
            _ => {}
        }
        if i < 2 {
            painter.hline(x0..=x1, y + 8.0, hair);
        }
    }

    painter.text(pos2(x0, rect.bottom() - 10.0), Align2::LEFT_CENTER, p.name, FontId::proportional(12.0), p.text);

    // Outline: selected = accent of the active theme, hover = muted.
    let (stroke, width) = if selected {
        (current.accent, 2.0_f32)
    } else if resp.hovered() {
        (current.text_muted, 1.0_f32)
    } else {
        (current.border, 1.0_f32)
    };
    painter.rect_stroke(rect, r, Stroke::new(width, stroke), StrokeKind::Outside);
    // Keyboard focus: the shared focus ring, outside the outline (a muted
    // 1 pt outline was hard to see on the dark previews).
    if resp.has_focus() {
        let ring = Stroke::new(1.5_f32, current.accent_ink);
        ui.painter().rect_stroke(rect.expand(4.0), CornerRadius::same(11), ring, StrokeKind::Outside);
    }

    if selected {
        // A check in the title bar's corner, above the sheet's rule (a
        // "Selected" tag there covered the first row's switch).
        let c = pos2(sheet.right() - 10.0, sheet.top() + 8.5);
        painter.circle_filled(c, 6.0, current.accent);
        let tick = Stroke::new(1.5_f32, current.on_accent);
        painter.line_segment([c + vec2(-3.0, 0.2), c + vec2(-0.8, 2.4)], tick);
        painter.line_segment([c + vec2(-0.8, 2.4), c + vec2(3.0, -2.2)], tick);
    }
    let resp = resp.on_hover_cursor(egui::CursorIcon::PointingHand);
    if selected {
        resp.on_hover_text("Selected")
    } else {
        resp
    }
}
