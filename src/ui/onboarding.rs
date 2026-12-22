//! First-launch welcome screen and the guided tour of the main pages.
//!
//! The welcome shows once (the flag is saved as soon as it appears) and can be
//! reopened from Settings. The tour opens each page in turn, dims everything
//! except one card and explains it in a small callout. While the tour runs,
//! clicks on the app are blocked so nothing can be applied by accident. The
//! title bar stays usable.

use eframe::egui::{
    self, pos2, vec2, Align, CornerRadius, Frame, Id, Key, Layout, Order, Pos2, Rect, RichText, Sense, Stroke,
    StrokeKind, Ui, Vec2,
};

use super::chrome::TITLE_BAR_HEIGHT;
use super::pages::Page;
use super::widgets::{self, primary_button, secondary_button, CARD_GAP};
use super::{WardenApp, TAGLINE};

/// A card the tour can point at. Each page marks its own after drawing it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Target {
    Readiness,
    Tweaks,
    Debloat,
    Dns,
    Profiles,
    Diagnostics,
    BiosGuide,
    History,
    Settings,
}

pub struct Step {
    pub page: Page,
    pub target: Target,
    pub title: &'static str,
    pub lines: &'static [&'static str],
    /// New or changed since the tour was last revised: shown once to people
    /// who already saw the welcome (see [`TOUR_VERSION`]).
    pub new: bool,
}

/// Bump when steps are added or changed in a way people who took the tour
/// should see. Saved as `tour_seen`; 0 is a settings file from before 0.8.
pub const TOUR_VERSION: u32 = 2;

/// How long a new step keeps its card aligned while the page settles.
const SETTLE_SECS: f64 = 2.5;

pub const STEPS: [Step; 9] = [
    Step {
        page: Page::Overview,
        target: Target::Readiness,
        title: "Overview",
        lines: &[
            "Competitive readiness scores how well Windows is set up for gaming. It measures your settings, not your FPS.",
            "Details explains each item. Looking around changes nothing.",
            "If your processor, graphics, board, BIOS or memory changed since the last start, a card here says what it means.",
        ],
        new: true,
    },
    Step {
        page: Page::Tweaks,
        target: Target::Tweaks,
        title: "Tweaks",
        lines: &[
            "Most switches change Windows right away. Warden saves the original value first, so you can switch it back.",
            "Click ? to see what a setting does, what it can improve and what it costs.",
            "Advanced settings are off by default because they only help on some hardware.",
        ],
        new: false,
    },
    Step {
        page: Page::Debloat,
        target: Target::Debloat,
        title: "Debloat",
        lines: &[
            "Debloat offers to remove apps and turn off background features that a gaming-only PC rarely needs.",
            "Each item says what you lose. Apps are offered only when they're installed, and nothing is removed until you confirm.",
            "Features can be turned back on, and most apps reinstalled from the Store without their data. Retired Cortana and Skype can't.",
        ],
        new: true,
    },
    Step {
        page: Page::Latency,
        target: Target::Dns,
        title: "Networking",
        lines: &[
            "The DNS benchmark finds which DNS server answers fastest. That speeds up connecting, not your in-game ping.",
            "The latency monitor tracks ping, jitter and packet loss to show whether your connection is steady.",
            "Connection diagnostics and Adapter configuration, in the same category, help explain lag spikes.",
        ],
        new: false,
    },
    Step {
        page: Page::Profiles,
        target: Target::Profiles,
        title: "Profiles",
        lines: &[
            "A profile applies a group of settings in one step.",
            "Competitive favours responsiveness. Balanced keeps settings that cost you nothing. Stock undoes the tweaks.",
            "You see every change before it happens, and you can save your current settings as your own profile.",
        ],
        new: false,
    },
    Step {
        page: Page::Diagnostics,
        target: Target::Diagnostics,
        title: "Diagnostics",
        lines: &[
            "Diagnostics gathers what every check found: readiness, drivers, hardware and Windows health.",
            "Each finding shows what Warden read. Anything it couldn't read is listed as unable to verify, never as fine.",
            "Driver problems are listed here too. Warden never installs or updates drivers.",
        ],
        new: true,
    },
    Step {
        page: Page::BiosGuide,
        target: Target::BiosGuide,
        title: "BIOS guide",
        lines: &[
            "The BIOS guide explains settings worth knowing for the board and processor Warden detected.",
            "Each source is labelled Official, Measured, Community or Experimental, so you can see how strong the evidence is.",
            "It's advice only: Warden never changes the BIOS. When your hardware changes, the advice follows it.",
        ],
        new: true,
    },
    Step {
        page: Page::History,
        target: Target::History,
        title: "History and backups",
        lines: &[
            "Every change Warden makes is listed here. Restore puts the old value back; removed apps need reinstalling.",
            "Backups are kept in Warden's data folder, so changes can be undone even after a restart.",
            "If an older version of Warden changed settings for the whole PC, Restore older settings appears here.",
        ],
        new: true,
    },
    Step {
        page: Page::Settings,
        target: Target::Settings,
        title: "Settings",
        lines: &[
            "Performance Mode turns off glass, shadows and animation so Warden uses less of the PC. Every feature stays.",
            "Hardware knowledge shows which catalogue the BIOS guide uses and, when online updates are set up, whether they're on.",
            "A good first step: open Optimize > Profiles, pick Balanced, then press Review and apply below the list.",
        ],
        new: true,
    },
];

