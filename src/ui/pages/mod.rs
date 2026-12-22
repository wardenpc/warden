//! Page routing and the shared page header.

mod audit;
#[cfg(feature = "test-instance")]
mod autobench;
mod bench;
mod bios;
mod compare;
mod debloat;
mod diagnostics;
mod display;
mod drift;
mod driver_guide;
mod expectations;
mod export;
pub(in crate::ui) mod games;
mod history;
mod hw_changes;
pub(in crate::ui) mod investigate;
mod netdiag;
mod nethistory;
mod network;
mod optimize;
mod overview;
pub(in crate::ui) mod performance;
pub(in crate::ui) use performance::opt_in_body;
mod ping_life;
mod readiness;
mod resolution;
mod scanspike;
mod scenario;
mod sensors;
mod settings;
mod system;
mod trial;
pub(in crate::ui) mod windows;

// Page-owned state, stored on WardenApp.
pub(in crate::ui) use audit::AuditState;
pub(in crate::ui) use bench::BenchState;
pub(in crate::ui) use compare::CompareState;
pub(in crate::ui) use debloat::DebloatState;
pub(in crate::ui) use display::DisplayState;
pub(in crate::ui) use history::HistoryState;
pub(in crate::ui) use netdiag::NetDiagState;
pub(in crate::ui) use nethistory::NetHistoryState;
pub(in crate::ui) use optimize::OptimizeState;
pub(in crate::ui) use readiness::ReadinessState;
pub(in crate::ui) use resolution::ResolutionState;
pub(in crate::ui) use scenario::ScenarioState;
pub(in crate::ui) use sensors::SensorUiState;
#[cfg(test)]
pub(in crate::ui) use settings::Update;
pub(in crate::ui) use settings::UpdateCheck;
pub(in crate::ui) use system::SystemState;
pub(in crate::ui) use trial::TrialState;

use eframe::egui::{self, Align, Frame, Layout, Margin, RichText, TextStyle};

use super::surface;
use super::switch;
use super::theme::tokens;
use super::widgets;
use super::WardenApp;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Overview,
    // Optimize
    Recommendations,
    Profiles,
    Tweaks,
    Debloat,
    // Performance
    Diagnostics,
    Investigate,
    Monitoring,
    Benchmarks,
    // Network
    Latency,
    Connection,
    Adapters,
    // Gaming & Display
    GamingSetup,
    Games,
    Display,
    Resolution,
    // System
    Hardware,
    Drivers,
    Windows,
    Startup,
    BiosGuide,
    // Global
    History,
    Settings,
}

/// Master categories of the sidebar. Each opens its first page (the landing
/// page) and lists its pages one level below.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Overview,
    Optimize,
    Performance,
    Network,
    Gaming,
    System,
}

impl Group {
    pub const ALL: [Group; 6] =
        [Group::Overview, Group::Optimize, Group::Performance, Group::Network, Group::Gaming, Group::System];

    pub fn title(self) -> &'static str {
        match self {
            Group::Overview => "Overview",
            Group::Optimize => "Optimize",
            Group::Performance => "Performance",
            Group::Network => "Network",
            Group::Gaming => "Gaming & Display",
            Group::System => "System",
        }
    }

    /// Stable id (saved in settings).
    pub fn id(self) -> &'static str {
        match self {
            Group::Overview => "overview",
            Group::Optimize => "optimize",
            Group::Performance => "performance",
            Group::Network => "network",
            Group::Gaming => "gaming",
            Group::System => "system",
        }
    }

    /// Pages in sidebar order; the first is the landing page.
    pub fn pages(self) -> &'static [Page] {
        match self {
            Group::Overview => &[Page::Overview],
            Group::Optimize => &[Page::Recommendations, Page::Profiles, Page::Tweaks, Page::Debloat],
            Group::Performance => &[Page::Diagnostics, Page::Investigate, Page::Monitoring, Page::Benchmarks],
            Group::Network => &[Page::Latency, Page::Connection, Page::Adapters],
            Group::Gaming => &[Page::GamingSetup, Page::Games, Page::Display, Page::Resolution],
            Group::System => &[Page::Hardware, Page::Drivers, Page::Windows, Page::Startup, Page::BiosGuide],
        }
    }

    pub fn landing(self) -> Page {
        self.pages()[0]
    }
}

