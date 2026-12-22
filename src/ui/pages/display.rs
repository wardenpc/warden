//! Display diagnostics page: read-only view of every active monitor.
//!
//! `display::collect` runs on a worker thread; old data stays visible while a
//! refresh is running. Each read gets its own `Arc<OnceLock<..>>` result cell,
//! so `display_report(&self)` sees a finished read on the very next frame even
//! when only Readiness / Audit are on screen (nothing needs to poll with `&mut`).

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

use eframe::egui::{self, Color32, RichText, Ui};

use super::super::table;
use super::super::theme::{semibold, Theme};
use super::super::widgets::{self, card, card_title, section_header, status_badge, Tone};
use super::super::WardenApp;
use crate::audit::{self, DirectXGlobal};
use crate::display::{
    self, fmt_hz, fmt_hz_num, fmt_res, monitor_label, DisplayReport, FeatureState, Finding, Level, Monitor,
};

const UNAVAILABLE: &str = "Unavailable";

// ---------------------------------------------------------------------------
// Background loader
// ---------------------------------------------------------------------------

/// Result cell of one background read, filled exactly once by the worker.
type Cell<T> = Arc<OnceLock<Result<T, String>>>;

/// Like the System page's Loader, but readable through `&self`: the newest
/// request's cell (`pending`) is consulted first, then the last good one.
struct Loader<T> {
    pending: Option<Cell<T>>,
    current: Option<Cell<T>>,
    /// Error of the newest finished read (cleared by a successful one).
    error: Option<String>,
    /// Reads asked for (tests start none).
    #[cfg(test)]
    asked: u32,
}

impl<T> Default for Loader<T> {
    fn default() -> Self {
        Loader {
            pending: None,
            current: None,
            error: None,
            #[cfg(test)]
            asked: 0,
        }
    }
}

impl<T: Send + Sync + 'static> Loader<T> {
    fn request(&mut self, ctx: &egui::Context, what: &'static str, f: fn() -> T) {
        #[cfg(test)]
        {
            self.asked += 1;
        }
        if crate::ui::READS_OFF {
            return;
        }
        let cell: Cell<T> = Arc::new(OnceLock::new());
        let out = Arc::clone(&cell);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-display-read".into()).spawn(move || {
            let r = catch_unwind(AssertUnwindSafe(f)).map_err(|_| format!("Reading the {what} failed unexpectedly"));
            let _ = out.set(r);
            ctx.request_repaint();
        });
        match spawned {
            Ok(_) => self.pending = Some(cell), // an older pending read is simply ignored
            Err(_) => self.error = Some(format!("Could not start reading the {what}")),
        }
    }

    /// A read is running (no result yet).
    fn loading(&self) -> bool {
        self.pending.as_ref().is_some_and(|c| c.get().is_none())
    }

    /// Promote a finished pending read (needs `&mut`; `data` works without it).
    fn poll(&mut self) {
        let Some(done) = self.pending.as_ref().and_then(|c| c.get()) else { return };
        match done {
            Ok(_) => {
                self.error = None;
                self.current = self.pending.take();
            }
            Err(e) => {
                self.error = Some(e.clone());
                self.pending = None;
            }
        }
    }

    /// Newest successful result, including one not yet promoted by `poll`.
    fn data(&self) -> Option<&T> {
        fn ok<T>(c: &Option<Cell<T>>) -> Option<&T> {
            c.as_ref().and_then(|c| c.get()).and_then(|r| r.as_ref().ok())
        }
        ok(&self.pending).or_else(|| ok(&self.current))
    }
}

/// One complete read: monitors, their findings and Windows' graphics toggles.
struct Snapshot {
    report: DisplayReport,
    findings: Vec<Finding>,
    directx: Result<DirectXGlobal, String>,
}

fn read_snapshot() -> Snapshot {
    let report = display::collect();
    let findings = display::findings(&report);
    Snapshot { report, findings, directx: audit::read_directx_global() }
}

