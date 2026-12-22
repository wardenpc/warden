//! System page: live resources, hardware, Windows, drivers and startup apps.
//!
//! Everything here is read-only except the startup toggles, which go through the
//! shared confirmation modal and `startup::set_enabled` (Windows' own
//! StartupApproved switch). Blocking reads run on worker threads that drop their
//! result into a slot polled every frame.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use eframe::egui::{self, RichText, Ui};

use super::super::intel::Intel;
use super::super::switch::{pill_switch, PillSwitch};
use super::super::table::{self, Col};
use super::super::theme::{semibold, tokens, Theme};
use super::super::widgets::{
    self, card, card_title, chip, header_row, line_graph, metric_card, secondary_button, small_button, status_badge,
    LineGraph, Series, Tone,
};
use super::super::{After, GenericConfirm, WardenApp};
use crate::drivers::DriverStatus;
use crate::monitor::{ResourceMonitor, ResourceSample};
use crate::startup::{self, StartupEntry};
use crate::sysinfo::{fmt_gb, DriverInfo, SystemInfo};
use crate::util::lock;

const GRAPH_SLOTS: usize = 120;
/// Height of the graph legend row, reserved in cards without one.
const LEGEND_H: f32 = 22.0;
const GRAPH_HEIGHT: f32 = 120.0;
const UNAVAILABLE: &str = "Unavailable";
const DASH: &str = "n/a";
const PATH_MAX_CHARS: usize = 64;
/// Width from which the four resource panels fit on one line.
const WIDE_GRAPHS: f32 = 1000.0;
/// Width of the label column in property lists (hardware).
const KEY_WIDTH: f32 = 150.0;

// ---------------------------------------------------------------------------
// Background loader (slot + generation, no Msg variants needed)
// ---------------------------------------------------------------------------

type Slot<T> = Arc<Mutex<Option<(u64, Result<T, String>)>>>;

/// One blocking read-only query run on a worker thread. Only the result of the
/// newest request is accepted, so overlapping refreshes never show stale data.
pub(super) struct Loader<T> {
    slot: Slot<T>,
    gen: u64,
    pub(super) loading: bool,
    pub(super) data: Option<T>,
    pub(super) error: Option<String>,
}

impl<T> Default for Loader<T> {
    fn default() -> Self {
        Loader { slot: Arc::new(Mutex::new(None)), gen: 0, loading: false, data: None, error: None }
    }
}

