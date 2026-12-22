//! Benchmarks > run detail > "Sensor log": attach an existing HWiNFO or
//! CapFrameX log to a run and show what it recorded during the run
//! (engine: `crate::bench::sensors`, `crate::bench::sensor_link`).

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver};

use eframe::egui::{Grid, RichText, Ui};

use super::super::widgets::{self, card, card_title, secondary_button, small_button, status_badge, Tone};
use super::super::WardenApp;
use crate::bench::model::SessionMeta;
use crate::bench::sensor_link::{self, Attachment, RunWindow, Scope};
use crate::bench::sensors::{self, Quality};
use crate::bench::store;
use crate::ident::Uuid;

type Job = Receiver<(Uuid, Option<PathBuf>, Result<Attachment, String>)>;

#[derive(Default)]
pub(in crate::ui) struct SensorUiState {
    /// Run the cached attachment belongs to.
    for_id: Option<Uuid>,
    attachment: Option<Result<Attachment, String>>,
    job: Option<Job>,
    /// The last pick couldn't be lined up: its path and why (offers "whole log").
    unaligned: Option<(Uuid, PathBuf, String)>,
}

fn run_window(m: &SessionMeta) -> Option<RunWindow> {
    let start = m.captured_at? as f64;
    let len = m
        .series
        .iter()
        .filter(|s| s.duration_s > 0.0)
        .min_by_key(|s| s.kind.map(|k| k.preference()).unwrap_or(u8::MAX))?
        .duration_s;
    Some(RunWindow { start, len_s: len })
}

fn quality_text(q: &Quality) -> String {
    match q {
        Quality::EmptyWindow => "No samples during the run.".into(),
        Quality::TooFewSamples { samples } => {
            format!("Only {}: too few to rely on.", crate::util::count(*samples, "sample", "samples"))
        }
        Quality::IrregularInterval => "Samples were taken at uneven intervals.".into(),
        Quality::Gaps { count, longest_s } => {
            let gaps = crate::util::count(*count, "gap", "gaps");
            format!("{gaps} in the log (longest {longest_s:.0} s).")
        }
        Quality::WindowNotCovered { coverage } => format!("The log covers {:.0}% of the run.", coverage * 100.0),
    }
}

fn fmt_v(v: f64, unit: &Option<String>) -> String {
    let u = unit.as_deref().unwrap_or("");
    let sep = if u.is_empty() || u == "%" || u == "°C" { "" } else { " " };
    if v.abs() >= 100.0 {
        format!("{v:.0}{sep}{u}")
    } else {
        format!("{v:.1}{sep}{u}")
    }
}

impl WardenApp {
    fn sensor_pick(&mut self, meta: &SessionMeta, chosen: Option<PathBuf>) {
        if self.sensorp.job.is_some() {
            return;
        }
        let whole = chosen.is_some();
        let (tx, rx) = channel();
        let id = meta.id;
        let run = run_window(meta);
        let offset = sensor_link::run_offset(run);
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let path = chosen.or_else(|| {
                crate::util::pick_open_file(
                    "Attach a sensor log",
                    &[("Sensor logs (*.csv;*.json)", "*.csv;*.json"), ("All files (*.*)", "*.*")],
                )
            });
            let Some(path) = path else {
                let _ = tx.send((id, None, Err(String::new())));
                ctx.request_repaint();
                return;
            };
            let r = std::panic::catch_unwind(|| {
                let log = sensors::read_file(&path)?;
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let now = crate::util::now();
                let a = sensor_link::attach_from(&log, &name, run, offset, whole, now)?;
                sensor_link::save(&store::bench_dir(&crate::util::data_dir()), &id, &a)?;
                Ok(a)
            })
            .unwrap_or_else(|_| Err("Reading the log failed unexpectedly.".into()));
            let _ = tx.send((id, Some(path), r));
            ctx.request_repaint();
        });
        self.sensorp.job = Some(rx);
        self.sensorp.unaligned = None;
    }

    pub(super) fn sensor_card(&mut self, ui: &mut Ui, meta: &SessionMeta, read_only: bool) {
        let t = self.theme;
        let base = store::bench_dir(&crate::util::data_dir());
        if self.sensorp.for_id != Some(meta.id) {
            self.sensorp.for_id = Some(meta.id);
            self.sensorp.attachment = sensor_link::load(&base, &meta.id);
            if self.sensorp.unaligned.as_ref().is_some_and(|(id, _, _)| *id != meta.id) {
                self.sensorp.unaligned = None;
            }
        }
        if let Some(rx) = &self.sensorp.job {
            if let Ok((id, path, r)) = rx.try_recv() {
                self.sensorp.job = None;
                match (r, path) {
                    (Ok(a), _) => {
                        let msg = if matches!(a.scope, Scope::Run) {
                            "Sensor log summarised for this run."
                        } else {
                            "Sensor log summarised as a whole (not lined up with this run)."
                        };
                        if id == meta.id {
                            self.sensorp.attachment = Some(Ok(a));
                        }
                        self.toast(true, msg);
                    }
                    (Err(e), _) if e.is_empty() => {}
                    (Err(e), Some(p)) if e.contains("lined up") || e.contains("doesn't cover") => {
                        self.sensorp.unaligned = Some((id, p, e));
                    }
                    (Err(e), _) => self.toast(false, e),
                }
            }
        }
        let busy = self.sensorp.job.is_some();
        let mut pick = false;
        let mut whole: Option<PathBuf> = None;
        let mut remove = false;
        card(ui, &t, |ui| {
            widgets::header_row(
                ui,
                |ui| card_title(ui, &t, "Sensor log"),
                |ui| {
                    if busy {
                        widgets::spinner(ui, &t);
                    }
                    let label = if self.sensorp.attachment.is_some() { "Replace…" } else { "Attach a sensor log…" };
                    let why = if read_only { "The benchmark list is read-only" } else { "Reading the sensor log…" };
                    if ui
                        .add_enabled(!busy && !read_only, secondary_button(&t, label))
                        .on_disabled_hover_text(why)
                        .clicked()
                    {
                        pick = true;
                    }
                    if self.sensorp.attachment.is_some()
                        && ui
                            .add_enabled(!busy && !read_only, widgets::small_danger_button(&t, "Remove"))
                            .on_disabled_hover_text(why)
                            .clicked()
                    {
                        remove = true;
                    }
                },
            );
            if let Some((id, p, why)) = &self.sensorp.unaligned {
                if *id == meta.id {
                    widgets::bullet(ui, &t, why, t.warning);
                    if ui
                        .add_enabled(!busy, small_button(&t, "Use the whole log anyway", t.accent))
                        .on_hover_text("Figures will be labelled as the whole log's, not this run's")
                        .clicked()
                    {
                        whole = Some(p.clone());
                    }
                }
            }
            match &self.sensorp.attachment {
                None => {
                    widgets::muted(
                    ui,
                    &t,
                    "Add temperatures, clocks, usage and power from a log you recorded during this run: HWiNFO's CSV \
                     log or a CapFrameX JSON capture with sensor data. Warden reads it once and keeps only a summary; \
                     it doesn't record sensors itself.",
                    );
                }
                Some(Err(e)) => widgets::error_line(ui, &t, e, "Remove it, then attach the log again."),
                Some(Ok(a)) => attachment_view(ui, &t, a),
            }
        });
        if pick {
            self.sensor_pick(meta, None);
        }
        if let Some(p) = whole {
            self.sensor_pick(meta, Some(p));
        }
        if remove {
            match sensor_link::remove(&base, &meta.id) {
                Ok(()) => self.sensorp.attachment = None,
                Err(e) => self.toast(false, e),
            }
        }
    }
}