const CAPABILITIES: [&str; 6] = [
    "Check how ready Windows is for competitive play",
    "Turn individual gaming settings on or off, or apply a profile",
    "Remove apps and background features a gaming PC rarely needs",
    "Test DNS speed, latency and bufferbloat on your connection",
    "Analyse frame-time captures from PresentMon and CapFrameX",
    "See what changed in your hardware, with BIOS advice for your board",
];

/// The version the "What's new" text below was written for. Every release
/// updates it with the text: a test fails while it differs from the version
/// in Cargo.toml (see the release checklist).
pub const WHATS_NEW_VERSION: &str = "0.9.1";

/// One sentence under the title of "What's new".
const WHATS_NEW_INTRO: &str = "Here's what changed since the last version. Nothing is applied until you choose it.";

/// The highlights of this version, shown once to people who already use
/// Warden. Plain words, one line each, at most 6 (the changelog has the rest).
const WHATS_NEW: [&str; 6] = [
    "Undo is more careful: it keeps choices you made later and checks the result.",
    "Switching DNS is checked, and Warden warns when a network change leaves the link slower.",
    "A graphics driver settings guide for your card, on Gaming & Display.",
    "Overview says when your hardware is held back, such as memory below its rated speed.",
    "Advice fits laptops and V-Cache processors better.",
    "Settings can check for a newer version, only when you press the button.",
];

/// Pure: what to show at start. New users get the welcome; people who
/// already use Warden get "What's new" once per version (and once after the
/// tour changes); nothing when the settings file can't be saved (written by
/// a newer Warden), and not yet while another dialog is open (it is offered
/// once that one closes).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Offer {
    Nothing,
    Welcome,
    WhatsNew,
}

