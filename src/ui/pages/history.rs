//! History & Restore Center: every change Warden made, with its original value
//! and a one-click restore (always behind the shared confirmation modal).

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{self, vec2, Align, Color32, FontId, Layout, RichText, Ui};

use super::super::onboarding::Target;
use super::super::theme::{semibold, Theme};
use super::super::widgets::{
    self, card, card_title, chip, danger_button, header_row, secondary_button, small_button, status_badge, Tone,
};
use super::super::{After, GenericConfirm, WardenApp};
use crate::history::{self, ChangeKind, HistoryEntry, HistoryStatus};

/// Entries rendered before "Show more".
const PAGE_SIZE: usize = 100;
/// Entries listed by name in the "Restore all" confirmation.
const CONFIRM_LIST_MAX: usize = 12;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum Filter {
    #[default]
    All,
    Active,
    Restored,
    Failed,
}

impl Filter {
    const ALL: [Filter; 4] = [Filter::All, Filter::Active, Filter::Restored, Filter::Failed];

    fn label(self) -> &'static str {
        match self {
            Filter::All => "All",
            Filter::Active => "Active",
            Filter::Restored => "Restored",
            Filter::Failed => "Failed",
        }
    }
}

/// (entries newest first, backup info rows, UTC offset seconds)
type Loaded = Result<(Vec<HistoryEntry>, Vec<(String, String)>, i64), String>;

/// Everything the History page owns (lives on `WardenApp::hist`).
#[derive(Default)]
pub(in crate::ui) struct HistoryState {
    slot: Arc<Mutex<Option<Loaded>>>,
    entries: Vec<HistoryEntry>,
    backups: Vec<(String, String)>,
    utc_offset: i64,
    loaded: bool,
    loading: bool,
    /// A reload was requested while one was running.
    reload_pending: bool,
    error: Option<String>,
    filter: Filter,
    expanded: HashSet<u64>,
    /// Extra pages revealed via "Show more".
    extra_pages: usize,
    /// Path of the last successful export (written by the worker).
    last_export: Arc<Mutex<Option<PathBuf>>>,
}