impl<T: Send + 'static> Loader<T> {
    pub(super) fn request(&mut self, ctx: &egui::Context, what: &'static str, f: fn() -> T) {
        if crate::ui::READS_OFF {
            return;
        }
        self.gen += 1;
        self.loading = true;
        let gen = self.gen;
        let slot = Arc::clone(&self.slot);
        let ctx = ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-system-read".into()).spawn(move || {
            let r = catch_unwind(AssertUnwindSafe(f)).map_err(|_| format!("Reading the {what} failed unexpectedly"));
            {
                let mut s = lock(&slot);
                if s.as_ref().is_none_or(|(g, _)| *g <= gen) {
                    *s = Some((gen, r));
                }
            }
            ctx.request_repaint();
        });
        if spawned.is_err() {
            self.loading = false;
            self.error = Some(format!("Could not start reading the {what}"));
        }
    }

    /// Pick up a finished result (UI thread, never blocks for long).
    pub(super) fn poll(&mut self) {
        if !self.loading {
            return;
        }
        let taken = lock(&self.slot).take();
        if let Some((g, r)) = taken {
            if g == self.gen {
                self.loading = false;
                match r {
                    Ok(v) => {
                        self.data = Some(v);
                        self.error = None;
                    }
                    Err(e) => self.error = Some(e),
                }
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum StartupFilter {
    #[default]
    All,
    Enabled,
    Disabled,
}

/// Everything the System page owns (lives on `WardenApp::sys`).
#[derive(Default)]
pub(in crate::ui) struct SystemState {
    monitor: ResourceMonitor,
    /// User pressed Pause: do not auto-start the monitor on enter.
    paused: bool,
    startup: Loader<Vec<StartupEntry>>,
    filter: StartupFilter,
    search: String,
}

// ---------------------------------------------------------------------------
// Hooks + page
// ---------------------------------------------------------------------------

impl WardenApp {
    /// Performance > System monitoring.
    pub(in crate::ui) fn page_monitoring(&mut self, ui: &mut Ui) {
        self.resources_section(ui);
    }

    /// System > Hardware.
    pub(in crate::ui) fn page_hardware(&mut self, ui: &mut Ui) {
        self.hardware_card(ui);
        self.platform_card(ui);
        self.storage_test_card(ui);
        self.folder_card(ui);
        self.windows_card(ui);
    }

    /// System > Driver health.
    pub(in crate::ui) fn page_drivers(&mut self, ui: &mut Ui) {
        self.drivers_card(ui);
    }

    /// System > Startup apps.
    pub(in crate::ui) fn page_startup(&mut self, ui: &mut Ui) {
        self.sys.startup.poll();
        self.startup_card(ui);
    }

    /// Navigated to System monitoring: start the monitor unless the user paused it.
    pub(in crate::ui) fn monitoring_enter(&mut self) {
        if !self.sys.paused {
            self.start_monitor();
        }
    }

    /// Navigated away from System monitoring (pause the resource monitor).
    pub(in crate::ui) fn monitoring_leave(&mut self) {
        self.sys.monitor.stop();
    }

    /// Window minimised / hidden (false) or shown again (true) while on System monitoring.
    pub(in crate::ui) fn monitoring_visibility(&mut self, visible: bool) {
        if !visible {
            self.sys.monitor.stop();
        } else if !self.sys.paused {
            self.start_monitor();
        }
    }

    /// App is closing: stop any worker threads.
    pub(in crate::ui) fn system_shutdown(&mut self) {
        self.sys.monitor.stop();
    }

    /// Re-read the startup entries in the background (also used after a toggle).
    pub(in crate::ui) fn reload_startup(&mut self) {
        let ctx = self.ctx.clone();
        self.sys.startup.request(&ctx, "startup list", startup::list);
    }

    /// Number of enabled startup entries; None until the list has been loaded.
    pub(in crate::ui) fn startup_enabled_count(&self) -> Option<usize> {
        let count = |list: &[StartupEntry]| list.iter().filter(|e| e.enabled).count();
        if let Some(list) = &self.sys.startup.data {
            return Some(count(list));
        }
        match &*lock(&self.sys.startup.slot) {
            Some((g, Ok(list))) if *g == self.sys.startup.gen => Some(count(list)),
            _ => None,
        }
    }

    fn start_monitor(&self) {
        if crate::ui::READS_OFF {
            return;
        }
        let c = self.ctx.clone();
        self.sys.monitor.start(move || c.request_repaint());
    }

    // -----------------------------------------------------------------------
    // Resources
    // -----------------------------------------------------------------------

    fn resources_section(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let running = self.sys.monitor.running();
        let history = self.sys.monitor.history();
        let latest = history.last().copied();
        let mut toggle = false;

        let tiles = resource_tiles(latest.as_ref(), running);

        let cpu: Vec<Option<f64>> = history.iter().map(|s| s.cpu_pct.map(f64::from)).collect();
        let ram: Vec<Option<f64>> =
            history.iter().map(|s| (s.ram_total_bytes > 0).then_some(s.ram_pct as f64)).collect();
        let disk: Vec<Option<f64>> = history.iter().map(|s| s.disk_active_pct.map(f64::from)).collect();
        let rx: Vec<Option<f64>> = history.iter().map(|s| s.net_rx_bps.map(to_mbps)).collect();
        let tx: Vec<Option<f64>> = history.iter().map(|s| s.net_tx_bps.map(to_mbps)).collect();
        let empty = if running { "Waiting for samples…" } else { "Paused" };

        // Four resources, each a metric with its graph underneath. The
        // secondary readings (available memory, disk throughput) join the
        // detail line of the resource they belong to.
        let joined = |a: &str, b: &str| if b == DASH || b.is_empty() { a.to_string() } else { format!("{a} · {b}") };
        let panels = vec![
            (
                Tile { caption: "CPU", value: tiles[0].value.clone(), sub: tiles[0].sub.clone() },
                GraphSpec::pct(vec![series(&cpu, t.graph_primary)]),
            ),
            (
                Tile {
                    caption: "Memory",
                    value: tiles[1].value.clone(),
                    sub: if tiles[2].value == DASH {
                        tiles[1].sub.clone()
                    } else {
                        joined(&tiles[1].sub, &format!("{} free", tiles[2].value))
                    },
                },
                GraphSpec::pct(vec![series(&ram, t.graph_primary)]),
            ),
            (
                Tile {
                    caption: "Busiest drive",
                    value: tiles[3].value.clone(),
                    sub: if tiles[4].value == DASH {
                        tiles[3].sub.clone()
                    } else {
                        format!("{} read / write, all drives", tiles[4].value)
                    },
                },
                GraphSpec::pct(vec![series(&disk, t.graph_primary)]),
            ),
            (
                Tile { caption: "Network", value: tiles[5].value.clone(), sub: tiles[5].sub.clone() },
                GraphSpec {
                    series: vec![series(&rx, t.graph_primary), series(&tx, t.graph_secondary)],
                    unit: "Mbps",
                    fixed_y_max: None,
                    legend: true,
                },
            ),
        ];

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Live usage"),
                |ui| {
                    let (label, hover) = if running {
                        ("Pause", "Stop sampling (history is kept)")
                    } else {
                        ("Resume", "Sample system-wide usage once per second")
                    };
                    if ui.add(secondary_button(&t, label)).on_hover_text(hover).clicked() {
                        toggle = true;
                    }
                    if running {
                        widgets::dot_pill(ui, &t, "live", t.success);
                    } else {
                        widgets::tag(ui, &t, "Paused");
                    }
                },
            );

            // Four across on wide windows, two by two otherwise; graphs grow
            // with the space so the page never ends in a strip of thumbnails.
            // Graphs fill the window's height: what is left below the header,
            // less each card's number block, legend and gaps and the note.
            // Four across only on very wide, short windows (ultrawide):
            // otherwise two by two keeps the graphs wider than they are tall.
            let visible = (ui.clip_rect().bottom() - ui.cursor().top()).max(0.0);
            let w = ui.available_width();
            let per_row = if w >= WIDE_GRAPHS && w > 2.0 * visible { 4 } else { 2 };
            let rows = if per_row == 4 { 1.0 } else { 2.0 };
            let per_card = 66.0 + LEGEND_H + tokens::SP_S + 8.0;
            let fill = (visible - 96.0) / rows - per_card;
            let height = fill.clamp(GRAPH_HEIGHT, if per_row == 4 { 420.0 } else { 300.0 });
            let mut panels = panels;
            while !panels.is_empty() {
                let row: Vec<_> = panels.drain(..per_row.min(panels.len())).collect();
                // Cards in a row keep one height: a card without the legend
                // leaves its space.
                let row_legend = row.iter().any(|(_, g)| g.legend);
                ui.columns(per_row, |cols| {
                    for (col, (tile, g)) in cols.iter_mut().zip(row) {
                        // One card per resource: the number, then its graph.
                        let with_legend = g.legend;
                        metric_card(col, &t, tile.caption, &tile.value, None, &tile.sub, |ui| {
                            ui.add_space(6.0);
                            small_graph(ui, &t, height, g.series, g.unit, g.fixed_y_max, empty);
                            if with_legend {
                                legend(ui, &t, &[("Download", t.graph_primary), ("Upload", t.graph_secondary)]);
                            } else if row_legend {
                                ui.add_space(LEGEND_H);
                            }
                        });
                    }
                });
                ui.add_space(tokens::SP_S);
            }
            widgets::note(
                ui,
                &t,
                "System-wide figures only, sampled once a second for the last two minutes. Warden never inspects \
                 individual processes. Sampling runs only while this page is open.",
            );
        });

        if toggle {
            if running {
                self.sys.paused = true;
                self.sys.monitor.stop();
            } else {
                self.sys.paused = false;
                self.start_monitor();
            }
        }
    }

    // -----------------------------------------------------------------------
    // Hardware / Windows / Drivers
    // -----------------------------------------------------------------------

    fn hardware_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        let loading = self.intel.loading;
        let err = self.intel.error.clone();

        let mut copy_report = false;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Components"),
                |ui| {
                    if ui
                        .add_enabled(intel.is_some(), secondary_button(&t, "Copy system report"))
                        .on_hover_text(
                            "Copies a plain-text summary for bug reports and help requests: Windows version, \
                             hardware models, driver versions, what Warden changed and findings that need \
                             attention. No names, IP or MAC addresses, network names or serial numbers.",
                        )
                        .on_disabled_hover_text("Available once the hardware has been read")
                        .clicked()
                    {
                        copy_report = true;
                    }
                    if loading && intel.is_some() {
                        widgets::spinner(ui, &t);
                    }
                },
            );
            let Some(info) =
                inventory_or_status(ui, &t, intel.as_deref(), loading, err.as_deref(), "Reading hardware…")
            else {
                return;
            };

            let gpus: Vec<Entry> = info
                .gpus
                .iter()
                .map(|g| {
                    let vram = g.vram_bytes.map(|b| format!("{} VRAM", fmt_gb(b))).unwrap_or("VRAM unavailable".into());
                    let drv = driver_text(g.driver_version.as_deref(), g.driver_date.as_deref());
                    Entry::new(Some(g.name.clone()), Some(gpu_detail(g.chip, &vram, &drv)))
                })
                .collect();
            let summary = info.ram_summary.clone().unwrap_or("module details unavailable".into());
            let speed = info.ram_speed_mts.map(|s| format!("{s} MT/s")).unwrap_or("speed unavailable".into());
            let disks: Vec<Entry> = info
                .disks
                .iter()
                .map(|d| {
                    let size = d.size_bytes.map(fmt_disk_size).unwrap_or("size unavailable".into());
                    let media = d.media.clone().unwrap_or("type unavailable".into());
                    Entry::new(Some(d.model.clone()), Some(format!("{size}, {media}")))
                })
                .collect();
            let nics: Vec<Entry> = info
                .network_adapters
                .iter()
                .map(|n| Entry::new(Some(n.device.clone()), Some(driver_text(n.version.as_deref(), n.date.as_deref()))))
                .collect();
            let rows: [(&str, Vec<Entry>); 7] = [
                ("Processor", vec![Entry::new(info.cpu.clone(), cores_text(info.cpu_cores, info.cpu_threads))]),
                ("Graphics", gpus),
                ("Memory", vec![Entry::new(info.ram_total_bytes.map(fmt_gb), Some(format!("{summary}, {speed}")))]),
                ("Motherboard", vec![Entry::new(info.board.clone(), board_detail(info.board.as_deref()))]),
                ("BIOS", vec![Entry::new(info.bios.clone(), None)]),
                ("Storage", disks),
                ("Network adapters", nics),
            ];

            // A property list: label column, value beside it, hairlines between.
            widgets::prop_group(ui, &t, |ui| {
                for (i, (label, entries)) in rows.iter().enumerate() {
                    if i > 0 {
                        row_rule(ui, &t);
                    }
                    prop_row(ui, &t, label, |ui| value_cell(ui, &t, entries));
                }
            });

            if !info.errors.is_empty() {
                egui::CollapsingHeader::new(
                    RichText::new("Some details could not be read").size(13.0).color(t.warning),
                )
                .id_salt("sys_hw_errors")
                .default_open(false)
                .show(ui, |ui| {
                    for e in &info.errors {
                        widgets::bullet(ui, &t, e, t.warning);
                    }
                });
            }
        });
        if copy_report {
            self.copy_system_report(ui.ctx());
        }
    }

    /// Builds the system report (src/sysreport.rs) and copies it. Read-only.
    fn copy_system_report(&mut self, ctx: &egui::Context) {
        let Some(intel) = self.intel.data.clone() else { return };
        let records = crate::backup::Backup::load();
        let mut applied: Vec<&str> = self.tweaks.iter().filter(|tw| records.has(tw.id)).map(|tw| tw.name).collect();
        applied.sort_unstable();
        // The rest as a kind and a number: names could be private.
        let others = records.tweaks.keys().filter(|id| !self.tweaks.iter().any(|tw| tw.id == id.as_str())).count();
        let counted: Vec<String> = [
            ("DNS servers", usize::from(crate::net_dns::has_dns_backup())),
            ("Game CPU priorities", crate::priority::list_entries().len()),
            ("Startup apps", crate::startup::backed_up_ids(&records).len()),
            ("Other settings (Debloat, graphics preferences)", others),
        ]
        .into_iter()
        .filter(|(_, n)| *n > 0)
        .map(|(kind, n)| format!("{kind}: {n}"))
        .collect();
        applied.extend(counted.iter().map(String::as_str));
        let found = self.findings_now();
        let net = intel.platform.net.as_deref().unwrap_or_default();
        let text = crate::sysreport::build(&crate::sysreport::Input {
            inventory: Some(&intel.inventory),
            monitors: &intel.platform.monitors,
            net,
            applied: &applied,
            records_incomplete: records.unreadable || records.damaged || records.read_only,
            findings: &found.items,
        });
        ctx.copy_text(text);
        self.toast(
            true,
            "System report copied. It has no names, IP or MAC addresses, network names or serial numbers.",
        );
    }

    /// v0.6: what the hardware checks read, in plain terms. Findings built
    /// from it are on Performance > Diagnostics.
    fn folder_card(&mut self, ui: &mut Ui) {
        use crate::probe::folder::{assess, DriveKind, Location};
        let t = self.theme;
        let Some(i) = self.intel.data.clone() else { return };
        self.intel.poll_folder();
        // What Warden knows about physical drive `n`.
        let kind_of = |n: u32| -> DriveKind {
            let wc = i.platform.write_caches.iter().find(|c| c.drive == n);
            let model = wc.and_then(|c| c.model.clone());
            let media = model
                .as_deref()
                .and_then(|m| i.inventory.disks.iter().find(|d| d.model.trim().eq_ignore_ascii_case(m.trim())))
                .and_then(|d| d.media.clone());
            DriveKind { model, media, bus: wc.filter(|c| c.removable).map(|_| "USB".to_string()) }
        };
        let others: Vec<(String, DriveKind, u64)> = i
            .platform
            .volumes
            .iter()
            .filter_map(|v| v.disk.map(|n| (v.letter.clone(), kind_of(n), v.free_bytes)))
            .collect();
        let busy = self.intel.folder_busy;
        let mut pick = false;
        card(ui, &t, |ui| {
            card_title(ui, &t, "Folder check");
            widgets::note(
                ui,
                &t,
                "Choose a folder, such as where you keep games, to see which drive it's really on and what that means \
                 for loading. Warden looks only at the folder's location: nothing inside it is listed or read, and \
                 the path isn't saved.",
            );
            ui.horizontal(|ui| {
                if busy {
                    widgets::spinner(ui, &t);
                    widgets::muted(ui, &t, "Waiting for a folder…");
                } else if ui
                    .add(widgets::small_button(
                        &t,
                        if self.intel.folder.is_some() { "Choose another folder" } else { "Choose a folder" },
                        t.text,
                    ))
                    .clicked()
                {
                    pick = true;
                }
            });
            match &self.intel.folder {
                None => {}
                Some(Err(e)) => {
                    widgets::error_line(ui, &t, &format!("Warden couldn't check that folder: {e}."), "");
                }
                Some(Ok(p)) => widgets::prop_group(ui, &t, |ui| {
                    let drive = match p.location {
                        Location::Local { disk } => Some(kind_of(disk)),
                        _ => None,
                    };
                    let a = assess(p, drive.as_ref(), &others);
                    prop_row(ui, &t, "Folder", |ui| {
                        ui.label(RichText::new(p.path.to_string_lossy()).color(t.text));
                    });
                    row_rule(ui, &t);
                    prop_row(ui, &t, "Drive", |ui| {
                        let fs = p.file_system.as_deref().map(|f| format!(", {f}")).unwrap_or_default();
                        let letter = p.letter.as_deref().map(|l| format!("{l} ")).unwrap_or_default();
                        ui.label(RichText::new(format!("{letter}{}{fs}", a.drive)).color(t.text));
                    });
                    row_rule(ui, &t);
                    prop_row(ui, &t, "For games", |ui| {
                        ui.vertical(|ui| {
                            for n in &a.notes {
                                ui.label(RichText::new(n).color(t.text));
                            }
                        });
                    });
                    if let Some(r) = &a.relocate {
                        row_rule(ui, &t);
                        prop_row(ui, &t, "Faster place", |ui| {
                            ui.label(RichText::new(r).color(t.text));
                        });
                    }
                }),
            }
        });
        if pick {
            self.intel.check_folder(ui.ctx());
        }
    }

    fn storage_test_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let Some(i) = self.intel.data.clone() else { return };
        self.intel.poll_disk_test();
        let vols: Vec<_> = i.platform.volumes.iter().filter(|v| v.total_bytes > 0).cloned().collect();
        if vols.is_empty() {
            return;
        }
        // Model and type of the drive behind each volume.
        let drive_of = |v: &crate::probe::storage::Volume| -> (Option<String>, Option<String>) {
            let model = v
                .disk
                .and_then(|n| i.platform.write_caches.iter().find(|c| c.drive == n))
                .and_then(|c| c.model.clone());
            let media = model
                .as_deref()
                .and_then(|m| i.inventory.disks.iter().find(|d| d.model.trim().eq_ignore_ascii_case(m.trim())))
                .and_then(|d| d.media.clone());
            (model, media)
        };
        let pick = self.intel.disk_pick.clone().filter(|p| vols.iter().any(|v| &v.letter == p));
        let pick = pick.unwrap_or_else(|| vols[0].letter.clone());
        let running = self.intel.disk_running.clone();
        let mut run = None;
        card(ui, &t, |ui| {
            card_title(ui, &t, "Storage speed test");
            widgets::note(
                ui,
                &t,
                "Measures how fast a drive reads and writes, in about 25 seconds. It writes one temporary file of up \
                 to 1 GB, which Windows deletes as soon as the test ends, even if Warden closes. On drives other \
                 than the Windows drive, the file goes in a \"Warden speed test\" folder, which Warden \
                 removes afterwards. Close games and large downloads first: the test slows the drive while it runs.",
            );
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                for v in &vols {
                    let (model, _) = drive_of(v);
                    let label = match model {
                        Some(m) => format!("{} {m}", v.letter),
                        None => v.letter.clone(),
                    };
                    if ui.add_enabled(running.is_none(), chip(&t, &label, v.letter == pick)).clicked() {
                        self.intel.disk_pick = Some(v.letter.clone());
                    }
                }
            });
            ui.horizontal(|ui| match &running {
                Some(l) => {
                    widgets::spinner(ui, &t);
                    widgets::muted(ui, &t, format!("Testing {l}…"));
                }
                None => {
                    if ui.add(widgets::small_button(&t, "Run test", t.text)).clicked() {
                        run = vols.iter().find(|v| v.letter == pick).map(|v| (v.letter.clone(), v.system));
                    }
                }
            });
            let results: Vec<_> = self
                .intel
                .disk_results
                .iter()
                .filter_map(|(letter, r)| vols.iter().find(|v| &v.letter == letter).map(|v| (letter, r, v)))
                .collect();
            if !results.is_empty() {
                widgets::prop_group(ui, &t, |ui| {
                    for (n, (letter, r, v)) in results.into_iter().enumerate() {
                        let (model, media) = drive_of(v);
                        if n > 0 {
                            row_rule(ui, &t);
                        }
                        let name = match model {
                            Some(m) => format!("{letter} ({m})"),
                            None => letter.clone(),
                        };
                        prop_row(ui, &t, &name, |ui| match r {
                            Ok(b) => {
                                ui.label(
                                    RichText::new(crate::probe::diskbench::interpret(b, media.as_deref()))
                                        .color(t.text),
                                );
                            }
                            Err(e) => {
                                widgets::muted(ui, &t, format!("The test didn't finish: {e}."));
                            }
                        });
                    }
                });
            }
        });
        if let Some((l, system)) = run {
            self.intel.run_disk_test(ui.ctx(), l, system);
        }
    }

    fn platform_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        let loading = self.intel.loading;
        let err = self.intel.error.clone();
        let mut open = false;
        self.intel.poll_bandwidth();
        let bandwidth = self.intel.bandwidth.clone();
        let bw_running = self.intel.bw_running;
        let mut measure = false;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Platform details"),
                |ui| {
                    if intel.is_some() && ui.add(widgets::small_button(&t, "Open Diagnostics", t.text)).clicked() {
                        open = true;
                    }
                },
            );
            if inventory_or_status(ui, &t, intel.as_deref(), loading, err.as_deref(), "Reading hardware…").is_none() {
                return;
            }
            let Some(i) = intel.as_deref() else { return };
            widgets::note(
                ui,
                &t,
                "Read from Windows and the firmware, without changing anything. What Warden concludes from it is \
                 on Diagnostics.",
            );
            widgets::prop_group(ui, &t, |ui| {
                for (n, (label, entries)) in platform_rows(i).iter().enumerate() {
                    if n > 0 {
                        row_rule(ui, &t);
                    }
                    prop_row(ui, &t, label, |ui| value_cell(ui, &t, entries));
                }
                row_rule(ui, &t);
                prop_row(ui, &t, "Memory bandwidth", |ui| {
                    ui.vertical(|ui| {
                        match &bandwidth {
                            Some(Ok(b)) => {
                                let amd =
                                    matches!(i.facts.cpu.as_ref().map(|c| c.vendor), Some(crate::hw::CpuVendor::Amd));
                                ui.label(
                                    RichText::new(crate::probe::membw::interpret(b, &i.inventory.memory_modules, amd))
                                        .color(t.text),
                                );
                            }
                            Some(Err(e)) => {
                                widgets::muted(ui, &t, format!("The measurement didn't finish: {e}."));
                            }
                            None => {
                                widgets::muted(
                                    ui,
                                    &t,
                                    "Not measured. The test reads 512 MB of memory on every core for under a second. \
                                     Close games first so they don't skew the result.",
                                );
                            }
                        }
                        ui.horizontal(|ui| {
                            if bw_running {
                                widgets::spinner(ui, &t);
                                widgets::muted(ui, &t, "Measuring…");
                            } else {
                                let label = if bandwidth.is_some() { "Measure again" } else { "Measure" };
                                if ui.add(widgets::small_button(&t, label, t.text)).clicked() {
                                    measure = true;
                                }
                            }
                        });
                    });
                });
            });
        });
        if open {
            self.go_to(super::Page::Diagnostics);
        }
        if measure {
            self.intel.measure_bandwidth(ui.ctx());
        }
    }

    fn windows_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        let loading = self.intel.loading;
        let err = self.intel.error.clone();
        card(ui, &t, |ui| {
            card_title(ui, &t, "Windows installation");
            let Some(info) =
                inventory_or_status(ui, &t, intel.as_deref(), loading, err.as_deref(), "Reading Windows version…")
            else {
                return;
            };
            // Four short facts: one strip of caption-over-value cells.
            let fields = [
                ("Edition", &info.os_edition),
                ("Version", &info.os_version),
                ("Build", &info.os_build),
                ("Architecture", &info.arch),
            ];
            let stats: Vec<widgets::Stat> =
                fields.iter().map(|(k, v)| widgets::Stat::new(k, or_unavailable(v.as_deref()))).collect();
            widgets::stat_strip(ui, &t, &stats);
        });
    }

    /// Driver Health Monitor (v0.5) plus the raw driver list. Informational:
    /// Warden never downloads, installs or rolls back drivers.
    fn drivers_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        let loading = self.intel.loading;
        let intel_err = self.intel.error.clone();
        let mut notify = self.settings.driver_notifications;
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Driver health");
                    widgets::info_icon(
                        ui,
                        &t,
                        "Critical attention: an important device has a problem.\nWorth reviewing: a less urgent problem.\nNo action needed: nothing found.\nUnknown: Windows didn't report enough to check.\n\nHover any status for more.",
                    );
                },
                |ui| {
                    if loading {
                        widgets::spinner(ui, &t);
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Based on device errors, missing drivers and verified advisories. Driver age and newer releases \
                 aren't treated as problems. Warden never installs, updates or rolls back drivers.",
            );
            let Some(intel) = intel else {
                if loading {
                    widgets::loading_line(ui, &t, "Checking devices and drivers…");
                } else if let Some(e) = &intel_err {
                    widgets::error_line(ui, &t, e, "Press Refresh above to try again.");
                }
                return;
            };
            let report = &intel.drivers;
            for e in &report.errors {
                widgets::error_line(ui, &t, e, "Some checks below may show Unknown.");
            }
            if !report.problems_read {
                widgets::note(ui, &t, "Device problems couldn't be read, so health is shown as Unknown.");
            }
            // The four counts lead: one metric card each, in its status colour
            // when there is something to count.
            let statuses = [
                DriverStatus::CriticalAttention,
                DriverStatus::WorthReviewing,
                DriverStatus::NoActionNeeded,
                DriverStatus::Unknown,
            ];
            let captions = statuses.map(|s| s.label());
            let per_row = widgets::metric_cards_per_row(ui, &t, &captions);
            for row in statuses.chunks(per_row) {
                ui.columns(per_row, |cols| {
                    for (col, s) in cols.iter_mut().zip(row) {
                        let n = report.items.iter().filter(|a| a.status == *s).count();
                        let color = match driver_tone(*s) {
                            Tone::Muted => None,
                            _ if n == 0 => None,
                            tn => Some(widgets::tone_color(&t, tn)),
                        };
                        let what = if n == 1 { "device" } else { "devices" };
                        let r = col.scope(|ui| metric_card(ui, &t, s.label(), &n.to_string(), color, what, |_| {}));
                        r.response.on_hover_text(s.meaning());
                    }
                });
            }
            widgets::group(ui, &t, |ui| {
                let w = table::layout_dropping(
                    ui,
                    &[
                        Col::Fixed(150.0),
                        Col::Fixed(124.0),
                        table::flex(1.0, 140.0),
                        table::flex(1.0, 130.0),
                        table::flex(1.4, 150.0),
                        Col::Fixed(92.0),
                    ],
                    &[1, 5, 3],
                );
                ui.spacing_mut().item_spacing.y = 3.0;
                ui.add_space(4.0);
                table::header(ui, &t, &w, &["Status", "Type", "Device", "Installed", "Assessment", ""]);
                for (n, a) in report.items.iter().enumerate() {
                    let ver = match (&a.installed_version, &a.provider) {
                        (Some(v), Some(p)) => format!("{v} ({p})"),
                        (Some(v), None) => v.clone(),
                        (None, _) => "n/a".into(),
                    };
                    if n > 0 {
                        widgets::divider(ui, &t);
                    }
                    table::row(ui, &w, 28.0, |i, ui| match i {
                        0 => {
                            driver_badge(ui, &t, a.status, a.status.label()).on_hover_text(a.status.meaning());
                        }
                        1 => {
                            widgets::note(ui, &t, a.component.label());
                        }
                        // Device and assessment wrap onto a second line
                        // before they are cut (full text on hover).
                        2 => {
                            table::text_rows(ui, RichText::new(&a.device).color(t.text), "", egui::Sense::hover(), 2);
                        }
                        3 => {
                            table::text(ui, RichText::new(&ver).color(t.text), &ver);
                        }
                        4 => {
                            let first = a.reasoning.first().cloned().unwrap_or_default();
                            let all = a.reasoning.join("\n\n");
                            table::text_rows(
                                ui,
                                RichText::new(first).color(t.text_muted),
                                &all,
                                egui::Sense::hover(),
                                2,
                            );
                        }
                        _ => {
                            if let Some(url) = a.source {
                                ui.hyperlink_to("Manufacturer", url).on_hover_text(url);
                            }
                        }
                    });
                }
            });
            ui.horizontal(|ui| {
                const LABEL: &str = "Notify me about important new findings";
                const HOVER: &str = "Checked when Warden starts or you press Refresh here, never in the background. \
                                     Each finding is announced once.";
                ui.spacing_mut().item_spacing.x = 10.0;
                let r = pill_switch(ui, &t, PillSwitch::new(notify, LABEL)).on_hover_text(HOVER);
                // Clickable, but not a second Tab stop: the switch is the
                // keyboard control (this label had no visible focus).
                let l = ui
                    .add(egui::Label::new(RichText::new(LABEL).color(t.text)).sense(egui::Sense::CLICK))
                    .on_hover_text(HOVER);
                if r.clicked() || l.clicked() {
                    notify = !notify;
                }
            });

            egui::CollapsingHeader::new(RichText::new("All driver details").color(t.text_muted))
                .id_salt("all_driver_details")
                .show(ui, |ui| raw_driver_grid(ui, &t, &intel.inventory));
        });
        if notify != self.settings.driver_notifications {
            self.settings.driver_notifications = notify;
            self.settings_dirty = Some(std::time::Instant::now());
        }
    }

    // -----------------------------------------------------------------------
    // Startup apps
    // -----------------------------------------------------------------------

    fn startup_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let busy = self.busy.is_some();
        let mut filter = self.sys.filter;
        let mut query = self.sys.search.clone();
        let mut toggle: Option<StartupEntry> = None;
        let loader = &self.sys.startup;
        let loading = loader.loading;
        let counts = loader.data.as_ref().map(|l| (l.iter().filter(|e| e.enabled).count(), l.len()));

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Apps that start with Windows");
                    if let Some((enabled, total)) = counts {
                        widgets::muted(ui, &t, format!("{enabled} of {total} enabled"));
                    }
                },
                |ui| {
                    if loading && loader.data.is_some() {
                        widgets::spinner(ui, &t);
                    }
                },
            );

            let Some(list) = loaded_or_status(ui, &t, loader, "Reading startup entries…") else { return };
            let enabled = list.iter().filter(|e| e.enabled).count();
            let disabled = list.len() - enabled;

            if list.is_empty() {
                widgets::empty_state(
                    ui,
                    &t,
                    "No startup apps found",
                    "Store apps aren't listed here. See Startup apps in Task Manager.",
                );
            } else {
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    for (f, label) in [
                        (StartupFilter::All, format!("All ({})", list.len())),
                        (StartupFilter::Enabled, format!("Enabled ({enabled})")),
                        (StartupFilter::Disabled, format!("Disabled ({disabled})")),
                    ] {
                        if ui.add(chip(&t, &label, filter == f)).clicked() {
                            filter = f;
                        }
                    }
                    ui.add_space(8.0);
                    ui.add(
                        egui::TextEdit::singleline(&mut query).hint_text("Search name or path").desired_width(220.0),
                    );
                });

                let rows: Vec<&StartupEntry> = list
                    .iter()
                    .filter(|e| match filter {
                        StartupFilter::All => true,
                        StartupFilter::Enabled => e.enabled,
                        StartupFilter::Disabled => !e.enabled,
                    })
                    .filter(|e| startup_matches(e, &query))
                    .collect();
                if rows.is_empty() {
                    widgets::empty_state(ui, &t, "No entries match this filter", "");
                } else {
                    // Fixed columns; the path column takes what's left.
                    widgets::group(ui, &t, |ui| {
                        let widths = startup_widths(ui.available_width(), ui.spacing().item_spacing.x);
                        ui.spacing_mut().item_spacing.y = 3.0;
                        ui.add_space(4.0);
                        startup_header(ui, &t, &widths);
                        for (i, e) in rows.into_iter().enumerate() {
                            if i > 0 {
                                widgets::divider(ui, &t);
                            }
                            if startup_row(ui, &t, e, busy, &widths) {
                                toggle = Some(e.clone());
                            }
                        }
                    });
                }
            }
            widgets::note(
                ui,
                &t,
                "Uses Windows' own startup switches (same as Task Manager). Entries are never deleted. \
                 Security software, anti-cheat and Windows components Warden recognises can't be turned off here. It \
                 can't recognise every one, so check what an entry is before you turn it off.",
            );
        });

        self.sys.filter = filter;
        self.sys.search = query;
        if let Some(e) = toggle {
            self.open_startup_confirm(e);
        }
    }

    #[cfg(test)]
    pub(in crate::ui) fn startup_test_entry(&mut self, name: &str, exe: &str, enabled: bool) {
        self.sys.startup.data = Some(vec![StartupEntry {
            id: "x".into(),
            name: name.into(),
            command: exe.into(),
            exe_path: Some(exe.into()),
            location: startup::StartupLocation::RunUser,
            enabled,
            exe_exists: Some(true),
            protected: startup::protected_reason(name, exe),
            uncertain: None,
            needs_admin: false,
        }]);
    }

    fn open_startup_confirm(&mut self, e: StartupEntry) {
        if e.keeps_on().is_some() || self.busy.is_some() {
            return;
        }
        let enable = !e.enabled;
        let name = e.name.clone();
        let id = e.id.clone();

        let mut lines = vec![
            if enable {
                format!("{name} will start with Windows again")
            } else {
                format!("{name} will not start with Windows")
            },
            format!("Location: {}", e.location.label()),
            "Uses Windows' own startup switch, the same one as Task Manager. The entry isn't deleted.".to_string(),
        ];
        if let Some(note) = startup::known_note(&e).filter(|_| !enable) {
            lines.push(note.to_string());
        }
        if e.needs_admin {
            lines.push("Applies to every user of this PC".to_string());
        }
        let note = if enable {
            "You can disable it again here or restore it from History."
        } else {
            "You can re-enable it here or restore it from History."
        };

        self.confirm_generic(GenericConfirm {
            title: if enable { "Enable startup app".into() } else { "Disable startup app".into() },
            lines,
            note: Some(note.to_string()),
            confirm_label: if enable { "Enable".into() } else { "Disable".into() },
            danger: false,
            busy_label: format!("{} {name}", if enable { "Enabling" } else { "Disabling" }),
            after: After { then: Some(|app: &mut WardenApp| app.reload_startup()), ..Default::default() },
            action: Box::new(move || match crate::elevated::set_startup(&id, enable) {
                Ok(()) if enable => (true, format!("{name} will start with Windows again")),
                Ok(()) => (true, format!("{name} will no longer start with Windows")),
                Err(err) => (false, format!("{name}: {err}")),
            }),
        });
    }
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