pub fn offer(
    onboarding_done: bool,
    tour_seen: u32,
    whats_new_seen: &str,
    read_only: bool,
    other_dialog: bool,
) -> Offer {
    if read_only || other_dialog {
        Offer::Nothing
    } else if !onboarding_done {
        Offer::Welcome
    } else if tour_seen < TOUR_VERSION || whats_new_seen != WHATS_NEW_VERSION {
        Offer::WhatsNew
    } else {
        Offer::Nothing
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Stage {
    #[default]
    Hidden,
    Welcome,
    WhatsNew,
    /// Position in [`Onboarding::order`].
    Tour(usize),
}

#[derive(Default)]
pub struct Onboarding {
    pub stage: Stage,
    /// The steps this tour shows (indices into [`STEPS`]): all of them, or
    /// only the new ones after "What's new".
    order: Vec<usize>,
    /// The current step's card (or cards) as drawn this frame (screen space, clipped to its scroll area).
    targets: Vec<Rect>,
    /// The current step's sidebar entry.
    nav: Option<Rect>,
    /// Until this time (egui seconds) the current card is kept scrolled into
    /// view, so it stays put while the page finishes loading and reflows.
    scroll_until: f64,
    /// "What's new" offers a tour of the new steps (the tour changed since
    /// this person last saw it); otherwise it only has a close button.
    new_steps: bool,
}

impl Onboarding {
    fn step(&self) -> Option<&'static Step> {
        match self.stage {
            Stage::Tour(i) => self.order.get(i).and_then(|k| STEPS.get(*k)),
            _ => None,
        }
    }

    /// Forget last frame's rects (call before drawing the pages).
    pub fn begin_frame(&mut self) {
        self.targets.clear();
        self.nav = None;
    }

    /// Sidebar entry to outline, if the tour is on a step.
    pub fn nav_page(&self) -> Option<Page> {
        self.step().map(|s| s.page)
    }

    pub fn set_nav_rect(&mut self, r: Rect) {
        self.nav = Some(r);
    }
}

enum Action {
    Tour,
    NewTour,
    Close,
    Go(usize),
    Finish,
}

impl WardenApp {
    /// Show the welcome on first launch. Never when the settings file is
    /// read-only (written by a newer Warden): the flag couldn't be saved.
    pub(in crate::ui) fn maybe_show_welcome(&mut self) {
        if self.onboarding.stage != Stage::Hidden {
            return;
        }
        // The older-version notice (and its choices) comes first; What's new
        // follows once it is closed, never stacked on top.
        let other_dialog = self.older_notice.is_some() || self.older.open || self.confirm.is_some();
        let s = &self.settings;
        match offer(s.onboarding_done, s.tour_seen, &s.whats_new_seen, s.read_only, other_dialog) {
            Offer::Nothing => {}
            Offer::Welcome => self.open_welcome(),
            Offer::WhatsNew => self.open_whats_new(),
        }
    }

    /// "What's new": shown once per version, saved at once like the welcome.
    /// It offers a tour of the new steps only when the tour changed since
    /// this person last saw it.
    pub(in crate::ui) fn open_whats_new(&mut self) {
        self.onboarding.new_steps = self.settings.tour_seen < TOUR_VERSION;
        self.onboarding.stage = Stage::WhatsNew;
        self.mark_tour_seen();
    }

    fn mark_tour_seen(&mut self) {
        if self.settings.tour_seen < TOUR_VERSION {
            self.settings.tour_seen = TOUR_VERSION;
            self.settings_dirty = Some(std::time::Instant::now());
        }
        if self.settings.whats_new_seen != WHATS_NEW_VERSION {
            self.settings.whats_new_seen = WHATS_NEW_VERSION.to_string();
            self.settings_dirty = Some(std::time::Instant::now());
        }
    }

    pub(in crate::ui) fn open_welcome(&mut self) {
        self.onboarding.stage = Stage::Welcome;
        // Saved at once, so closing Warden mid-way never shows it again.
        if !self.settings.onboarding_done {
            self.settings.onboarding_done = true;
            self.settings_dirty = Some(std::time::Instant::now());
        }
        // The full tour includes every new step, so "What's new" never follows.
        self.mark_tour_seen();
    }

    pub(in crate::ui) fn start_tour(&mut self) {
        self.onboarding.order = (0..STEPS.len()).collect();
        self.tour_go(0);
    }

    /// The tour's new and changed steps only (from "What's new").
    pub(in crate::ui) fn start_new_steps_tour(&mut self) {
        self.onboarding.order = (0..STEPS.len()).filter(|k| STEPS[*k].new).collect();
        self.tour_go(0);
    }

    /// Test builds: open the full tour at step `i` (0-based).
    #[cfg(feature = "test-instance")]
    pub(in crate::ui) fn start_tour_at(&mut self, i: usize) {
        self.onboarding.order = (0..STEPS.len()).collect();
        self.tour_go(i);
    }

    fn tour_go(&mut self, i: usize) {
        let Some(last) = self.onboarding.order.len().checked_sub(1) else {
            self.onboarding.stage = Stage::Hidden;
            return;
        };
        let i = i.min(last);
        self.onboarding.stage = Stage::Tour(i);
        self.onboarding.scroll_until = self.ctx.input(|inp| inp.time) + SETTLE_SECS;
        let page = STEPS[self.onboarding.order[i]].page;
        if page == Page::Tweaks {
            // Its filter could hide the card this step points at.
            self.open_tweaks(crate::tweaks::Category::Performance);
        } else {
            self.go_to(page);
        }
    }

    /// Call right after drawing a card the tour can point at. `top` is
    /// `ui.cursor().top()` from just before the card (or its section header).
    pub(in crate::ui) fn tour_mark(&mut self, ui: &Ui, target: Target, top: f32) {
        self.tour_mark_span(ui, target, top, ui.cursor().top() - CARD_GAP);
    }

    /// Like `tour_mark`, for a card measured earlier in the frame.
    pub(in crate::ui) fn tour_mark_span(&mut self, ui: &Ui, target: Target, top: f32, bottom: f32) {
        let Some(step) = self.onboarding.step() else { return };
        if step.target != target {
            return;
        }
        let bottom = bottom.max(top);
        let rect = Rect::from_x_y_ranges(ui.max_rect().x_range(), top..=bottom);
        // A step with several marks scrolls to its first one.
        if self.onboarding.targets.is_empty() && ui.input(|inp| inp.time) < self.onboarding.scroll_until {
            ui.scroll_to_rect(rect, Some(Align::TOP));
            ui.ctx().request_repaint();
        }
        let visible = rect.intersect(ui.clip_rect());
        if visible.is_positive() {
            self.onboarding.targets.push(visible);
        }
    }

    /// Draw the welcome or the tour above the main UI.
    pub(in crate::ui) fn onboarding_ui(&mut self, ctx: &egui::Context) {
        let action = match self.onboarding.stage {
            Stage::Hidden => None,
            Stage::Welcome => self.welcome(ctx, false),
            Stage::WhatsNew => self.welcome(ctx, true),
            Stage::Tour(i) => self.tour(ctx, i),
        };
        match action {
            None => {}
            Some(Action::Tour) => self.start_tour(),
            Some(Action::NewTour) => self.start_new_steps_tour(),
            Some(Action::Close) => self.onboarding.stage = Stage::Hidden,
            Some(Action::Go(i)) => self.tour_go(i),
            Some(Action::Finish) => {
                self.onboarding.stage = Stage::Hidden;
                self.go_to(Page::Overview);
            }
        }
    }

    /// The welcome, or with `whats_new` the short list of what changed for
    /// people who saw it before.
    fn welcome(&mut self, ctx: &egui::Context, whats_new: bool) -> Option<Action> {
        let t = self.theme;
        let screen = ctx.screen_rect();
        let width = (screen.width() - 96.0).clamp(240.0, 480.0);
        let max_h = (screen.height() - TITLE_BAR_HEIGHT - 120.0).max(160.0);
        let [lw, lh] = crate::assets::LOCKUP_SIZE;
        let logo_h = 34.0;
        let logo = (self.lockup.id(), vec2(logo_h * lw as f32 / lh as f32, logo_h));
        // "What's new" with no new tour steps only needs a close button.
        let tour_offered = !whats_new || self.onboarding.new_steps;
        let mut action = None;

        egui::Modal::new(Id::new("welcome_modal"))
            .backdrop_color(t.backdrop())
            .frame(
                t.dialog_frame(22),
            )
            .show(ctx, |ui| {
                ui.set_width(width);
                egui::ScrollArea::vertical().max_height(max_h - 56.0).auto_shrink([false, true]).show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 8.0;
                    ui.vertical_centered(|ui| {
                        ui.add_space(4.0);
                        ui.add(egui::Image::new(logo).tint(t.logo_tint()));
                        ui.add_space(2.0);
                        ui.label(RichText::new(TAGLINE).size(15.0).color(t.text_muted));
                    });
                    ui.add_space(10.0);
                    let (title, intro) = if whats_new {
                        (format!("What's new in Warden {WHATS_NEW_VERSION}"), WHATS_NEW_INTRO)
                    } else {
                        (
                            "Welcome to Warden".to_string(),
                            "Warden helps you set up Windows for gaming. It checks your PC, explains what each setting \
                             does and backs up everything it changes.",
                        )
                    };
                    ui.label(RichText::new(title).size(19.0).strong().color(t.text));
                    ui.label(RichText::new(intro).color(t.text));
                    ui.add_space(4.0);
                    let (overline, list): (&str, &[&str]) =
                        if whats_new { ("New and changed", &WHATS_NEW) } else { ("What you can do", &CAPABILITIES) };
                    ui.label(widgets::overline_text(&t, overline));
                    ui.scope(|ui| {
                        ui.spacing_mut().interact_size.y = 0.0;
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for c in list {
                            widgets::bullet(ui, &t, c, t.accent);
                        }
                    });
                    ui.add_space(4.0);
                    if whats_new {
                        return;
                    }
                    note_block(ui, &t, "You stay in control", "Nothing changes until you choose it, and every settings change can be undone. Apps you remove in Debloat have to be reinstalled.");
                    note_block(
                        ui,
                        &t,
                        "Settings have trade-offs",
                        "Some only help on certain hardware, and some cost a feature. Each one explains what it needs and what it costs.",
                    );
                });
                // Outside the scroll area, so the choices are always visible.
                ui.add_space(12.0);
                let reopen = if whats_new {
                    "Settings > Help shows this again. The full changes are in the changelog."
                } else {
                    "You can open this again from Settings."
                };
                let one_row = width >= 440.0;
                ui.horizontal(|ui| {
                    if one_row {
                        widgets::note(ui, &t, reopen);
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !tour_offered {
                            if ui.add(primary_button(&t, "Got it")).clicked() {
                                action = Some(Action::Close);
                            }
                            return;
                        }
                        let (go, skip) = if whats_new { ("Show me", "Not now") } else { ("Take the tour", "Skip") };
                        if ui.add(primary_button(&t, go)).clicked() {
                            action = Some(if whats_new { Action::NewTour } else { Action::Tour });
                        }
                        if ui.add(secondary_button(&t, skip)).on_hover_text("Go straight to Warden").clicked() {
                            action = Some(Action::Close);
                        }
                    });
                });
                if !one_row {
                    widgets::note(ui, &t, reopen);
                }
            });
        // Escape skips. A click outside does not: pressing the window border to
        // resize would otherwise dismiss the welcome by accident.
        if action.is_none() && ctx.input_mut(|inp| inp.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            action = Some(Action::Close);
        }
        action
    }

    fn tour(&mut self, ctx: &egui::Context, i: usize) -> Option<Action> {
        let t = self.theme;
        let order = self.onboarding.order.clone();
        let Some(step) = order.get(i).and_then(|k| STEPS.get(*k)) else { return Some(Action::Close) };
        let last = i + 1 == order.len();
        let screen = ctx.screen_rect();
        let content = Rect::from_min_max(pos2(screen.left(), screen.top() + TITLE_BAR_HEIGHT), screen.max);
        let mut action = None;

        // Keyboard: arrows step, Escape skips.
        ctx.input_mut(|inp| {
            if inp.consume_key(egui::Modifiers::NONE, Key::Escape) {
                action = Some(Action::Close);
            } else if inp.consume_key(egui::Modifiers::NONE, Key::ArrowRight) {
                action = Some(if last { Action::Finish } else { Action::Go(i + 1) });
            } else if inp.consume_key(egui::Modifiers::NONE, Key::ArrowLeft) && i > 0 {
                action = Some(Action::Go(i - 1));
            }
        });

        // Shade everything except the highlighted card and sidebar entry, and
        // swallow clicks so nothing underneath can be changed during the tour.
        let holes: Vec<Rect> = self
            .onboarding
            .targets
            .iter()
            .map(|r| r.expand(6.0))
            .chain(self.onboarding.nav.map(|r| r.expand(2.0)))
            .map(|r| r.intersect(content))
            .filter(|r| r.is_positive())
            .collect();
        egui::Area::new(Id::new("tour_shade")).order(Order::Foreground).fixed_pos(content.min).show(ctx, |ui| {
            // The keyboard too: Tab, Space and Enter only reach the callout.
            ctx.memory_mut(|m| m.set_modal_layer(ui.layer_id()));
            ui.allocate_rect(content, Sense::click_and_drag());
            let p = ui.painter();
            for r in subtract(content, &holes) {
                p.rect_filled(r, 0.0, t.backdrop());
            }
            for h in &holes {
                p.rect_stroke(*h, CornerRadius::same(10), Stroke::new(2.0_f32, t.accent), StrokeKind::Outside);
            }
        });

        // Callout, sized from last frame and placed next to the card.
        let callout_id = Id::new("tour_callout");
        let width = (content.width() - 64.0).clamp(220.0, 340.0);
        let size = ctx.memory(|m| m.area_rect(callout_id)).map(|r| r.size()).unwrap_or(vec2(width + 40.0, 230.0));
        let pos = place(content, &self.onboarding.targets, size);
        egui::Area::new(callout_id).order(Order::Tooltip).fixed_pos(pos).show(ctx, |ui| {
            Frame::new()
                .fill(t.floating_glass())
                .stroke(Stroke::new(1.0_f32, t.border))
                .corner_radius(10)
                .inner_margin(16)
                .shadow(t.shadow(6, 24))
                .show(ui, |ui| {
                    ui.set_width(width);
                    ui.spacing_mut().item_spacing.y = 6.0;
                    ui.horizontal(|ui| {
                        widgets::note(ui, &t, format!("Step {} of {}", i + 1, order.len()));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            progress_dots(ui, &t, i, order.len())
                        });
                    });
                    ui.label(RichText::new(step.title).size(16.5).strong().color(t.text));
                    for line in step.lines {
                        ui.label(RichText::new(*line).size(13.5).color(t.text));
                    }
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        let skip = egui::Button::new(RichText::new("Skip tour").color(t.text_muted)).frame(false);
                        if !last && ui.add(skip).clicked() {
                            action = Some(Action::Close);
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let next = if last { "Finish" } else { "Next" };
                            if ui.add(primary_button(&t, next)).clicked() {
                                action = Some(if last { Action::Finish } else { Action::Go(i + 1) });
                            }
                            if i > 0 && ui.add(secondary_button(&t, "Previous")).clicked() {
                                action = Some(Action::Go(i - 1));
                            }
                        });
                    });
                });
        });
        action
    }
}

