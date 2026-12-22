//! Performance > Investigate (v0.6, phase 3): record system-wide counters for
//! a chosen length while the user plays or works, then show what held the PC
//! back. Recording, analysis and saving live in `crate::investigate`.

use eframe::egui::{self, RichText, Ui};

use super::super::theme::Theme;
use super::super::widgets::{
    self, card, card_title, chip, header_row, line_graph, primary_button, secondary_button, small_button, LineGraph,
    Series,
};
use super::super::WardenApp;
use super::diagnostics::finding_row;
use crate::investigate::{self, Context, Recorder, Report, LENGTHS_MIN};
use crate::util::mmss;

#[derive(Default)]
pub(in crate::ui) struct InvestigateState {
    pub minutes: Option<u32>,
    pub recorder: Option<Recorder>,
    /// Saved reports, newest first (loaded on first visit).
    pub saved: Option<Vec<Report>>,
    /// Which saved report is shown (index into `saved`).
    pub shown: usize,
    pub error: Option<String>,
}

/// Mean of each bucket, so long reports draw at most `n` points.
fn downsample(v: &[Option<f64>], n: usize) -> Vec<Option<f64>> {
    if v.len() <= n || n == 0 {
        return v.to_vec();
    }
    let size = v.len().div_ceil(n);
    v.chunks(size)
        .map(|c| {
            let xs: Vec<f64> = c.iter().flatten().copied().collect();
            (!xs.is_empty()).then(|| xs.iter().sum::<f64>() / xs.len() as f64)
        })
        .collect()
}

impl WardenApp {
    fn investigation_context(&self) -> Context {
        let ram_mb = crate::monitor::ResourceMonitor::memory_now().map(|(total, _)| total as f32 / (1024.0 * 1024.0));
        let vram_mb = match self.intel.data.as_deref() {
            Some(i) => {
                let discrete: Vec<_> = i
                    .inventory
                    .gpus
                    .iter()
                    .filter(|g| crate::findings::gpu_kind(&g.name) == crate::findings::GpuKind::Discrete)
                    .collect();
                match discrete.as_slice() {
                    [g] => g.vram_bytes.map(|b| b as f32 / (1024.0 * 1024.0)),
                    _ => None,
                }
            }
            None => None,
        };
        // Read now: the plan can have changed since the hardware was read.
        let plan_max_state = crate::probe::power::read(crate::probe::cpu::read().is_ok_and(|c| c.hybrid()))
            .ok()
            .and_then(|p| p.game_max_state());
        Context { ram_mb, vram_mb, plan_max_state, on_battery: crate::hw::on_ac_now() == Some(false) }
    }

    /// Closing Warden: stop a running recording and save what it has.
    pub(in crate::ui) fn investigation_shutdown(&mut self) {
        let Some(rec) = self.inv.recorder.take() else { return };
        rec.stop();
        // One sample takes well under a second; never hold up closing for long.
        let give_up = std::time::Instant::now() + std::time::Duration::from_millis(1500);
        while rec.running() && std::time::Instant::now() < give_up {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if let Some(rep) = rec.report().filter(|r| !r.samples.is_empty()) {
            let _ = investigate::save(&rep);
        }
    }

    /// Save a recording that has ended (cheap when there is none).
    pub(in crate::ui) fn investigation_poll(&mut self) {
        let finished = self.inv.recorder.as_ref().is_some_and(|r| !r.running());
        if !finished {
            return;
        }
        let rec = self.inv.recorder.take();
        if let Some(rep) = rec.and_then(|r| r.report()) {
            if let Err(e) = investigate::save(&rep) {
                self.inv.error = Some(format!("The report couldn't be saved: {e}"));
            }
            let saved = self.inv.saved.get_or_insert_with(investigate::load);
            saved.retain(|r| r.started != rep.started);
            saved.insert(0, rep);
            self.inv.shown = 0;
        }
    }

    pub(in crate::ui) fn page_investigate(&mut self, ui: &mut Ui) {
        let t = self.theme;
        if self.inv.saved.is_none() {
            self.inv.saved = Some(investigate::load());
        }
        self.investigation_poll();
        let running = self.inv.recorder.as_ref().is_some_and(|r| r.running());
        let mut start = None;
        let mut stop = false;

        card(ui, &t, |ui| {
            card_title(ui, &t, if running { "Recording" } else { "New investigation" });
            if let Some(rec) = self.inv.recorder.as_ref().filter(|_| running) {
                let rep = rec.report().unwrap_or_default();
                let done = rep.duration_s();
                ui.label(RichText::new(format!("{} of {} recorded", mmss(done), mmss(rep.planned_s))).color(t.text));
                let frac = done as f32 / rep.planned_s.max(1) as f32;
                ui.add(egui::ProgressBar::new(frac).desired_height(6.0).fill(t.accent));
                if let Some(s) = rep.samples.last() {
                    let opt = |v: Option<f32>, f: &dyn Fn(f32) -> String| v.map_or("–".to_string(), f);
                    widgets::stat_strip(
                        ui,
                        &t,
                        &[
                            widgets::Stat::new("Processor", opt(s.cpu, &|v| format!("{v:.0}%"))),
                            widgets::Stat::new(
                                "Drivers (DPC + interrupt)",
                                opt(s.dpc.zip(s.interrupt).map(|(a, b)| a + b), &|v| format!("{v:.1}%")),
                            ),
                            widgets::Stat::new("Free memory", opt(s.avail_mb, &|v| format!("{:.1} GB", v / 1024.0))),
                            widgets::Stat::new("Disk response", opt(s.disk_ms, &|v| format!("{v:.0} ms"))),
                        ],
                    );
                }
                widgets::note(
                    ui,
                    &t,
                    "Switch to your game and play as normal; Warden keeps recording in the background. Closing \
                     Warden stops the recording.",
                );
                if ui.add(secondary_button(&t, "Stop and show the report")).clicked() {
                    stop = true;
                }
            } else {
                widgets::note(
                    ui,
                    &t,
                    "Records the whole system once a second: processor load, speed and limits, time spent in \
                     drivers, memory, disk response and video memory. Nothing about which programs run is \
                     recorded, and nothing is changed. Start it, then play or work as you normally would.",
                );
                let minutes = self.inv.minutes.unwrap_or(10);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    widgets::muted(ui, &t, "Length");
                    for m in LENGTHS_MIN {
                        if ui.add(chip(&t, &format!("{m} min"), m == minutes)).clicked() {
                            self.inv.minutes = Some(m);
                        }
                    }
                });
                ui.add_space(4.0);
                if ui.add(primary_button(&t, "Start investigation")).clicked() {
                    start = Some(minutes);
                }
            }
            if let Some(e) = &self.inv.error {
                widgets::error_line(ui, &t, e, "Investigations still work; only saving failed.");
            }
        });