enum UiAct {
    Refresh,
    Export,
    OpenFolder(PathBuf),
    RestoreAll,
    Restore(u64),
    Toggle(u64),
    Filter(Filter),
    ShowMore,
    Older,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl WardenApp {
    pub(in crate::ui) fn page_history(&mut self, ui: &mut Ui) {
        self.history_poll();
        if !self.hist.loaded && !self.hist.loading && self.hist.error.is_none() {
            self.history_enter();
        }

        let t = self.theme;
        let busy = self.busy.is_some();
        let h = &self.hist;
        let total = h.entries.len();
        let active = h.entries.iter().filter(|e| filter_matches(Filter::Active, e.status)).count();
        let restorable = h.entries.iter().filter(|e| can_restore(e)).count();
        let last_export = lock(&h.last_export).clone();
        let older_waiting = self.older.waiting;
        let mut act: Option<UiAct> = None;

        // ---- Header -------------------------------------------------------
        let top = ui.cursor().top();
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, &format!("{total} change{}", s(total)));
                    widgets::muted(ui, &t, format!("{active} active"));
                },
                |ui| {
                    if ui
                        .add_enabled(!h.loading, secondary_button(&t, "Refresh"))
                        .on_hover_text("Re-read the history and backup files")
                        .clicked()
                    {
                        act = Some(UiAct::Refresh);
                    }
                    if ui
                        .add_enabled(!busy, secondary_button(&t, "Export"))
                        .on_hover_text("Save history + backups as JSON in your Documents folder")
                        .on_disabled_hover_text("Another action is running")
                        .clicked()
                    {
                        act = Some(UiAct::Export);
                    }
                    // Settings from an older version that wait for the user's choice.
                    if older_waiting > 0
                        && ui
                            .add(secondary_button(&t, &format!("Restore older settings ({older_waiting})")))
                            .on_hover_text("Settings an older version of Warden changed, waiting for your choice")
                            .clicked()
                    {
                        act = Some(UiAct::Older);
                    }
                    let r = ui
                        .add_enabled(!busy && restorable > 0, danger_button(&t, "Restore all active"))
                        .on_disabled_hover_text(if busy { "Another action is running" } else { "Nothing to restore" });
                    if r.clicked() {
                        act = Some(UiAct::RestoreAll);
                    }
                    if h.loading {
                        widgets::spinner(ui, &t);
                    }
                },
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for f in Filter::ALL {
                    let n = h.entries.iter().filter(|e| filter_matches(f, e.status)).count();
                    if ui.add(chip(&t, &format!("{} ({n})", f.label()), h.filter == f)).clicked() {
                        act = Some(UiAct::Filter(f));
                    }
                }
            });
            if let Some(p) = &last_export {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("Last export: {}", p.display())).size(12.5).color(t.text_muted),
                        )
                        .selectable(true),
                    );
                    if ui.add(small_button(&t, "Open folder", t.text)).clicked() {
                        act = Some(UiAct::OpenFolder(p.clone()));
                    }
                });
            }
            if let Some(e) = &h.error {
                widgets::error_line(ui, &t, e, "Press Refresh above to try again.");
            }
        });
        let header_bottom = ui.cursor().top() - widgets::CARD_GAP;

        // ---- Entries ------------------------------------------------------
        if !h.loaded && h.loading {
            card(ui, &t, |ui| {
                widgets::loading_line(ui, &t, "Reading history…");
            });
        } else if h.loaded && h.entries.is_empty() {
            card(ui, &t, |ui| {
                widgets::empty_state(
                    ui,
                    &t,
                    "No changes yet",
                    "Each change Warden makes is listed here with its original value.",
                );
            });
        } else if h.loaded {
            let visible: Vec<&HistoryEntry> = h.entries.iter().filter(|e| filter_matches(h.filter, e.status)).collect();
            let limit = PAGE_SIZE * (1 + h.extra_pages);
            if visible.is_empty() {
                card(ui, &t, |ui| {
                    widgets::empty_state(
                        ui,
                        &t,
                        &format!("No {} changes", h.filter.label().to_lowercase()),
                        "Choose All to see every change.",
                    );
                });
            } else {
                card(ui, &t, |ui| {
                    // A list: compact rows on one surface, hairlines between them.
                    widgets::group(ui, &t, |ui| {
                        for (i, e) in visible.iter().take(limit).enumerate() {
                            if i > 0 {
                                widgets::group_rule(ui, &t);
                            }
                            let ctx = RowCtx { t: &t, busy, offset: h.utc_offset };
                            if let Some(a) = entry_row(ui, &ctx, e, h.expanded.contains(&e.id)) {
                                act = Some(a);
                            }
                        }
                    });
                    if visible.len() > limit {
                        let more = (visible.len() - limit).min(PAGE_SIZE);
                        if ui.add(small_button(&t, &format!("Show {more} more"), t.text)).clicked() {
                            act = Some(UiAct::ShowMore);
                        }
                    }
                });
            }
        }

        // ---- Backups ------------------------------------------------------
        if h.loaded {
            card(ui, &t, |ui| {
                egui::CollapsingHeader::new(widgets::title_text(&t, "Backups"))
                    .id_salt("history_backups")
                    .default_open(false)
                    .show(ui, |ui| {
                        widgets::note(ui, &t, "Restore uses the backup files. History only points at them.");
                        egui::Grid::new("history_backup_grid").num_columns(2).spacing([16.0, 4.0]).show(ui, |ui| {
                            for (k, v) in &h.backups {
                                ui.add(egui::Label::new(RichText::new(k).size(12.5).color(t.text)).selectable(true));
                                ui.add(
                                    egui::Label::new(RichText::new(v).size(12.5).color(t.text_muted))
                                        .selectable(true)
                                        .wrap(),
                                );
                                ui.end_row();
                            }
                        });
                    });
            });
        }

        self.tour_mark_span(ui, Target::History, top, header_bottom);
        match act {
            None => {}
            Some(UiAct::Refresh) => self.history_enter(),
            Some(UiAct::Export) => self.history_export(),
            Some(UiAct::OpenFolder(p)) => open_in_explorer(self, &p),
            Some(UiAct::RestoreAll) => self.history_confirm_restore_all(),
            Some(UiAct::Restore(id)) => self.history_confirm_restore(id),
            Some(UiAct::Toggle(id)) => {
                if !self.hist.expanded.remove(&id) {
                    self.hist.expanded.insert(id);
                }
            }
            Some(UiAct::Filter(f)) => {
                self.hist.filter = f;
                self.hist.extra_pages = 0;
            }
            Some(UiAct::ShowMore) => self.hist.extra_pages += 1,
            Some(UiAct::Older) => self.older_open(),
        }
    }

    /// Navigated to History (reload entries + backup info).
    pub(in crate::ui) fn history_enter(&mut self) {
        if crate::ui::READS_OFF {
            return;
        }
        if self.hist.loading {
            self.hist.reload_pending = true;
            return;
        }
        self.hist.loading = true;
        self.hist.reload_pending = false;
        let slot = self.hist.slot.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let r: Loaded = std::panic::catch_unwind(|| (history::list(), history::backup_info(), local_utc_offset()))
                .map_err(|_| "Could not read the history".to_string());
            *lock(&slot) = Some(r);
            ctx.request_repaint();
        });
    }

    /// Reload only if the page has been opened before (used as an `After::then`).
    pub(in crate::ui) fn history_reload_if_loaded(&mut self) {
        if self.hist.loaded || self.hist.loading {
            self.history_enter();
        }
        // Restores can re-enable startup apps: keep the Startup apps list fresh.
        if self.startup_enabled_count().is_some() {
            self.reload_startup();
        }
    }

    fn history_poll(&mut self) {
        let polled = lock(&self.hist.slot).take();
        let Some(r) = polled else { return };
        self.hist.loading = false;
        match r {
            Ok((entries, backups, offset)) => {
                self.hist.entries = entries;
                self.hist.backups = backups;
                self.hist.utc_offset = offset;
                self.hist.loaded = true;
                self.hist.error = None;
                let ids: HashSet<u64> = self.hist.entries.iter().map(|e| e.id).collect();
                self.hist.expanded.retain(|id| ids.contains(id));
            }
            Err(e) => self.hist.error = Some(e),
        }
        if self.hist.reload_pending {
            self.history_enter();
        }
    }

    fn history_export(&mut self) {
        let slot = self.hist.last_export.clone();
        // V1: the user picks the place; the text has personal details replaced.
        self.spawn_action("Exporting history", After::default(), move || {
            let (json, name) = match history::export_document() {
                Ok(v) => v,
                Err(e) => return (false, format!("Export failed: {e}")),
            };
            let Some(p) = crate::util::pick_save_file(
                "Export history (user name, device ids and local addresses are replaced)",
                &name,
                &[("JSON (*.json)", "*.json")],
                "json",
            ) else {
                return (true, "Export cancelled".to_string());
            };
            match std::fs::write(&p, json) {
                Ok(()) => {
                    let text = format!("History exported to {}", p.display());
                    *lock(&slot) = Some(p);
                    (true, text)
                }
                Err(e) => (false, format!("Export failed: could not write {}: {e}", p.display())),
            }
        });
    }

    fn history_after() -> After {
        After {
            tweaks: true,
            dns: true,
            games: true,
            then: Some(WardenApp::history_reload_if_loaded),
            ..Default::default()
        }
    }

    fn history_confirm_restore(&mut self, id: u64) {
        let Some(e) = self.hist.entries.iter().find(|e| e.id == id).cloned() else { return };
        if !can_restore(&e) {
            self.toast(false, "This change can no longer be restored");
            return;
        }
        let name = e.name.clone();
        let mut lines = vec![name.clone(), format!("Original: {}", one_line(&e.original))];
        if !e.new_value.trim().is_empty() {
            lines.push(format!("Currently: {}", one_line(&e.new_value)));
        }
        let note = if e.kind == ChangeKind::Startup {
            "The startup entry goes back to the state it had before Warden changed it."
        } else {
            "The setting goes back to the backed-up original value."
        };
        self.confirm_generic(GenericConfirm {
            title: format!("Restore {}", kind_label(e.kind)),
            lines,
            note: Some(note.into()),
            confirm_label: "Restore".into(),
            danger: false,
            busy_label: format!("Restoring {name}"),
            after: Self::history_after(),
            action: Box::new(move || match history::revert(id) {
                Ok(()) => (true, format!("Restored: {name}")),
                Err(err) => (false, format!("{name}: {err}")),
            }),
        });
    }

    fn history_confirm_restore_all(&mut self) {
        let targets: Vec<&HistoryEntry> = self.hist.entries.iter().filter(|e| can_restore(e)).collect();
        if targets.is_empty() {
            self.toast(true, "Nothing to restore");
            return;
        }
        let mut lines: Vec<String> =
            targets.iter().take(CONFIRM_LIST_MAX).map(|e| format!("{} ({})", e.name, kind_label(e.kind))).collect();
        if targets.len() > CONFIRM_LIST_MAX {
            lines.push(format!("…and {} more", targets.len() - CONFIRM_LIST_MAX));
        }
        let note = String::from("Each change goes back to its backed-up original value.");
        self.confirm_generic(GenericConfirm {
            title: "Restore all active changes".into(),
            lines,
            note: Some(note),
            confirm_label: "Restore all".into(),
            danger: true,
            busy_label: "Restoring all changes".into(),
            after: Self::history_after(),
            action: Box::new(|| {
                let results = history::revert_all();
                if results.is_empty() {
                    return (true, "Nothing to restore".into());
                }
                let mut ok = 0usize;
                let mut errors = Vec::new();
                for (name, r) in results {
                    match r {
                        Ok(()) => ok += 1,
                        Err(e) => errors.push(format!("{name}: {e}")),
                    }
                }
                let mut text = format!("Restored {ok} change{}", s(ok));
                if !errors.is_empty() {
                    text.push_str(&format!(". {} error(s): {}", errors.len(), errors[0]));
                }
                (errors.is_empty(), text)
            }),
        });
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

struct RowCtx<'a> {
    t: &'a Theme,
    busy: bool,
    offset: i64,
}