impl Page {
    /// Pinned below the categories.
    pub const GLOBAL: [Page; 2] = [Page::History, Page::Settings];

    /// Every page (tests check each is reachable exactly once).
    #[cfg(test)]
    pub const ALL: [Page; 23] = [
        Page::Overview,
        Page::Recommendations,
        Page::Profiles,
        Page::Tweaks,
        Page::Debloat,
        Page::Diagnostics,
        Page::Investigate,
        Page::Monitoring,
        Page::Benchmarks,
        Page::Latency,
        Page::Connection,
        Page::Adapters,
        Page::GamingSetup,
        Page::Games,
        Page::Display,
        Page::Resolution,
        Page::Hardware,
        Page::Drivers,
        Page::Windows,
        Page::Startup,
        Page::BiosGuide,
        Page::History,
        Page::Settings,
    ];

    /// The category the page belongs to; None for History and Settings.
    pub fn group(self) -> Option<Group> {
        Group::ALL.into_iter().find(|g| g.pages().contains(&self))
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::Overview => "Overview",
            Page::Recommendations => "Recommendations",
            Page::Profiles => "Profiles",
            Page::Tweaks => "Tweaks and settings",
            Page::Debloat => "Debloat",
            Page::Diagnostics => "Diagnostics",
            Page::Investigate => "Investigation",
            Page::Monitoring => "System monitoring",
            Page::Benchmarks => "Benchmarks and reports",
            Page::Latency => "DNS and latency",
            Page::Connection => "Connection diagnostics",
            Page::Adapters => "Adapter configuration",
            Page::GamingSetup => "Gaming configuration",
            Page::Games => "Per-game settings",
            Page::Display => "Display",
            Page::Resolution => "Resolution and refresh rate",
            Page::Hardware => "Hardware",
            Page::Drivers => "Driver health",
            Page::Windows => "Windows health",
            Page::Startup => "Startup apps",
            Page::BiosGuide => "BIOS guide",
            Page::History => "History",
            Page::Settings => "Settings",
        }
    }

    /// Shorter label for the sidebar.
    pub fn nav_label(self) -> &'static str {
        match self {
            Page::Tweaks => "Tweaks",
            Page::Investigate => "Investigate",
            Page::Monitoring => "Monitoring",
            Page::Benchmarks => "Benchmarks",
            Page::Connection => "Connection",
            Page::Adapters => "Adapters",
            Page::GamingSetup => "Gaming setup",
            Page::Games => "Per-game",
            Page::Drivers => "Drivers",
            Page::Windows => "Windows",
            Page::Resolution => "Resolution",
            p => p.title(),
        }
    }

    pub fn subtitle(self) -> &'static str {
        match self {
            Page::Overview => {
                "How well Windows is set up for gaming. To change something, start with Optimize > Profiles."
            }
            Page::Recommendations => "What suits this PC, worked out from its hardware and current settings.",
            Page::Profiles => "Apply a group of settings in one step. Nothing changes until you apply.",
            Page::Tweaks => {
                "Most switches change Windows right away. Switch back to undo. ? says what one does and costs."
            }
            Page::Debloat => "Apps and services a gaming-only PC can do without, with what stops working.",
            Page::Diagnostics => "Everything Warden checked, with the evidence and what you can do.",
            Page::Investigate => "Record the whole system while you play, then see what held the PC back.",
            Page::Monitoring => "Live processor, memory, disk and network use for the whole system.",
            Page::Benchmarks => "Import PresentMon or CapFrameX captures and compare runs. Offline only.",
            Page::Latency => "DNS speed, live latency and a stability report for your connection.",
            Page::Connection => "Connection check, traceroute and bufferbloat tests to explain lag spikes.",
            Page::Adapters => netdiag::ADAPTERS_SUBTITLE,
            Page::GamingSetup => "Windows gaming settings as they are set now. Read-only audit.",
            Page::Games => "Per-game CPU priority through Windows' built-in setting.",
            Page::Display => "Monitor configuration as Windows reports it. Read-only.",
            Page::Resolution => "Change a display's mode. Every change goes back unless you keep it.",
            Page::Hardware => "Components and Windows installation. Read-only.",
            Page::Drivers => "Device problems and driver versions. Warden never installs drivers.",
            Page::Windows => "System files and restore points. Repairs run only when you confirm them.",
            Page::Startup => "Programs that start with Windows.",
            Page::BiosGuide => "BIOS settings worth knowing for this PC. Advice only: Warden changes nothing.",
            Page::History => "Every change Warden made. Restore undoes the ones that can be undone.",
            Page::Settings => "Appearance, window behaviour and application information.",
        }
    }

    /// Pages whose content benefits from the full window width.
    fn wide(self) -> bool {
        matches!(self, Page::Monitoring | Page::Benchmarks)
    }

    /// Pages that have something to refresh.
    fn refreshable(self) -> bool {
        !matches!(self, Page::Monitoring | Page::Benchmarks | Page::Connection | Page::History | Page::Settings)
    }
}