fn series(values: &[Option<f64>], color: egui::Color32) -> Series<'_> {
    Series { values, color, loss_ticks: false }
}

/// One small usage graph of the Live usage section.
struct GraphSpec<'a> {
    series: Vec<Series<'a>>,
    unit: &'static str,
    fixed_y_max: Option<f64>,
    /// Show the download / upload legend under it.
    legend: bool,
}

impl<'a> GraphSpec<'a> {
    /// A 0-100 % graph.
    fn pct(series: Vec<Series<'a>>) -> Self {
        GraphSpec { series, unit: "%", fixed_y_max: Some(100.0), legend: false }
    }
}

/// Hairline between the rows of a list inside a section.
/// The Platform details rows. Pure. A reading that failed shows its reason.
fn platform_rows(i: &Intel) -> Vec<(&'static str, Vec<Entry>)> {
    use crate::probe::pcie::{Attach, PcieLink};
    use crate::probe::power::{aspm_label, boost_label};
    let p = &i.platform;
    let failed = |e: &str| vec![Entry::new(None, Some(format!("Couldn't read: {e}")))];
    let layout = match &p.topology {
        Ok(t) => {
            let cores = match t.core_split() {
                Some((pc, ec)) => format!("{pc} performance + {ec} efficient cores, {} threads", t.threads()),
                None => format!("{} cores, {} threads", t.cores.len(), t.threads()),
            };
            let l3: Vec<String> = t.l3.iter().map(|c| format!("{} MB", c.size_bytes >> 20)).collect();
            let cache =
                if l3.is_empty() { "L3 cache not reported".to_string() } else { format!("L3: {}", l3.join(" + ")) };
            vec![Entry::new(Some(cores), Some(cache))]
        }
        Err(e) => failed(e),
    };
    let micro = match &p.microcode {
        Ok(r) => vec![Entry::new(Some(format!("{r:#x}")), None)],
        Err(e) => failed(e),
    };
    let power = match &p.power {
        Ok(c) => {
            let pct = |v: Option<u32>| v.map(|v| format!("{v}%")).unwrap_or_else(|| "not reported".into());
            // Hybrid processors: the performance cores have their own limit.
            let own = c.fast_max_state.filter(|f| Some(*f) != c.max_state);
            let max = pct(c.max_state) + &own.map(|f| format!(" (performance cores {f}%)")).unwrap_or_default();
            let main = format!(
                "Maximum {max}, minimum {}, boost {}",
                pct(c.min_state),
                c.boost_mode.map(boost_label).unwrap_or("not reported").to_lowercase()
            );
            let epp = c.fast_epp.or(c.epp).map(|e| format!("Energy preference {e} (0 favours performance)"));
            let aspm = c.aspm.map(|a| format!("PCI Express power saving: {}", aspm_label(a).to_lowercase()));
            let detail = [epp, aspm].into_iter().flatten().collect::<Vec<_>>().join(". ");
            vec![Entry::new(Some(main), (!detail.is_empty()).then_some(detail))]
        }
        Err(e) => failed(e),
    };
    let memory: Vec<Entry> = i
        .inventory
        .memory_modules
        .iter()
        .map(|m| {
            let slot = m.device_locator.clone().or(m.bank_label.clone()).unwrap_or_else(|| "Unknown slot".into());
            let size = m.capacity.map(|c| format!("{} GB", c >> 30)).unwrap_or_else(|| "size unavailable".into());
            let mut detail = vec![size];
            if let Some(b) = &m.bank_label {
                detail.push(b.clone());
            }
            if let Some(s) = m.configured_mts {
                detail.push(format!("{s} MT/s"));
            }
            if let Some(pn) = &m.part_number {
                detail.push(pn.clone());
            }
            Entry::new(Some(slot), Some(detail.join(", ")))
        })
        .collect();
    let health = |h: Option<u64>| match h {
        Some(0) => "Healthy",
        Some(1) => "Warning",
        Some(2) => "Unhealthy",
        _ => "Health not reported",
    };
    let mut drives: Vec<Entry> =
        i.inventory.disks.iter().map(|d| Entry::new(Some(d.model.clone()), Some(health(d.health).into()))).collect();
    drives.push(Entry::new(
        Some("TRIM".into()),
        Some(match p.trim {
            Ok(true) => "On (Windows' default)".into(),
            Ok(false) => "Off".into(),
            Err(ref e) => format!("Couldn't be read: {e}"),
        }),
    ));
    let space: Vec<Entry> = p
        .volumes
        .iter()
        .map(|v| {
            Entry::new(
                Some(format!("{}{}", v.letter, if v.system { " (Windows)" } else { "" })),
                Some(format!("{} free of {} ({:.0}%)", fmt_gb(v.free_bytes), fmt_gb(v.total_bytes), v.free_pct())),
            )
        })
        .collect();
    let pcie = match &p.pcie {
        Ok(links) => links
            .iter()
            .map(|l| {
                let name = l.drive.clone().unwrap_or_else(|| l.name.clone());
                let detail = match l.attach {
                    Attach::RootPort => format!(
                        "Now {}, supports {}. Speed drops at idle by design.",
                        PcieLink::describe(l.current_gen, l.current_width),
                        PcieLink::describe(l.max_gen, l.max_width)
                    ),
                    Attach::BehindSwitch => "Slot link not readable: the card has a built-in PCIe switch, and \
                                             Windows only reports the link inside the card."
                        .into(),
                    Attach::Unknown => "Couldn't tell how the device is connected.".into(),
                };
                Entry::new(Some(name), Some(detail))
            })
            .collect(),
        Err(e) => failed(e),
    };
    let displays = if p.monitors.is_empty() {
        vec![Entry::new(None, Some("No active displays read.".to_string()))]
    } else {
        p.monitors
            .iter()
            .map(|m| {
                let offered = m.offered.iter().copied().fold(0.0f64, f64::max);
                let advertised = match &m.edid {
                    Ok(e) => match e.max_at_native() {
                        Some(t) => format!(
                            "monitor advertises up to {:.0} Hz at {}x{}",
                            t.refresh_hz.round(),
                            t.width,
                            t.height
                        ),
                        None => "monitor's top mode not found in its EDID".into(),
                    },
                    Err(e) => format!("monitor capabilities not read ({e})"),
                };
                let conn = m.connection.as_deref().unwrap_or("connection not reported");
                let running = match (m.resolution, m.native) {
                    (Some(r), Some(n)) if r != n => {
                        format!(" Running at {}x{} (the panel is {}x{}).", r.0, r.1, n.0, n.1)
                    }
                    _ => String::new(),
                };
                Entry::new(
                    Some(m.label.clone()),
                    Some(format!("{conn}. Windows offers up to {:.0} Hz; {advertised}.{running}", offered.round())),
                )
            })
            .collect()
    };
    vec![
        ("Processor layout", layout),
        ("Microcode", micro),
        ("Power plan", power),
        ("PCI Express", pcie),
        ("Displays", displays),
        ("Memory modules", memory),
        ("Drives", drives),
        ("Free space", space),
    ]
}