fn status_pill(ui: &mut Ui, t: &Theme, s: HistoryStatus) {
    let (label, tone) = match s {
        HistoryStatus::Applied => ("Active", Tone::Info),
        HistoryStatus::Restored => ("Restored", Tone::Neutral),
        HistoryStatus::RestoreFailed => ("Restore failed", Tone::Danger),
        HistoryStatus::Inactive => ("Inactive", Tone::Muted),
    };
    status_badge(ui, t, label, tone);
}

/// Width of a `widgets::tag` with `text` plus the gap after it.
fn tag_width(ui: &Ui, text: &str) -> f32 {
    let w = ui.fonts(|f| {
        f.layout_no_wrap(text.to_owned(), FontId::proportional(widgets::CAPTION_SIZE), Color32::PLACEHOLDER).size().x
    });
    w + 16.0 + 8.0
}

/// One change: name and tags on the left; time, status and actions on the
/// right. The name is cut with an ellipsis rather than running under the
/// actions on narrow windows. Details open in an inset well underneath.
fn entry_row(ui: &mut Ui, c: &RowCtx<'_>, e: &HistoryEntry, expanded: bool) -> Option<UiAct> {
    let t = c.t;
    let mut act = None;
    let bg = ui.painter().add(egui::Shape::Noop);
    let width = ui.available_width();
    let row =
        ui.allocate_ui_with_layout(vec2(width, widgets::BUTTON_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
            ui.set_min_height(widgets::BUTTON_HEIGHT);
            ui.spacing_mut().item_spacing.x = 8.0;
            {
                let restorable = can_restore(e);
                let hover = if !restorable {
                    "No backup available (already restored or superseded)"
                } else {
                    "Another action is running"
                };
                let r = ui
                    .add_enabled(restorable && !c.busy, small_button(t, "Restore", t.text))
                    .on_disabled_hover_text(hover);
                if r.clicked() {
                    act = Some(UiAct::Restore(e.id));
                }
                if ui.add(widgets::quiet_button(t, if expanded { "Hide" } else { "Details" })).clicked() {
                    act = Some(UiAct::Toggle(e.id));
                }
                status_pill(ui, t, e.status);
                widgets::note(ui, t, format_timestamp(e.timestamp, c.offset));
            }
            ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                let mut tags_w = tag_width(ui, kind_label(e.kind));
                if e.admin {
                    tags_w += tag_width(ui, "Admin");
                }
                let name_w = (ui.available_width() - tags_w).max(60.0);
                ui.scope(|ui| {
                    ui.set_max_width(name_w);
                    crate::ui::table::text(ui, RichText::new(&e.name).font(semibold(13.5)).color(t.text), "");
                });
                widgets::tag(ui, t, kind_label(e.kind));
                if e.admin {
                    widgets::tag(ui, t, "Admin");
                }
            });
        });
    if ui.rect_contains_pointer(row.response.rect) {
        let rect = row.response.rect.expand2(vec2(6.0, 1.0));
        ui.painter().set(bg, egui::Shape::rect_filled(rect, 5, ui.visuals().faint_bg_color));
    }

    if expanded {
        widgets::panel(ui, t, |ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            if !e.description.trim().is_empty() {
                widgets::note(ui, t, &e.description);
            }
            egui::Grid::new(("history_values", e.id)).num_columns(2).spacing([12.0, 4.0]).show(ui, |ui| {
                for (label, value) in [("Original", &e.original), ("New", &e.new_value)] {
                    ui.label(RichText::new(label).font(semibold(12.5)).color(t.text));
                    let v = if value.trim().is_empty() { "n/a" } else { value.as_str() };
                    ui.add(
                        egui::Label::new(RichText::new(v).monospace().size(12.0).color(t.text)).selectable(true).wrap(),
                    );
                    ui.end_row();
                }
            });
            if let Some(n) = &e.note {
                let color = if e.status == HistoryStatus::RestoreFailed { t.danger } else { t.text_muted };
                ui.add(egui::Label::new(RichText::new(n).size(12.5).color(color)).selectable(true));
            }
            if let Some(at) = e.restored_at {
                widgets::note(ui, t, format!("Restored {}", format_timestamp(at, c.offset)));
            }
        });
    }
    act
}