/// Everything the Display page owns (lives on `WardenApp::disp`).
#[derive(Default)]
pub(in crate::ui) struct DisplayState {
    loader: Loader<Snapshot>,
}

// ---------------------------------------------------------------------------
// Hooks + page
// ---------------------------------------------------------------------------

impl WardenApp {
    pub(in crate::ui) fn page_display(&mut self, ui: &mut Ui) {
        self.disp.loader.poll();
        let t = self.theme;
        let loader = &self.disp.loader;

        let loading = loader.loading();

        let Some(snap) = loader.data() else {
            card(ui, &t, |ui| {
                if loading {
                    widgets::loading_line(ui, &t, "Reading display configuration…");
                } else if let Some(err) = &loader.error {
                    widgets::error_line(ui, &t, err, "Press Refresh above to try again.");
                } else {
                    widgets::empty_state(ui, &t, "Not loaded yet", "Press Refresh to read the display configuration.");
                }
            });
            footer(ui, &t);
            return;
        };
        if let Some(err) = &loader.error {
            widgets::error_line(ui, &t, err, "Showing the last successful read. Press Refresh to try again.");
        }
        if loading {
            widgets::loading_line(ui, &t, "Reading display configuration…");
        }

        let report = &snap.report;
        if report.monitors.is_empty() {
            card(ui, &t, |ui| {
                widgets::empty_state(
                    ui,
                    &t,
                    "No active displays found",
                    "Windows did not report any active display. If a monitor is connected, check its cable and \
                     input, then press Refresh.",
                );
            });
        } else {
            let primary =
                report.primary().and_then(|p| report.monitors.iter().position(|m| std::ptr::eq(m, p))).unwrap_or(0);
            section_header(ui, &t, "Primary display", None);
            monitor_card(ui, &t, primary, &report.monitors[primary], &snap.findings, true);

            if report.monitors.len() > 1 {
                section_header(ui, &t, "Other displays", None);
                for (i, m) in report.monitors.iter().enumerate().filter(|(i, _)| *i != primary) {
                    monitor_card(ui, &t, i, m, &snap.findings, false);
                }
            }

            section_header(ui, &t, "Whole setup", None);
            card(ui, &t, |ui| {
                card_title(ui, &t, "All displays");
                let setup: Vec<&Finding> = snap.findings.iter().filter(|f| f.monitor.is_none()).collect();
                findings_list(ui, &t, &setup);
            });
        }

        // Two short, related sections: side by side when there is room.
        section_header(ui, &t, "Windows", None);
        if ui.available_width() >= TWO_COLUMN_WIDTH {
            card(ui, &t, |ui| {
                two_columns(ui, |ui| windows_graphics_body(ui, &t, &snap.directx), |ui| cant_detect_body(ui, &t));
            });
        } else {
            card(ui, &t, |ui| windows_graphics_body(ui, &t, &snap.directx));
            card(ui, &t, |ui| cant_detect_body(ui, &t));
        }

        if !report.errors.is_empty() {
            card(ui, &t, |ui| {
                egui::CollapsingHeader::new(
                    RichText::new(format!("Some details could not be read ({})", report.errors.len()))
                        .size(13.0)
                        .color(t.warning),
                )
                .id_salt("display_errors")
                .default_open(false)
                .show(ui, |ui| {
                    for e in &report.errors {
                        widgets::bullet(ui, &t, e, t.warning);
                    }
                });
            });
        }
        footer(ui, &t);
    }

    /// A page that shows or judges the displays was opened, or its Refresh
    /// pressed: read them again in the background. The last read stays shown
    /// until the new one is in.
    pub(in crate::ui) fn display_enter(&mut self) {
        self.disp.loader.poll();
        if self.disp.loader.loading() {
            return; // a read is already running; its result will show
        }
        let ctx = self.ctx.clone();
        self.disp.loader.request(&ctx, "display configuration", read_snapshot);
    }

    /// How many display reads were asked for.
    #[cfg(test)]
    pub(in crate::ui) fn disp_test_asked(&self) -> u32 {
        self.disp.loader.asked
    }