/// Bold lead and a short explanation, on a lightly tinted panel.
fn note_block(ui: &mut Ui, t: &super::theme::Theme, lead: &str, text: &str) {
    // An open note with an accent rule, not a filled box.
    let shown = Frame::new().inner_margin(egui::Margin { left: 12, right: 0, top: 2, bottom: 2 }).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.label(RichText::new(lead).font(super::theme::semibold(13.5)).color(t.text));
        ui.label(RichText::new(text).size(13.0).color(t.text_muted));
    });
    let r = shown.response.rect;
    ui.painter().rect_filled(egui::Rect::from_min_size(r.left_top(), egui::vec2(2.0, r.height())), 1, t.accent);
}

fn progress_dots(ui: &mut Ui, t: &super::theme::Theme, current: usize, n: usize) {
    let (rect, _) = ui.allocate_exact_size(vec2(n as f32 * 12.0, 10.0), Sense::hover());
    // Laid out right to left: draw from the left edge of the allocated rect.
    for k in 0..n {
        let c = pos2(rect.left() + 5.0 + k as f32 * 12.0, rect.center().y);
        let fill = if k <= current { t.accent } else { t.border };
        let r = if k == current { 4.0 } else { 3.0 };
        ui.painter().circle_filled(c, r, fill);
    }
}