fn open_in_explorer(app: &mut WardenApp, path: &std::path::Path) {
    use std::os::windows::process::CommandExt;
    // explorer.exe parses its own command line: pass /select,"path" verbatim.
    let r = std::process::Command::new(crate::util::tool_path("explorer.exe"))
        .raw_arg(format!("/select,\"{}\"", path.display()))
        .spawn();
    if let Err(e) = r {
        app.toast(false, format!("Could not open Explorer: {e}"));
    }
}

// ---------------------------------------------------------------------------
// Pure helpers
// ---------------------------------------------------------------------------

fn s(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn kind_label(k: ChangeKind) -> &'static str {
    match k {
        ChangeKind::Tweak => "Tweak",
        ChangeKind::Dns => "DNS",
        ChangeKind::GamePriority => "Game priority",
        ChangeKind::Startup => "Startup",
    }
}

/// Whether an entry with `status` is shown under `filter`.
/// "Active" = still in effect (applied, or a restore attempt failed).
fn filter_matches(filter: Filter, status: HistoryStatus) -> bool {
    match filter {
        Filter::All => true,
        Filter::Active => matches!(status, HistoryStatus::Applied | HistoryStatus::RestoreFailed),
        Filter::Restored => status == HistoryStatus::Restored,
        Filter::Failed => status == HistoryStatus::RestoreFailed,
    }
}