pub(super) fn row_rule(ui: &mut Ui, t: &Theme) {
    widgets::group_rule(ui, t);
}

/// One row of a property list: a muted label in a fixed column, the value
/// (one or more lines) beside it. Lists sit in a [`widgets::prop_group`].
pub(super) fn prop_row(ui: &mut Ui, t: &Theme, label: &str, value: impl FnOnce(&mut Ui)) {
    widgets::prop_row(ui, t, label, KEY_WIDTH, value);
}

fn small_graph(
    ui: &mut Ui,
    t: &Theme,
    height: f32,
    series: Vec<Series<'_>>,
    unit: &str,
    fixed_y_max: Option<f64>,
    empty: &str,
) {
    let mut g = LineGraph::new(series, GRAPH_SLOTS);
    g.height = height;
    g.unit = unit;
    g.fixed_y_max = fixed_y_max;
    g.min_y_max = 1.0;
    g.caption = Some("2 min".into());
    g.empty_text = empty;
    g.framed = false;
    line_graph(ui, t, &g);
}

/// Colour swatches with labels (painted, no glyphs).
fn legend(ui: &mut Ui, t: &Theme, items: &[(&str, egui::Color32)]) {
    let size = egui::vec2(ui.available_width(), LEGEND_H);
    ui.allocate_ui_with_layout(size, egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_size(size);
        ui.spacing_mut().item_spacing.x = 6.0;
        for (label, color) in items {
            let (rect, _) = ui.allocate_exact_size(egui::vec2(12.0, 12.0), egui::Sense::hover());
            ui.painter().line_segment([rect.left_center(), rect.right_center()], egui::Stroke::new(2.0_f32, *color));
            ui.label(RichText::new(*label).size(12.0).color(t.text_muted));
            ui.add_space(8.0);
        }
    });
}