    /// A finished display read.
    #[cfg(test)]
    pub(in crate::ui) fn disp_test_report(&mut self, report: DisplayReport) {
        let findings = display::findings(&report);
        let cell: Cell<Snapshot> = Arc::new(OnceLock::new());
        let _ = cell.set(Ok(Snapshot { report, findings, directx: Err("not read".into()) }));
        self.disp.loader.current = Some(cell);
    }

    /// Latest successful report (None until loaded). Shared with Readiness/Audit.
    /// Works through `&self`: a read that just finished is visible immediately.
    pub(in crate::ui) fn display_report(&self) -> Option<&DisplayReport> {
        self.disp.loader.data().map(|s| &s.report)
    }
}

// ---------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------

fn monitor_card(ui: &mut Ui, t: &Theme, index: usize, m: &Monitor, findings: &[Finding], prominent: bool) {
    card(ui, t, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let size = if prominent { 16.0 } else { widgets::TITLE_SIZE };
            ui.add(
                egui::Label::new(RichText::new(monitor_label(m)).font(semibold(size)).color(t.text)).selectable(true),
            );
            if let Some(mf) = &m.manufacturer {
                if m.friendly_name.is_some() || m.model.is_none() {
                    ui.label(RichText::new(mf).color(t.text_muted));
                }
            }
            if m.primary {
                widgets::accent_pill(ui, t, "Primary");
            }
        });

        let headline = match (m.resolution, m.refresh_hz) {
            (Some(r), Some(hz)) => format!("{} @ {}", fmt_res(r), fmt_hz(hz)),
            (Some(r), None) => fmt_res(r),
            (None, Some(hz)) => fmt_hz(hz),
            (None, None) => "Current mode unavailable".to_string(),
        };
        let size = if prominent { 22.0 } else { 18.0 };
        ui.add(egui::Label::new(RichText::new(headline).font(semibold(size)).color(t.text)).selectable(true));
        ui.add_space(4.0);

        let mut rows = vec![
            Kv::new("Native resolution", m.native_resolution.map(fmt_res)),
            Kv::new("Refresh rate", m.refresh_hz.map(fmt_hz)),
            Kv::new("Rates at this resolution", rates_text(&m.refresh_rates)),
            Kv::new(
                "Max refresh (any resolution)",
                m.max_refresh_any.map(|(hz, r)| format!("{} at {}", fmt_hz(hz), fmt_res(r))),
            ),
            Kv::new("Scaling", m.scaling_pct.map(|p| format!("{p}%"))),
            Kv::new("Colour depth", m.bits_per_color.map(|b| format!("{b}-bit per channel"))),
            Kv::new("HDR", feature_text(m.hdr).map(str::to_string)),
            Kv::new("VRR (FreeSync / G-SYNC)", feature_text(m.vrr).map(str::to_string)).missing(
                "Not detectable",
                "Windows has no reliable per-display report. Check your GPU control panel or the monitor's menu.",
            ),
            Kv::new("Connection", m.connection.clone()),
            Kv::new("Graphics card", m.adapter.clone()),
        ];
        if m.friendly_name.is_some() {
            if let Some(model) = &m.model {
                rows.push(Kv::new("Model", Some(model.clone())));
            }
        }
        rows.push(Kv::new(
            "Windows device",
            Some(m.device_name.trim_start_matches(r"\\.\").to_string()).filter(|s| !s.is_empty()),
        ));
        kv_sheet(ui, t, ("display_grid", index), 140.0, rows);

        let mine: Vec<&Finding> = findings.iter().filter(|f| f.monitor == Some(index)).collect();
        if !mine.is_empty() {
            ui.add_space(6.0);
            ui.label(widgets::overline_text(t, "Checks"));
            findings_list(ui, t, &mine);
        }
    });
}