/// Mirrors `history::revert`'s precondition.
fn can_restore(e: &HistoryEntry) -> bool {
    e.restorable && matches!(e.status, HistoryStatus::Applied | HistoryStatus::RestoreFailed)
}

/// Collapse multi-line values for the confirmation bullets.
fn one_line(s: &str) -> String {
    let joined = s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("; ");
    if joined.is_empty() {
        "n/a".into()
    } else if joined.chars().count() > 160 {
        format!("{}…", joined.chars().take(160).collect::<String>())
    } else {
        joined
    }
}

/// Days since 1970-01-01 -> (year, month, day) (Howard Hinnant's algorithm).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + if m <= 2 { 1 } else { 0 }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// "YYYY-MM-DD HH:MM" for unix seconds shifted by `offset_secs` (local time).
fn format_timestamp(secs: u64, offset_secs: i64) -> String {
    let t = secs as i64 + offset_secs;
    let (y, mo, d) = civil_from_days(t.div_euclid(86_400));
    let rem = t.rem_euclid(86_400);
    format!("{y:04}-{mo:02}-{d:02} {:02}:{:02}", rem / 3600, rem % 3600 / 60)
}

/// Current local offset from UTC in seconds, rounded to 15 minutes
/// (today's offset is applied to all timestamps).
fn local_utc_offset() -> i64 {
    use windows_sys::Win32::Foundation::SYSTEMTIME;
    use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
    let secs = |st: &SYSTEMTIME| {
        days_from_civil(st.wYear as i64, st.wMonth as u32, st.wDay as u32) * 86_400
            + st.wHour as i64 * 3600
            + st.wMinute as i64 * 60
            + st.wSecond as i64
    };
    // SAFETY: plain out-structs filled by the OS.
    let (l, u) = unsafe {
        let mut l: SYSTEMTIME = std::mem::zeroed();
        let mut u: SYSTEMTIME = std::mem::zeroed();
        GetLocalTime(&mut l);
        GetSystemTime(&mut u);
        (l, u)
    };
    ((secs(&l) - secs(&u)) as f64 / 900.0).round() as i64 * 900
}