        if let Some(m) = start {
            let ctx = self.investigation_context();
            let egui_ctx = ui.ctx().clone();
            self.inv.error = None;
            self.inv.recorder = Some(Recorder::start(m, ctx, move || egui_ctx.request_repaint()));
        }
        if stop {
            if let Some(r) = &self.inv.recorder {
                r.stop();
            }
        }

        let saved = self.inv.saved.clone().unwrap_or_default();
        if saved.is_empty() {
            if !running {
                widgets::empty_state(
                    ui,
                    &t,
                    "No investigations yet",
                    "Run one while gaming to see whether the processor, drivers, memory, storage or video memory \
                     held the PC back.",
                );
            }
            return;
        }
        let shown = self.inv.shown.min(saved.len() - 1);
        let rep = &saved[shown];
        let found = investigate::analyse(rep);
        let ctx = self.row_ctx();
        let mut act = None;

        card(ui, &t, |ui| {
            let mut copy = false;
            header_row(
                ui,
                |ui| card_title(ui, &t, "Report"),
                |ui| {
                    if ui.add(small_button(&t, "Copy report", t.text)).clicked() {
                        copy = true;
                    }
                },
            );
            if copy {
                ui.ctx().copy_text(investigate::summary_text(rep, &found));
            }
            if saved.len() > 1 {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (i, r) in saved.iter().enumerate() {
                        let label = crate::civil::local_stamp(r.started);
                        if ui.add(chip(&t, &label, i == shown)).clicked() {
                            self.inv.shown = i;
                        }
                    }
                });
            }
            widgets::note(
                ui,
                &t,
                format!(
                    "{}, {} recorded{}. Findings describe what happened during this recording only.",
                    crate::civil::local_stamp(rep.started),
                    mmss(rep.duration_s()),
                    if rep.stopped_early { " (stopped early)" } else { "" }
                ),
            );
            timeline(ui, &t, rep);
            if !found.is_empty() {
                ui.add_space(4.0);
                widgets::group(ui, &t, |ui| {
                    for (i, f) in found.iter().enumerate() {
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
        self.run_finding_act(act);
    }
}

/// Processor load, processor capacity and driver time over the recording.
fn timeline(ui: &mut Ui, t: &Theme, r: &Report) {
    let col = |f: &dyn Fn(&investigate::Sample) -> Option<f32>| -> Vec<Option<f64>> {
        downsample(&r.samples.iter().map(|s| f(s).map(f64::from)).collect::<Vec<_>>(), 600)
    };
    let load = col(&|s| s.cpu);
    let cap = col(&|s| s.cpu_cap.map(|c| c.min(100.0)));
    let drivers = col(&|s| s.dpc.zip(s.interrupt).map(|(a, b)| a + b));
    let series = vec![
        Series { values: &cap, color: t.text_muted, loss_ticks: false },
        Series { values: &load, color: t.accent, loss_ticks: false },
        Series { values: &drivers, color: t.warning, loss_ticks: false },
    ];
    let mut g = LineGraph::new(series, load.len());
    g.unit = "%";
    g.fixed_y_max = Some(100.0);
    g.height = 140.0;
    g.caption = Some("whole recording".into());
    line_graph(ui, t, &g);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        widgets::dot_pill(ui, t, "Processor load", t.accent);
        widgets::dot_pill(ui, t, "Processor speed (% of maximum)", t.text_muted);
        widgets::dot_pill(ui, t, "Drivers", t.warning);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsampling_keeps_shape_and_gaps() {
        let v: Vec<Option<f64>> = (0..3600).map(|i| Some(i as f64)).collect();
        let d = downsample(&v, 600);
        assert!(d.len() <= 600);
        assert_eq!(d[0], Some(2.5));
        let gaps = vec![None, None, Some(4.0), Some(6.0)];
        assert_eq!(downsample(&gaps, 2), vec![None, Some(5.0)]);
        assert_eq!(downsample(&v[..10], 600).len(), 10);
        assert_eq!(mmss(605), "10:05");
    }
}