fn windows_graphics_body(ui: &mut Ui, t: &Theme, dx: &Result<DirectXGlobal, String>) {
    card_title(ui, t, "Windows graphics settings");
    match dx {
        Ok(g) => {
            let state = |v: Option<bool>| match v {
                Some(true) => "On",
                Some(false) => "Off",
                None => "Windows default",
            };
            kv_sheet(
                ui,
                t,
                "display_dx",
                140.0,
                vec![
                    Kv::new("Variable refresh rate", Some(state(g.vrr).to_string())),
                    Kv::new("Optimizations for windowed games", Some(state(g.windowed_optimizations).to_string())),
                ],
            );
        }
        Err(e) => {
            widgets::error_line(
                ui,
                t,
                &format!("Could not read Windows graphics settings ({e})."),
                "Press Refresh to try again.",
            );
        }
    }
    widgets::note(
        ui,
        t,
        "\"Variable refresh rate\" is Windows' own option that lets windowed / borderless DirectX 11 games use \
         VRR. It is not FreeSync or G-SYNC itself, which are enabled in the GPU control panel and on the monitor. \
         Found in Settings > System > Display > Graphics > Advanced graphics settings.",
    );
}

fn cant_detect_body(ui: &mut Ui, t: &Theme) {
    card_title(ui, t, "What Warden can't detect");
    widgets::muted(
        ui,
        t,
        "Windows doesn't report these reliably. Check them in the monitor's on-screen menu or your GPU control panel:",
    );
    for item in [
        "Whether FreeSync / G-SYNC is actually active",
        "Monitor overdrive / response-time setting",
        "Black frame insertion / motion blur reduction (ULMB, DyAc, ELMB…)",
    ] {
        widgets::bullet(ui, t, item, t.text_muted);
    }
}

fn footer(ui: &mut Ui, t: &Theme) {
    widgets::note(
        ui,
        t,
        "This page is read-only. Resolution and refresh rate can be changed on Gaming & Display > Resolution.",
    );
}

// ---------------------------------------------------------------------------
// Small pieces
// ---------------------------------------------------------------------------

/// Findings as a hairline-separated list: status and title on one line, the
/// detail and how to change it underneath.
fn findings_list(ui: &mut Ui, t: &Theme, list: &[&Finding]) {
    if list.is_empty() {
        widgets::muted(ui, t, "Nothing to report.");
        return;
    }
    widgets::group(ui, t, |ui| {
        for (n, f) in list.iter().enumerate() {
            if n > 0 {
                widgets::group_rule(ui, t);
            }
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                level_pill(ui, t, f.level);
                ui.label(RichText::new(&f.title).font(semibold(14.0)).color(t.text));
            });
            ui.add(egui::Label::new(RichText::new(&f.detail).color(t.text_muted)).wrap());
            if let Some(fix) = &f.how_to_fix {
                widgets::labelled_line(ui, t, "How to change", fix);
            }
        }
    });
}

fn level_pill(ui: &mut Ui, t: &Theme, level: Level) {
    let (label, tone) = match level {
        Level::Optimal => ("Optimal", Tone::Success),
        Level::NeedsAttention => ("Needs attention", Tone::Warning),
        Level::Informational => ("Info", Tone::Info),
        Level::Unavailable => ("Unavailable", Tone::Muted),
    };
    status_badge(ui, t, label, tone);
}

// ---------------------------------------------------------------------------
// Layout helpers shared by the Display, Network and Benchmarks pages
// (candidates for widgets.rs / table.rs).
// ---------------------------------------------------------------------------

/// Width from which property sheets and short paired sections go side by side.
pub(super) const TWO_COLUMN_WIDTH: f32 = 760.0;
/// Gutter between the two columns.
const GUTTER: f32 = 32.0;

/// Two equal columns with a wide gutter (each keeps normal item spacing).
pub(super) fn two_columns(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    ui.scope(|ui| {
        let spacing = ui.spacing().item_spacing;
        ui.spacing_mut().item_spacing.x = GUTTER;
        ui.columns(2, |cols| {
            for c in cols.iter_mut() {
                c.spacing_mut().item_spacing = spacing;
            }
            left(&mut cols[0]);
            right(&mut cols[1]);
        });
    });
}