/// The loaded data, or a spinner / error / placeholder line (returns None).
fn loaded_or_status<'a, T>(ui: &mut Ui, t: &Theme, loader: &'a Loader<T>, loading_text: &str) -> Option<&'a T> {
    if let Some(err) = &loader.error {
        widgets::error_line(ui, t, err, "Press Refresh above to try again.");
    }
    match &loader.data {
        Some(d) => Some(d),
        None => {
            if loader.loading {
                widgets::loading_line(ui, t, loading_text);
                widgets::skeleton(ui, t, 4);
            } else if loader.error.is_none() {
                widgets::muted(ui, t, "Not loaded yet. Press Refresh above to read it.");
            }
            None
        }
    }
}

/// The shared hardware read (ui/intel.rs), or its loading / error state.
fn inventory_or_status<'a>(
    ui: &mut Ui,
    t: &Theme,
    intel: Option<&'a Intel>,
    loading: bool,
    error: Option<&str>,
    loading_text: &str,
) -> Option<&'a SystemInfo> {
    if let Some(err) = error {
        widgets::error_line(ui, t, err, "Press Refresh above to try again.");
    }
    match intel {
        Some(i) => Some(&i.inventory),
        None => {
            if loading {
                widgets::loading_line(ui, t, loading_text);
                widgets::skeleton(ui, t, 4);
            } else if error.is_none() {
                widgets::muted(ui, t, "Not loaded yet. Press Refresh above to read it.");
            }
            None
        }
    }
}