pub fn central(app: &mut WardenApp, ctx: &egui::Context) {
    let t = app.theme;
    let (left, right) = (tokens::GUTTER_LEFT, tokens::GUTTER_RIGHT);
    egui::CentralPanel::default()
        .frame(Frame::new().inner_margin(Margin { left: left as i8, right: right as i8, top: 14, bottom: 0 }))
        .show(ctx, |ui| {
            // The content sheet: one layer over the base, rounded where it meets
            // the title bar and sidebar. Translucent with glass, solid without.
            let inner = ui.max_rect();
            let sheet =
                egui::Rect::from_min_max(inner.min - egui::vec2(left, 14.0), inner.max + egui::vec2(right, 0.0));
            let corner = egui::CornerRadius { nw: tokens::R_DIALOG, ne: 0, sw: 0, se: 0 };
            let p = ui.painter();
            p.add(egui::Shape::Rect(t.card_shadow().as_shape(sheet, corner)));
            p.add(egui::Shape::Rect(egui::epaint::RectShape::new(
                sheet,
                corner,
                t.sheet(),
                egui::Stroke::new(1.0_f32, t.separator()),
                egui::StrokeKind::Inside,
            )));
            if t.glass {
                let wash = egui::Rect::from_min_size(sheet.min, egui::vec2(sheet.width(), 140.0));
                p.add(surface::fade_rect(wash, corner, t.header_wash()));
                p.add(surface::top_highlight(sheet, tokens::R_DIALOG, t.surface_highlight()));
            }

            // The scroll bar's lane is always kept free, so the content's right
            // edge (and the header's) never moves when a page starts to scroll.
            let full = (ui.available_width() - tokens::SCROLL_LANE).max(0.0);
            // Reading pages stop at a comfortable line length on wide
            // windows; data pages (graphs, frame-time plots) use the width.
            let content_w = if app.page.wide() { full } else { full.min(tokens::MAX_CONTENT) };
            page_header(app, ui, &t, content_w);
            let y = ui.cursor().top();
            ui.painter().hline(sheet.x_range(), y, egui::Stroke::new(1.0_f32, t.separator()));
            ui.add_space(tokens::SP_M);

            // New page: its content fades in (only with motion on).
            let fade = app.page_opened.map(|at| at.elapsed().as_secs_f32() / tokens::SLOW).unwrap_or(1.0);
            if fade < 1.0 && switch::animations_enabled() {
                ui.multiply_opacity(switch::ease_out_cubic(fade));
                switch::animation_frame(ui.ctx());
            }

            // One scroll position per page (a shared id made pages open mid-scroll).
            #[allow(unused_mut)]
            let mut scroll =
                egui::ScrollArea::vertical().id_salt(("page_scroll", app.page.title())).auto_shrink([false, false]);
            #[cfg(feature = "test-instance")]
            if let Some(y) = super::devtools::scroll(app) {
                scroll = scroll.vertical_scroll_offset(y);
            }
            let _out = scroll.show(ui, |ui| {
                ui.set_width(content_w.min(ui.available_width()));
                ui.set_max_width(content_w);
                match app.page {
                    Page::Overview => app.page_overview(ui),
                    Page::Recommendations => app.page_recommendations(ui),
                    Page::Profiles => app.page_profiles(ui),
                    Page::Tweaks => app.page_tweaks(ui),
                    Page::Debloat => app.page_debloat(ui),
                    Page::Diagnostics => app.page_diagnostics(ui),
                    Page::Investigate => app.page_investigate(ui),
                    Page::Monitoring => app.page_monitoring(ui),
                    Page::Benchmarks => app.page_benchmarks(ui),
                    Page::Latency => app.page_latency(ui),
                    Page::Connection => app.page_connection(ui),
                    Page::Adapters => app.page_adapters(ui),
                    Page::GamingSetup => app.page_gaming_setup(ui),
                    Page::Games => app.page_games(ui),
                    Page::Display => app.page_display(ui),
                    Page::Resolution => app.page_resolution(ui),
                    Page::Hardware => app.page_hardware(ui),
                    Page::Drivers => app.page_drivers(ui),
                    Page::Windows => app.page_windows(ui),
                    Page::Startup => app.page_startup(ui),
                    Page::BiosGuide => app.page_bios_guide(ui),
                    Page::History => app.page_history(ui),
                    Page::Settings => app.page_settings(ui),
                }
                ui.add_space(tokens::SP_L);
                // Tab moved keyboard focus to a control of this page that is
                // scrolled out of view: bring it into view (egui doesn't).
                if let Some(r) = ui.memory(|m| m.focused()).and_then(|id| ui.ctx().read_response(id)) {
                    let ours = r.layer_id == ui.layer_id() && ui.min_rect().contains_rect(r.rect);
                    if r.gained_focus() && ours && !ui.clip_rect().contains_rect(r.rect) {
                        ui.scroll_to_rect(r.rect, None);
                    }
                }
            });
            #[cfg(feature = "test-instance")]
            super::devtools::scroll_seen(app, _out.content_size.y - _out.inner_rect.height());
        });
}