/// A read is running (the page header disables Refresh meanwhile).
impl HistoryState {
    pub(super) fn reading(&self) -> bool {
        self.loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(status: HistoryStatus, restorable: bool) -> HistoryEntry {
        HistoryEntry {
            id: 1,
            timestamp: 0,
            kind: ChangeKind::Tweak,
            target_id: "x".into(),
            name: "X".into(),
            description: String::new(),
            original: String::new(),
            new_value: String::new(),
            admin: false,
            status,
            restorable,
            note: None,
            restored_at: None,
        }
    }

    #[test]
    fn timestamp_formatting() {
        assert_eq!(format_timestamp(0, 0), "1970-01-01 00:00");
        assert_eq!(format_timestamp(1_700_000_000, 0), "2023-11-14 22:13");
        assert_eq!(format_timestamp(1_700_000_000, 3600), "2023-11-14 23:13");
        assert_eq!(format_timestamp(1_700_000_000, 2 * 3600), "2023-11-15 00:13");
        assert_eq!(format_timestamp(1_700_000_000, -23 * 3600), "2023-11-13 23:13");
        // Leap day.
        let leap = days_from_civil(2024, 2, 29) as u64 * 86_400 + 12 * 3600 + 34 * 60;
        assert_eq!(format_timestamp(leap, 0), "2024-02-29 12:34");
        assert_eq!(civil_from_days(days_from_civil(2000, 12, 31)), (2000, 12, 31));
    }

    #[test]
    fn local_offset_is_sane() {
        let o = local_utc_offset();
        assert!(o.abs() <= 14 * 3600 && o % 900 == 0, "{o}");
    }

    #[test]
    fn filters() {
        use HistoryStatus::*;
        for s in [Applied, Restored, RestoreFailed, Inactive] {
            assert!(filter_matches(Filter::All, s));
        }
        assert!(filter_matches(Filter::Active, Applied));
        assert!(filter_matches(Filter::Active, RestoreFailed));
        assert!(!filter_matches(Filter::Active, Restored));
        assert!(!filter_matches(Filter::Active, Inactive));
        assert!(filter_matches(Filter::Restored, Restored));
        assert!(!filter_matches(Filter::Restored, Applied));
        assert!(filter_matches(Filter::Failed, RestoreFailed));
        assert!(!filter_matches(Filter::Failed, Applied));
    }

    #[test]
    fn restorable_rules() {
        assert!(can_restore(&entry(HistoryStatus::Applied, true)));
        assert!(can_restore(&entry(HistoryStatus::RestoreFailed, true)));
        assert!(!can_restore(&entry(HistoryStatus::Applied, false)));
        assert!(!can_restore(&entry(HistoryStatus::Restored, true)));
        assert!(!can_restore(&entry(HistoryStatus::Inactive, true)));
    }

    #[test]
    fn one_line_collapses() {
        assert_eq!(one_line("a = 1\n\n  b = 2 "), "a = 1; b = 2");
        assert_eq!(one_line("  "), "n/a");
        assert!(one_line(&"x".repeat(500)).ends_with('…'));
    }
}