fn copyable(ui: &mut Ui, text: RichText) -> egui::Response {
    ui.add(egui::Label::new(text).selectable(true))
}

fn unavailable(ui: &mut Ui, t: &Theme) {
    ui.label(RichText::new(UNAVAILABLE).color(t.text_muted));
}

/// Single value: text, or muted "Unavailable".
fn opt_cell(ui: &mut Ui, t: &Theme, v: Option<&str>) {
    let present = v.is_some_and(|s| !s.trim().is_empty());
    let text = or_unavailable(v);
    if present {
        copyable(ui, RichText::new(text).color(t.text));
    } else {
        unavailable(ui, t);
    }
}

/// A main value plus an optional muted detail line.
struct Entry {
    main: Option<String>,
    detail: Option<String>,
}

/// The chipset named in the board model, as the Motherboard row's second line.
fn board_detail(board: Option<&str>) -> Option<String> {
    crate::knowledge::board::chipset(board?).map(|c| format!("{c} chipset"))
}

impl Entry {
    fn new(main: Option<String>, detail: Option<String>) -> Self {
        Entry { main, detail }
    }
}

/// One grid cell with one or more entries (GPUs, disks, ...). Empty -> "Unavailable".
fn value_cell(ui: &mut Ui, t: &Theme, entries: &[Entry]) {
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        if entries.is_empty() {
            unavailable(ui, t);
            return;
        }
        for (i, e) in entries.iter().enumerate() {
            if i > 0 {
                ui.add_space(6.0);
            }
            opt_cell(ui, t, e.main.as_deref());
            if let Some(d) = &e.detail {
                copyable(ui, RichText::new(d).size(12.5).color(t.text_muted));
            }
        }
    });
}

/// Column widths of the startup table: name, path (flexible), location,
/// status, notes, action.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StartupWidths {
    name: f32,
    path: f32,
    location: f32,
    status: f32,
    notes: f32,
    action: f32,
}

/// Pure: name and path share the free width (path gets more); the rest are fixed.
fn startup_widths(available: f32, gap: f32) -> StartupWidths {
    // Narrow window: location, then notes, are hidden (the action stays).
    let w = table::responsive(
        available,
        gap,
        &[
            table::flex(1.0, 140.0),
            table::flex(1.4, 120.0),
            Col::Fixed(170.0),
            Col::Fixed(84.0),
            Col::Fixed(130.0),
            Col::Fixed(76.0),
        ],
        &[2, 4],
    );
    StartupWidths { name: w[0], path: w[1], location: w[2], status: w[3], notes: w[4], action: w[5] }
}

/// Pure: case-insensitive match on name, path or command.
fn startup_matches(e: &StartupEntry, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    e.name.to_lowercase().contains(&q)
        || e.exe_path.as_deref().is_some_and(|p| p.to_lowercase().contains(&q))
        || e.command.to_lowercase().contains(&q)
}

impl StartupWidths {
    /// The widths in column order, for the shared table rows.
    fn cols(&self) -> [f32; 6] {
        [self.name, self.path, self.location, self.status, self.notes, self.action]
    }
}

fn startup_header(ui: &mut Ui, t: &Theme, w: &StartupWidths) {
    table::header(ui, t, &w.cols(), &["App", "Path", "Location", "Status", "Notes", ""]);
}

/// One startup table row. Returns true if the toggle was clicked.
fn startup_row(ui: &mut Ui, t: &Theme, e: &StartupEntry, busy: bool, w: &StartupWidths) -> bool {
    let protected_hover = e.protected.map(|r| {
        format!(
            "Warden won't turn this entry off ({r}). Turning off security software, anti-cheat or \
             Windows components at startup can break protection or games."
        )
    });
    let mut clicked = false;

    table::row(ui, &w.cols(), 26.0, |i, ui| match i {
        // Name: up to two lines, then an ellipsis; full name on hover.
        0 => {
            table::text_rows(
                ui,
                RichText::new(&e.name).font(semibold(13.5)).color(t.text),
                "",
                egui::Sense::hover(),
                2,
            );
        }
        // Path: middle-truncated to fit, full path (and command) on hover.
        1 => {
            let path = e
                .exe_path
                .clone()
                .filter(|p| !p.trim().is_empty())
                .or_else(|| Some(e.command.clone()).filter(|c| !c.trim().is_empty()));
            match path {
                Some(p) => {
                    let chars = ((w.path / 7.0) as usize).clamp(16, PATH_MAX_CHARS * 2);
                    let hover = if e.command.trim().is_empty() || e.command == p {
                        p.clone()
                    } else {
                        format!("{p}\n\nCommand: {}", e.command)
                    };
                    table::text(ui, RichText::new(truncate_middle(&p, chars)).size(12.0).color(t.text_muted), &hover);
                }
                None => {
                    ui.label(RichText::new("Path unavailable").size(12.0).color(t.text_muted));
                }
            }
        }
        2 => {
            ui.add(egui::Label::new(RichText::new(e.location.label()).size(12.5).color(t.text_muted)).truncate());
        }
        3 => {
            if e.enabled {
                status_badge(ui, t, "Enabled", Tone::Success);
            } else {
                status_badge(ui, t, "Disabled", Tone::Neutral);
            }
        }
        4 => {
            ui.spacing_mut().item_spacing.x = 4.0;
            if let (Some(_), Some(hover)) = (e.protected, &protected_hover) {
                status_badge(ui, t, "Protected", Tone::Warning).on_hover_text(hover);
            }
            let missing = e.exe_exists == Some(false);
            if missing {
                let hover = e
                    .uncertain
                    .clone()
                    .filter(|u| u.starts_with("Program file not found"))
                    .unwrap_or_else(|| "The program file this entry points to was not found.".into());
                status_badge(ui, t, "Missing", Tone::Danger).on_hover_text(hover);
            }
            if let Some(reason) = &e.uncertain {
                if !(missing && reason.starts_with("Program file not found")) {
                    widgets::tag(ui, t, "Uncertain").on_hover_text(reason);
                }
            }
            if e.needs_admin {
                widgets::tag(ui, t, "Admin").on_hover_text(crate::elevated::ASKS_HOVER);
            }
            if let Some(note) = crate::startup::known_note(e) {
                widgets::tag(ui, t, "Note").on_hover_text(note);
            }
        }
        _ => {
            let blocked: Option<&str> = if e.keeps_on().is_some() {
                protected_hover.as_deref()
            } else if busy {
                Some("Another action is running")
            } else {
                None
            };
            let label = if e.enabled { "Disable" } else { "Enable" };
            let r = ui.add_enabled(blocked.is_none(), small_button(t, label, t.text));
            let r = match blocked {
                Some(why) => r.on_disabled_hover_text(why),
                None => r.on_hover_text(if e.enabled {
                    "Stop this app from starting with Windows (asks for confirmation)"
                } else {
                    "Let this app start with Windows again (asks for confirmation)"
                }),
            };
            clicked = r.clicked();
        }
    });
    clicked
}