fn attachment_view(ui: &mut Ui, t: &super::super::theme::Theme, a: &Attachment) {
    let s = &a.summary;
    ui.horizontal_wrapped(|ui| {
        match &a.scope {
            Scope::Run => status_badge(ui, t, "During this run", Tone::Success),
            Scope::WholeLog(_) => status_badge(ui, t, "Whole log, not lined up", Tone::Warning),
        };
        widgets::note(ui, t, format!("{} · {} samples", a.file_name, s.samples));
    });
    if let Scope::WholeLog(why) = &a.scope {
        widgets::note(
            ui,
            t,
            format!("{why} These figures cover the whole log, which may include time outside the run."),
        );
    }
    if s.channels.is_empty() {
        widgets::muted(ui, t, "The log has none of the readings Warden summarises.");
    } else {
        Grid::new(("sensor_grid", &a.file_name)).num_columns(5).spacing([16.0, 4.0]).striped(true).show(ui, |ui| {
            for h in ["Reading", "Min", "Average", "95th pct", "Max"] {
                ui.label(RichText::new(h).size(12.0).color(t.text_muted));
            }
            ui.end_row();
            for c in &s.channels {
                ui.label(RichText::new(c.kind.label()).color(t.text)).on_hover_text(&c.name);
                for v in [c.min, c.avg, c.p95, c.max] {
                    ui.label(RichText::new(fmt_v(v, &c.unit)).color(t.text));
                }
                ui.end_row();
            }
        });
    }
    match &s.throttle {
        Some(th) if th.samples_flagged > 0 => widgets::bullet(
            ui,
            t,
            &format!(
                "A temperature or power limit was reached in {} of {} samples. Reaching the graphics card's power \
                 limit is normal in demanding games.",
                th.samples_flagged, th.samples_checked
            ),
            t.warning,
        ),
        Some(th) => {
            widgets::note(
                ui,
                t,
                format!("No temperature or power limit was reached ({} samples).", th.samples_checked),
            );
        }
        None => {
            widgets::note(ui, t, "Throttling: not in this log.");
        }
    }
    if !s.missing.is_empty() {
        let names: Vec<&str> = s.missing.iter().map(|k| k.label()).collect();
        widgets::note(ui, t, format!("Not in this log: {}.", names.join(", ")));
    }
    if !s.no_data.is_empty() {
        let names: Vec<&str> = s.no_data.iter().map(|k| k.label()).collect();
        widgets::note(ui, t, format!("No readings during the window: {}.", names.join(", ")));
    }
    for q in &s.quality {
        widgets::bullet(ui, t, &quality_text(q), t.warning);
    }
    for n in s.notes.iter().chain(&a.log_notes) {
        widgets::note(ui, t, n);
    }
}