/// Whether a read the header's Refresh would start is still running.
pub(in crate::ui) fn page_reading(app: &WardenApp) -> bool {
    match app.page {
        Page::Overview | Page::Diagnostics => {
            app.loading_tweaks || app.loading_dns || app.ready.reading() || app.disp.reading() || app.intel.loading
        }
        Page::Recommendations | Page::Profiles | Page::Tweaks => app.loading_tweaks,
        Page::Debloat => app.debloat.reading(),
        Page::Investigate | Page::Hardware | Page::Drivers | Page::Windows | Page::BiosGuide => app.intel.loading,
        Page::Latency => app.loading_dns,
        Page::Adapters => app.diag.reading() || app.intel.loading,
        Page::GamingSetup => app.loading_tweaks || app.audit.reading() || app.disp.reading(),
        Page::Games => app.loading_priorities,
        Page::Display => app.disp.reading(),
        Page::Resolution => app.reso.reading(),
        Page::Startup => app.sys.reading(),
        Page::History => app.hist.reading(),
        _ => false,
    }
}

/// The page header: the title, what the page is for on its own line below it
/// (wrapping rather than cut off), and on the right the page's activity and
/// its Refresh button, centred on the title block.
fn page_header(app: &mut WardenApp, ui: &mut egui::Ui, t: &super::theme::Theme, width: f32) {
    let mut refresh = false;
    let actions_w = if app.page.refreshable() { 92.0 } else { 0.0 }
        + if app.busy.is_some() { 220.0 } else { 0.0 }
        + if app.loading_tweaks || app.loading_dns || app.loading_priorities { 22.0 } else { 0.0 };
    let text_w = (width - actions_w - tokens::SP_L).max(200.0);
    ui.allocate_ui_with_layout(egui::vec2(width, 0.0), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(width);
        ui.vertical(|ui| {
            ui.set_width(text_w);
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(RichText::new(app.page.title()).text_style(TextStyle::Heading).color(t.text));
            ui.add(
                egui::Label::new(RichText::new(app.page.subtitle()).size(widgets::NOTE_SIZE).color(t.text_muted))
                    .wrap(),
            );
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if app.page.refreshable() {
                // One read at a time: Refresh waits for the running one.
                let r = ui
                    .add_enabled(!page_reading(app), widgets::secondary_button(t, "Refresh"))
                    .on_hover_text("Re-read the current state from Windows");
                refresh = r.clicked();
            }
            if let Some(label) = &app.busy {
                widgets::spinner(ui, t);
                ui.add(egui::Label::new(RichText::new(label).color(t.text_muted)).truncate());
            } else if app.loading_tweaks || app.loading_dns || app.loading_priorities {
                widgets::spinner(ui, t);
            }
        });
    });
    ui.add_space(tokens::SP_M - ui.spacing().item_spacing.y);
    if refresh {
        app.refresh_page(app.page, true);
    }
}