/// One line of a key / value property sheet.
pub(super) struct Kv {
    key: String,
    key_help: Option<&'static str>,
    value: Option<String>,
    color: Option<Color32>,
    strong: bool,
    /// Break the value anywhere (file names: one long word can't wrap).
    long: bool,
    missing: &'static str,
    missing_help: Option<&'static str>,
}

impl Kv {
    /// `None` (or blank) shows a muted "Unavailable".
    pub(super) fn new(key: impl Into<String>, value: Option<String>) -> Kv {
        Kv {
            key: key.into(),
            key_help: None,
            value: value.filter(|s| !s.trim().is_empty()),
            color: None,
            strong: false,
            long: false,
            missing: UNAVAILABLE,
            missing_help: None,
        }
    }

    /// Hover text on the key.
    pub(super) fn key_help(mut self, help: &'static str) -> Kv {
        self.key_help = Some(help);
        self
    }

    /// Value in semibold.
    pub(super) fn strong(mut self) -> Kv {
        self.strong = true;
        self
    }

    /// A value that may be one long word (a file name): broken anywhere to fit.
    pub(super) fn long(mut self) -> Kv {
        self.long = true;
        self
    }

    /// Value colour (default: body text).
    pub(super) fn color(mut self, c: Color32) -> Kv {
        self.color = Some(c);
        self
    }

    /// Text (and its hover) shown instead of "Unavailable".
    pub(super) fn missing(mut self, text: &'static str, help: &'static str) -> Kv {
        self.missing = text;
        self.missing_help = Some(help);
        self
    }
}

/// Key / value property sheet without a box: muted keys, selectable values.
/// With room for it (and more than three rows) the rows are split in order
/// over two columns, which halves the height of long sheets.
pub(super) fn kv_sheet(ui: &mut Ui, t: &Theme, id: impl std::hash::Hash, key_w: f32, rows: Vec<Kv>) {
    kv_sheet_from(ui, t, id, key_w, TWO_COLUMN_WIDTH, rows);
}

/// [`kv_sheet`] that splits into two columns only from `two_columns_from` points.
pub(super) fn kv_sheet_from(
    ui: &mut Ui,
    t: &Theme,
    id: impl std::hash::Hash,
    key_w: f32,
    two_columns_from: f32,
    mut rows: Vec<Kv>,
) {
    let id = egui::Id::new(id);
    if rows.len() > 3 && ui.available_width() >= two_columns_from {
        let right = rows.split_off(rows.len().div_ceil(2));
        // Both halves are as tall as the taller one (its height from the
        // last frame), so the two boxes line up at the bottom.
        let h_id = id.with("pair_height");
        let min_h: f32 = ui.data(|d| d.get_temp(h_id)).unwrap_or(0.0);
        let (mut hl, mut hr) = (0.0, 0.0);
        two_columns(
            ui,
            |ui| hl = kv_grid(ui, t, id.with(0), key_w, rows, min_h),
            |ui| hr = kv_grid(ui, t, id.with(1), key_w, right, min_h),
        );
        let h = f32::max(hl, hr);
        if (h - min_h).abs() > 0.5 {
            ui.data_mut(|d| d.insert_temp(h_id, h));
            ui.ctx().request_repaint();
        }
    } else {
        kv_grid(ui, t, id, key_w, rows, 0.0);
    }
}

/// Returns the rows' own height (before `min_h` is applied).
fn kv_grid(ui: &mut Ui, t: &Theme, id: egui::Id, key_w: f32, rows: Vec<Kv>, min_h: f32) -> f32 {
    let _ = id;
    // Wider sheets give their keys more room, so labels wrap less.
    let key_w = key_w.max((ui.available_width() * 0.34).min(200.0));
    widgets::prop_group(ui, t, |ui| {
        // The rows' own height, measured from the cursor.
        let top = ui.cursor().top();
        for (i, r) in rows.into_iter().enumerate() {
            if i > 0 {
                widgets::group_rule(ui, t);
            }
            kv_row(ui, t, key_w, r);
        }
        let natural = (ui.cursor().top() - ui.spacing().item_spacing.y - top).max(0.0);
        // (Not set_min_height: that counts from the cursor, not the top.)
        ui.expand_to_include_y(top + min_h);
        natural
    })
}