// ---------------------------------------------------------------------------
// Pure formatting helpers
// ---------------------------------------------------------------------------

struct Tile {
    caption: &'static str,
    value: String,
    sub: String,
}

fn tile(caption: &'static str, value: impl Into<String>, sub: impl Into<String>) -> Tile {
    Tile { caption, value: value.into(), sub: sub.into() }
}

fn unavailable_tile(caption: &'static str) -> Tile {
    tile(caption, DASH, "unavailable")
}

/// The six stat tiles; `None` metrics show "n/a" + "unavailable" (distinct from 0).
fn resource_tiles(s: Option<&ResourceSample>, running: bool) -> Vec<Tile> {
    const CAPTIONS: [&str; 6] =
        ["CPU", "MEMORY", "AVAILABLE MEMORY", "BUSIEST DRIVE", "DISK READ / WRITE", "NETWORK DOWN / UP"];
    let Some(s) = s else {
        let sub = if running { "Waiting for first sample…" } else { "Paused" };
        return CAPTIONS.iter().map(|c| tile(c, DASH, sub)).collect();
    };
    let ram_ok = s.ram_total_bytes > 0;
    vec![
        match s.cpu_pct {
            Some(v) => tile(CAPTIONS[0], fmt_pct(v), "Processor busy time"),
            None => unavailable_tile(CAPTIONS[0]),
        },
        if ram_ok {
            tile(
                CAPTIONS[1],
                fmt_used_total(s.ram_total_bytes.saturating_sub(s.ram_avail_bytes), s.ram_total_bytes),
                format!("{} in use", fmt_pct(s.ram_pct)),
            )
        } else {
            unavailable_tile(CAPTIONS[1])
        },
        if ram_ok {
            tile(CAPTIONS[2], fmt_gb1(s.ram_avail_bytes), "Free for apps and games")
        } else {
            unavailable_tile(CAPTIONS[2])
        },
        match s.disk_active_pct {
            Some(v) => tile(CAPTIONS[3], fmt_pct(v), ""),
            None => unavailable_tile(CAPTIONS[3]),
        },
        if s.disk_read_bps.is_none() && s.disk_write_bps.is_none() {
            unavailable_tile(CAPTIONS[4])
        } else {
            tile(CAPTIONS[4], fmt_disk_pair(s.disk_read_bps, s.disk_write_bps), "read / write")
        },
        if s.net_rx_bps.is_none() && s.net_tx_bps.is_none() {
            unavailable_tile(CAPTIONS[5])
        } else {
            tile(CAPTIONS[5], fmt_net_pair(s.net_rx_bps, s.net_tx_bps), "download / upload")
        },
    ]
}

fn or_unavailable(v: Option<&str>) -> &str {
    v.filter(|s| !s.trim().is_empty()).unwrap_or(UNAVAILABLE)
}

const GIB: f64 = (1u64 << 30) as f64;

fn fmt_pct(v: f32) -> String {
    format!("{:.0}%", v.clamp(0.0, 100.0))
}

/// Binary GB with one decimal (live memory figures).
fn fmt_gb1(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / GIB)
}

fn fmt_used_total(used: u64, total: u64) -> String {
    format!("{:.1} / {:.1} GB", used as f64 / GIB, total as f64 / GIB)
}

/// Disk capacity in decimal units (as printed on the drive).
fn fmt_disk_size(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1e12 {
        let tb = b / 1e12;
        if (tb - tb.round()).abs() < 0.05 {
            format!("{} TB", tb.round() as u64)
        } else {
            format!("{tb:.1} TB")
        }
    } else {
        format!("{:.0} GB", b / 1e9)
    }
}

fn num(v: f64) -> String {
    if v >= 100.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.1}")
    }
}

fn to_mbps(bytes_per_s: f64) -> f64 {
    bytes_per_s * 8.0 / 1e6
}

/// "1.2 / 0.4 MB/s"; a missing side shows "n/a".
fn fmt_disk_pair(read: Option<f64>, write: Option<f64>) -> String {
    let f = |v: Option<f64>| v.map(|b| num(b.max(0.0) / 1e6)).unwrap_or_else(|| DASH.into());
    format!("{} / {} MB/s", f(read), f(write))
}

/// Network rates in a shared unit: Mbps from 1 Mbit/s up, KB/s below.
fn fmt_net_pair(rx: Option<f64>, tx: Option<f64>) -> String {
    let max = rx.unwrap_or(0.0).max(tx.unwrap_or(0.0));
    let (unit, conv): (&str, fn(f64) -> f64) =
        if to_mbps(max) >= 1.0 { ("Mbps", to_mbps) } else { ("KB/s", |b| b / 1e3) };
    let f = |v: Option<f64>| v.map(|b| num(conv(b.max(0.0)))).unwrap_or_else(|| DASH.into());
    format!("{} / {} {unit}", f(rx), f(tx))
}

fn cores_text(cores: Option<u32>, threads: Option<u32>) -> Option<String> {
    let c = cores.map(|c| format!("{c} cores")).unwrap_or("cores unavailable".into());
    let th = threads.map(|n| format!("{n} threads")).unwrap_or("threads unavailable".into());
    (cores.is_some() || threads.is_some()).then(|| format!("{c}, {th}"))
}

/// A GPU's detail line: chip and architecture first when Warden knows the
/// exact PCI id (nothing is guessed for others), then VRAM and driver.
fn gpu_detail(chip: Option<crate::knowledge::gpu::Chip>, vram: &str, drv: &str) -> String {
    match chip {
        Some(c) => format!("{} ({}), {vram}, {drv}", c.codename, c.arch.label()),
        None => format!("{vram}, {drv}"),
    }
}

fn driver_text(version: Option<&str>, date: Option<&str>) -> String {
    match (version, date) {
        (Some(v), Some(d)) => format!("driver {v} ({d})"),
        (Some(v), None) => format!("driver {v}"),
        (None, Some(d)) => format!("driver dated {d}"),
        (None, None) => "driver version unavailable".into(),
    }
}

/// Shorten long paths in the middle, keeping the file name visible.
fn truncate_middle(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars || max_chars < 5 {
        return s.to_string();
    }
    let keep = max_chars - 1;
    let head = keep / 3;
    let tail = keep - head;
    let mut out: String = chars[..head].iter().collect();
    out.push('…');
    out.extend(&chars[chars.len() - tail..]);
    out
}