/// `area` minus every hole, as non-overlapping rectangles.
fn subtract(area: Rect, holes: &[Rect]) -> Vec<Rect> {
    let mut parts = vec![area];
    for h in holes {
        let mut next = Vec::new();
        for r in parts {
            let i = r.intersect(*h);
            if !i.is_positive() {
                next.push(r);
                continue;
            }
            let pieces = [
                Rect::from_min_max(r.min, pos2(r.max.x, i.min.y)),
                Rect::from_min_max(pos2(r.min.x, i.max.y), r.max),
                Rect::from_min_max(pos2(r.min.x, i.min.y), pos2(i.min.x, i.max.y)),
                Rect::from_min_max(pos2(i.max.x, i.min.y), pos2(r.max.x, i.max.y)),
            ];
            next.extend(pieces.into_iter().filter(|p| p.is_positive()));
        }
        parts = next;
    }
    parts
}

/// Where the callout goes: below the cards, else above them, else in a gap
/// between two of them, else over the bottom-right corner of the window.
/// Always inside `content`.
fn place(content: Rect, targets: &[Rect], size: Vec2) -> Pos2 {
    const MARGIN: f32 = 16.0;
    const GAP: f32 = 12.0;
    let min_x = content.left() + MARGIN;
    let max_x = (content.right() - MARGIN - size.x).max(min_x);
    let min_y = content.top() + MARGIN;
    let max_y = (content.bottom() - MARGIN - size.y).max(min_y);
    let union = targets.iter().copied().reduce(|a, b| a.union(b));
    let mut by_top = targets.to_vec();
    by_top.sort_by(|a, b| a.top().total_cmp(&b.top()));
    let gap = by_top.windows(2).find(|w| w[1].top() - w[0].bottom() >= size.y + 2.0 * GAP).map(|w| w[0].bottom() + GAP);
    let p = match union {
        None => pos2(content.center().x - size.x / 2.0, content.center().y - size.y / 2.0),
        Some(tr) => {
            let x = tr.center().x - size.x / 2.0;
            if content.bottom() - MARGIN - tr.bottom() >= size.y + GAP {
                pos2(x, tr.bottom() + GAP)
            } else if tr.top() - content.top() - MARGIN >= size.y + GAP {
                pos2(x, tr.top() - GAP - size.y)
            } else if let Some(y) = gap {
                pos2(x, y)
            } else {
                pos2(max_x, max_y)
            }
        }
    };
    pos2(p.x.clamp(min_x, max_x), p.y.clamp(min_y, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(r: &[Rect]) -> f32 {
        r.iter().map(|x| x.area()).sum()
    }

    #[test]
    fn subtract_leaves_exactly_the_holes_uncovered() {
        let a = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 100.0));
        let holes = [
            Rect::from_min_max(pos2(10.0, 10.0), pos2(30.0, 40.0)),
            Rect::from_min_max(pos2(50.0, 60.0), pos2(120.0, 90.0)),
        ];
        let parts = subtract(a, &holes);
        let hole_area = 20.0 * 30.0 + 50.0 * 30.0;
        assert!((area(&parts) - (10_000.0 - hole_area)).abs() < 0.01);
        for p in &parts {
            for h in &holes {
                assert!(!p.intersect(*h).is_positive(), "{p:?} overlaps {h:?}");
            }
        }
    }

    #[test]
    fn callout_stays_inside_the_window() {
        let content = Rect::from_min_max(pos2(0.0, 40.0), pos2(640.0, 560.0));
        let size = vec2(380.0, 230.0);
        let cases = [
            None,
            Some(Rect::from_min_max(pos2(200.0, 60.0), pos2(620.0, 200.0))), // room below
            Some(Rect::from_min_max(pos2(200.0, 330.0), pos2(620.0, 540.0))), // room above
            Some(Rect::from_min_max(pos2(200.0, 60.0), pos2(620.0, 540.0))), // fills the window
            Some(Rect::from_min_max(pos2(-50.0, 80.0), pos2(20.0, 100.0))),  // off to the side
        ];
        for target in cases {
            let p = place(content, target.as_slice(), size);
            let r = Rect::from_min_size(p, size);
            assert!(content.contains_rect(r), "{target:?} -> {r:?}");
        }
        // Below when there is room, above when only that fits.
        let below = place(content, cases[1].as_slice(), size);
        assert!(below.y >= 200.0);
        let above = place(content, cases[2].as_slice(), size);
        assert!(above.y + size.y <= 330.0);
        // Two cards with room between them: the callout sits in the gap.
        let (top, bottom) = (
            Rect::from_min_max(pos2(200.0, 50.0), pos2(620.0, 150.0)),
            Rect::from_min_max(pos2(200.0, 420.0), pos2(620.0, 550.0)),
        );
        let between = Rect::from_min_size(place(content, &[bottom, top], size), size);
        assert!(between.top() >= 150.0 && between.bottom() <= 420.0, "{between:?}");
    }

    #[test]
    fn people_who_saw_an_older_tour_get_whats_new_once() {
        let v = WHATS_NEW_VERSION;
        assert_eq!(offer(false, 0, "", false, false), Offer::Welcome, "first start");
        assert_eq!(offer(true, 0, "", false, false), Offer::WhatsNew, "settings from 0.7");
        assert_eq!(offer(true, TOUR_VERSION, v, false, false), Offer::Nothing, "already shown");
        assert_eq!(offer(true, 0, "", true, false), Offer::Nothing, "a newer Warden's file is never saved over");
        // Review L2: never stacked on the older-version notice; offered after it.
        assert_eq!(offer(true, 0, "", false, true), Offer::Nothing, "waits for the older-version notice");
        assert_eq!(offer(false, 0, "", false, true), Offer::Nothing, "the welcome waits too");
        assert!(STEPS.iter().filter(|s| s.new).count() >= 1);
        for (s, l) in STEPS
            .iter()
            .flat_map(|s| s.lines.iter().map(move |l| (s, l)))
            .chain(WHATS_NEW.iter().map(|l| (&STEPS[0], l)))
        {
            assert!(!l.contains("0.8") && !l.contains("0.7"), "{}: no version numbers: {l}", s.title);
        }
    }

    #[test]
    fn whats_new_shows_once_per_version() {
        let v = WHATS_NEW_VERSION;
        // Upgrading from 0.8.x or 0.9.0 (tour already seen, no version saved yet).
        assert_eq!(offer(true, TOUR_VERSION, "", false, false), Offer::WhatsNew, "first version with this screen");
        assert_eq!(offer(true, TOUR_VERSION, "0.0.1", false, false), Offer::WhatsNew, "an older version's");
        assert_eq!(offer(true, TOUR_VERSION, v, false, false), Offer::Nothing, "this version's already shown");
        assert_eq!(offer(true, TOUR_VERSION, "", true, false), Offer::Nothing, "never on a read-only file");
        assert_eq!(offer(true, TOUR_VERSION, "", false, true), Offer::Nothing, "never on top of another dialog");
    }

    /// The release check: bumping the version in Cargo.toml fails this test
    /// until "What's new" is rewritten for it (the release checklist).
    #[test]
    fn whats_new_is_written_for_this_version() {
        assert_eq!(
            WHATS_NEW_VERSION,
            env!("CARGO_PKG_VERSION"),
            "Update WHATS_NEW, WHATS_NEW_INTRO and WHATS_NEW_VERSION in src/ui/onboarding.rs for this release \
             (see the release checklist)"
        );
        assert!(!WHATS_NEW.is_empty() && WHATS_NEW.len() <= 6, "1 to 6 highlights");
        for l in WHATS_NEW.iter().chain([&WHATS_NEW_INTRO]) {
            assert!(!l.is_empty() && l.len() <= 110, "keep it to one short line: {l}");
            assert!(l.ends_with('.'), "a full sentence: {l}");
        }
    }

    /// The changelog has a section for the version being built, as the
    /// release workflow requires; caught here before a tag is pushed.
    #[test]
    fn changelog_has_this_version() {
        let heading = format!("## {} - ", env!("CARGO_PKG_VERSION"));
        assert!(
            include_str!("../../CHANGELOG.md").lines().any(|l| l.starts_with(&heading)),
            "CHANGELOG.md needs a \"{heading}<date>\" section (see the release checklist)"
        );
    }

    #[test]
    fn steps_cover_each_area_once_with_short_text() {
        let targets: Vec<Target> = STEPS.iter().map(|s| s.target).collect();
        for (i, a) in targets.iter().enumerate() {
            assert!(!targets[i + 1..].contains(a), "{a:?} appears twice");
        }
        for s in &STEPS {
            assert!(s.lines.len() <= 3, "{}: keep steps short", s.title);
            for l in s.lines {
                assert!(l.len() <= 130, "{}: line too long: {l}", s.title);
            }
        }
    }
}