fn kv_row(ui: &mut Ui, t: &Theme, key_w: f32, r: Kv) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 16.0;
        ui.allocate_ui_with_layout(egui::vec2(key_w, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_width(key_w);
            let k = ui.add(egui::Label::new(RichText::new(&r.key).color(t.text_muted)).wrap());
            if let Some(h) = r.key_help {
                k.on_hover_text(h);
            }
        });
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            match r.value {
                Some(v) => {
                    let mut text = RichText::new(v).color(r.color.unwrap_or(t.text));
                    if r.strong {
                        text = text.font(semibold(14.0));
                    }
                    if r.long {
                        let mut job = egui::WidgetText::from(text).into_layout_job(
                            ui.style(),
                            egui::FontSelection::Default,
                            egui::Align::LEFT,
                        );
                        job.wrap.break_anywhere = true;
                        job.wrap.max_width = ui.available_width();
                        ui.add(egui::Label::new(job).selectable(true).wrap());
                    } else {
                        ui.add(egui::Label::new(text).selectable(true).wrap());
                    }
                }
                None => {
                    let l = ui.label(RichText::new(r.missing).color(t.text_muted));
                    if let Some(h) = r.missing_help {
                        l.on_hover_text(h);
                    }
                }
            }
        });
    });
}

/// Header of a hairline list: muted column titles (with optional hover help)
/// and a rule. Rows follow with [`widgets::divider`] between them; wrap the
/// whole list in [`list_block`] so rows sit at their own height.
pub(super) fn list_header(ui: &mut Ui, t: &Theme, widths: &[f32], titles: &[(&str, &str)]) {
    list_header_with(ui, t, widths, |i, ui| {
        let (title, help) = titles.get(i).copied().unwrap_or(("", ""));
        let r = ui.label(RichText::new(title).size(widgets::CAPTION_SIZE).color(t.text_muted));
        if !help.is_empty() {
            r.on_hover_text(help);
        }
    });
}

/// [`list_header`] with custom cells.
pub(super) fn list_header_with(ui: &mut Ui, t: &Theme, widths: &[f32], mut f: impl FnMut(usize, &mut Ui)) {
    ui.horizontal(|ui| {
        for (i, w) in widths.iter().enumerate() {
            table::cell(ui, *w, 22.0, |ui| f(i, ui));
        }
    });
    widgets::divider(ui, t);
}

/// A list (header + rows + rules) on one raised group surface, rows without
/// gaps between them (the rules separate them).
pub(super) fn list_block<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    widgets::group(ui, t, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        add(ui)
    })
}

fn feature_text(s: FeatureState) -> Option<&'static str> {
    match s {
        FeatureState::On => Some("On"),
        FeatureState::Off => Some("Off"),
        FeatureState::NotSupported => Some("Not supported"),
        FeatureState::Unknown => None,
    }
}

/// "60, 120, 144, 240 Hz"; None when empty.
fn rates_text(rates: &[f64]) -> Option<String> {
    if rates.is_empty() {
        return None;
    }
    let list: Vec<String> = rates.iter().map(|&r| fmt_hz_num(r)).collect();
    Some(format!("{} Hz", list.join(", ")))
}

/// A read is running (the page header disables Refresh meanwhile).
impl DisplayState {
    pub(super) fn reading(&self) -> bool {
        self.loader.loading()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_formatting() {
        assert_eq!(rates_text(&[]), None);
        assert_eq!(rates_text(&[60.0, 144.0, 239.76]).as_deref(), Some("60, 144, 239.76 Hz"));
        assert_eq!(feature_text(FeatureState::Unknown), None);
        assert_eq!(feature_text(FeatureState::NotSupported), Some("Not supported"));
    }
}