/// A read is running (the page header disables Refresh meanwhile).
impl SystemState {
    pub(super) fn reading(&self) -> bool {
        self.startup.loading
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn motherboard_detail_names_the_chipset_only_when_known() {
        assert_eq!(board_detail(Some("PRO B650M-A WIFI (MS-7D77)")).as_deref(), Some("B650 chipset"));
        assert_eq!(board_detail(Some("Microsoft Corporation Virtual Machine")), None);
        assert_eq!(board_detail(None), None);
    }

    #[test]
    fn gpu_detail_names_the_chip_only_when_the_id_is_known() {
        let chip = crate::knowledge::gpu::lookup(0x1002, 0x7550);
        assert_eq!(gpu_detail(chip, "16 GB VRAM", "driver x"), "Navi 48 (RDNA 4), 16 GB VRAM, driver x");
        assert_eq!(gpu_detail(None, "16 GB VRAM", "driver x"), "16 GB VRAM, driver x");
    }

    #[test]
    fn gb_formatting() {
        assert_eq!(fmt_gb(32 << 30), "32 GB");
        assert_eq!(fmt_gb(17_095_983_104), "15.9 GB");
        assert_eq!(fmt_gb(33_694_314_496), "31.4 GB");
        assert_eq!(fmt_gb1(21_045_000_000), "19.6 GB");
        assert_eq!(fmt_used_total(12 << 30, 32 << 30), "12.0 / 32.0 GB");
    }

    #[test]
    fn disk_size_formatting() {
        assert_eq!(fmt_disk_size(500_107_862_016), "500 GB");
        assert_eq!(fmt_disk_size(256_060_514_304), "256 GB");
        assert_eq!(fmt_disk_size(1_000_204_886_016), "1 TB");
        assert_eq!(fmt_disk_size(2_000_398_934_016), "2 TB");
        assert_eq!(fmt_disk_size(1_500_000_000_000), "1.5 TB");
    }

    #[test]
    fn rate_formatting() {
        assert_eq!(fmt_pct(23.4), "23%");
        assert_eq!(fmt_pct(-1.0), "0%");
        assert_eq!(fmt_disk_pair(Some(1_200_000.0), Some(400_000.0)), "1.2 / 0.4 MB/s");
        assert_eq!(fmt_disk_pair(Some(250_000_000.0), None), "250 / n/a MB/s");
        assert_eq!(fmt_net_pair(Some(1_550_000.0), Some(100_000.0)), "12.4 / 0.8 Mbps");
        assert_eq!(fmt_net_pair(Some(85_000.0), Some(12_000.0)), "85.0 / 12.0 KB/s");
        assert_eq!(fmt_net_pair(Some(0.0), None), "0.0 / n/a KB/s");
        assert_eq!(fmt_net_pair(Some(200_000_000.0), Some(0.0)), "1600 / 0.0 Mbps");
    }

    #[test]
    fn unavailable_text() {
        assert_eq!(or_unavailable(None), "Unavailable");
        assert_eq!(or_unavailable(Some("  ")), "Unavailable");
        assert_eq!(or_unavailable(Some("25H2")), "25H2");
        assert_eq!(cores_text(None, None), None);
        assert_eq!(cores_text(Some(8), Some(16)).as_deref(), Some("8 cores, 16 threads"));
        assert_eq!(cores_text(Some(8), None).as_deref(), Some("8 cores, threads unavailable"));
        assert_eq!(driver_text(Some("1.2"), Some("2026-01-02")), "driver 1.2 (2026-01-02)");
        assert_eq!(driver_text(None, None), "driver version unavailable");
    }

    #[test]
    fn path_truncation() {
        let short = r"C:\Tools\a.exe";
        assert_eq!(truncate_middle(short, 64), short);
        let long = r"C:\Program Files (x86)\Some Very Long Vendor Name\Some Product\bin\x64\launcher-helper.exe";
        let t = truncate_middle(long, 40);
        assert_eq!(t.chars().count(), 40);
        assert!(t.starts_with(r"C:\Program"));
        assert!(t.ends_with("launcher-helper.exe"));
        assert!(t.contains('…'));
        // Multi-byte characters are never split.
        let uni = "ÄÖÜ".repeat(30);
        assert_eq!(truncate_middle(&uni, 10).chars().count(), 10);
    }

    #[test]
    fn tiles_distinguish_unavailable_from_zero() {
        let waiting = resource_tiles(None, true);
        assert_eq!(waiting.len(), 6);
        assert!(waiting.iter().all(|t| t.value == DASH));

        let s = ResourceSample {
            cpu_pct: Some(0.0),
            ram_total_bytes: 0,
            disk_active_pct: None,
            net_rx_bps: Some(0.0),
            ..Default::default()
        };
        let tiles = resource_tiles(Some(&s), true);
        assert_eq!(tiles[0].value, "0%");
        assert_eq!(tiles[1].sub, "unavailable");
        assert_eq!(tiles[2].sub, "unavailable");
        assert_eq!(tiles[3].value, DASH);
        assert_eq!(tiles[3].sub, "unavailable");
        assert_eq!(tiles[4].sub, "unavailable");
        assert_eq!(tiles[5].value, "0.0 / n/a KB/s");
    }
}

fn driver_tone(s: DriverStatus) -> Tone {
    match s {
        DriverStatus::CriticalAttention => Tone::Danger,
        DriverStatus::WorthReviewing => Tone::Warning,
        DriverStatus::NoActionNeeded => Tone::Success,
        DriverStatus::Unknown => Tone::Muted,
    }
}

fn driver_badge(ui: &mut Ui, t: &Theme, s: DriverStatus, text: &str) -> egui::Response {
    status_badge(ui, t, text, driver_tone(s))
}

/// The raw read-only driver list (graphics, network, audio, chipset).
fn raw_driver_grid(ui: &mut Ui, t: &Theme, info: &SystemInfo) {
    let mut rows: Vec<(&str, DriverInfo)> = Vec::new();
    for g in &info.gpus {
        rows.push((
            "Graphics",
            DriverInfo {
                device: g.name.clone(),
                version: g.driver_version.clone(),
                date: g.driver_date.clone(),
                provider: None,
            },
        ));
    }
    rows.extend(info.network_adapters.iter().map(|d| ("Network", d.clone())));
    rows.extend(info.other_drivers.iter().map(|d| ("Other", d.clone())));
    if rows.is_empty() {
        widgets::muted(ui, t, "No driver information available.");
        return;
    }
    // Fixed-layout rows (cells clip instead of pushing the table wide);
    // provider, then date, give way on narrow windows.
    let w = table::layout_dropping(
        ui,
        &[
            Col::Fixed(80.0),
            table::flex(2.0, 160.0),
            table::flex(1.0, 110.0),
            Col::Fixed(96.0),
            table::flex(1.0, 110.0),
        ],
        &[4, 3],
    );
    ui.spacing_mut().item_spacing.y = 3.0;
    table::header(ui, t, &w, &["Type", "Device", "Version", "Date", "Provider"]);
    for (kind, d) in &rows {
        row_rule(ui, t);
        table::row(ui, &w, 24.0, |i, ui| match i {
            0 => {
                widgets::note(ui, t, *kind);
            }
            1 => cell_text(ui, t, Some(&d.device)),
            2 => cell_text(ui, t, d.version.as_deref()),
            3 => cell_text(ui, t, d.date.as_deref()),
            _ => cell_text(ui, t, d.provider.as_deref()),
        });
    }
}

/// [`opt_cell`] for a table cell: one selectable line, cut with an ellipsis,
/// the full text on hover.
fn cell_text(ui: &mut Ui, t: &Theme, v: Option<&str>) {
    match v.filter(|s| !s.trim().is_empty()) {
        Some(s) => {
            // egui shows the full value on hover by itself when it is cut.
            ui.add(egui::Label::new(RichText::new(s).color(t.text)).selectable(true).truncate());
        }
        None => unavailable(ui, t),
    }
}

#[cfg(test)]
mod v05_tests {
    use super::*;
    use crate::startup::StartupLocation;

    fn entry(name: &str, path: Option<&str>, command: &str) -> StartupEntry {
        StartupEntry {
            id: format!("x|{name}"),
            name: name.into(),
            command: command.into(),
            exe_path: path.map(String::from),
            location: StartupLocation::RunUser,
            enabled: true,
            exe_exists: Some(true),
            protected: None,
            uncertain: None,
            needs_admin: false,
        }
    }

    #[test]
    fn startup_search_covers_name_path_and_command() {
        let e = entry(
            "Discord",
            Some(r"C:\Users\x\AppData\Local\Discord\Update.exe"),
            "Update.exe --processStart Discord.exe",
        );
        assert!(startup_matches(&e, ""));
        assert!(startup_matches(&e, "  disc "));
        assert!(startup_matches(&e, "appdata\\local"));
        assert!(startup_matches(&e, "--processstart"));
        assert!(!startup_matches(&e, "steam"));
    }

    #[test]
    fn startup_columns_fit_and_path_never_collapses() {
        let w = startup_widths(1100.0, 8.0);
        let total = w.name + w.path + w.location + w.status + w.notes + w.action;
        assert!(total + 5.0 * 8.0 <= 1100.01, "columns and gaps fit: {total}");
        assert!(startup_widths(300.0, 8.0).path >= 120.0);
        assert!(startup_widths(1600.0, 8.0).path > startup_widths(1100.0, 8.0).path, "extra width goes to the path");
    }
}

#[cfg(test)]
mod platform_tests {
    use super::*;
    use crate::platform::Platform;
    use crate::probe::{cpu, power::CpuPower, storage::Volume};

    fn intel(platform: Platform) -> Intel {
        Intel {
            facts: Default::default(),
            inventory: SystemInfo::default(),
            platform,
            drivers: Default::default(),
            firmware: None,
            secure_boot: Ok(None),
            new_findings: Vec::new(),
            hardware: Default::default(),
            read_at: std::time::Instant::now(),
        }
    }

    fn text(rows: &[(&str, Vec<Entry>)], label: &str) -> String {
        let (_, e) = rows.iter().find(|(l, _)| *l == label).unwrap();
        e.iter().map(|e| format!("{:?} {:?}", e.main, e.detail)).collect::<Vec<_>>().join(" | ")
    }

    #[test]
    fn rows_describe_the_readings_and_failures() {
        let p = Platform {
            topology: cpu::parse(&cpu::fixtures::dual_ccd(96, 32)),
            power: Ok(CpuPower {
                max_state: Some(100),
                min_state: Some(0),
                boost_mode: Some(2),
                epp: Some(10),
                aspm: Some(0),
                boost_default: Some(2),
                epp_default: Some(25),
                ..Default::default()
            }),
            microcode: Err("Update Revision: not found".into()),
            trim: Ok(true),
            volumes: vec![Volume {
                letter: "C:".into(),
                total_bytes: 100 << 30,
                free_bytes: 40 << 30,
                system: true,
                disk: None,
            }],
            pcie: Ok(vec![]),
            monitors: vec![],
            write_caches: vec![],
            events: Ok(vec![]),
            net: Ok(vec![]),
            pagefile: Err("not read".into()),
            winhealth: None,
            gaming: None,
        };
        let rows = platform_rows(&intel(p));
        assert!(text(&rows, "Processor layout").contains("16 cores, 32 threads"));
        assert!(text(&rows, "Processor layout").contains("96 MB + 32 MB"));
        assert!(text(&rows, "Microcode").contains("Couldn't read"));
        assert!(text(&rows, "Power plan").contains("Maximum 100%, minimum 0%, boost aggressive"));
        assert!(text(&rows, "Drives").contains("Some(\"TRIM\") Some(\"On (Windows"));
        assert!(text(&rows, "Free space").contains("C: (Windows)"));
        assert!(text(&rows, "Free space").contains("40%"));
    }
}
