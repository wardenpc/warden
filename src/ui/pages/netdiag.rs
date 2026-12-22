//! Network diagnostics sections (traceroute, bufferbloat, adapters), rendered
//! on Network > Connection diagnostics and Adapter configuration.
//!
//! Every diagnostic runs on its own background thread and reports through an
//! `Arc<Mutex<..>>` progress struct; the UI only takes short snapshots per frame.
//! None of these hold the global one-action busy lock while running.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align, Color32, Layout, Margin, RichText, Sense, Ui};

use super::super::switch::{pill_switch, PillSwitch};
use super::super::table::{self, Col};
use super::super::theme::{semibold, tokens, Theme};
use super::super::widgets::{
    self, card, card_title, chip, header_row, line_graph, primary_button, secondary_button, status_badge, tone_color,
    LineGraph, Series, Tone,
};
use super::super::{fmt_ms, After, GenericConfirm, WardenApp};
use super::display::{kv_sheet, list_block, list_header, list_header_with, Kv};
use super::export::{self, ExportSlot};
use crate::net_adapters::{self, AdapterInfo};
use crate::util::{lock, mmss};

/// Under the Adapters list. Accurate about what Warden can change (0.8.1 hunt D1).
pub(super) const ADAPTERS_NOTE: &str = "This page only reads. The adapter switches on Optimize > Tweaks (RSS, \
     Energy-Efficient Ethernet, interrupt moderation) change those driver settings, only when you turn them on, \
     with a backup that Revert restores. Warden never installs or updates drivers and never disables an adapter.";

/// Page subtitle of Network > Adapters.
pub(super) const ADAPTERS_SUBTITLE: &str = "Network adapters and their driver settings. This page only reads.";
use crate::net_bloat::{self, BloatConfig, BloatHandle, BloatPhase, BloatProgress, PhaseResult};
use crate::net_busy::{self, PreCheck};
use crate::net_check::{self, CheckHandle, CheckProgress, Ipv6State, Pointer};
use crate::net_trace::{self, TraceHandle, TraceProgress};
use crate::netreport::{self, BloatInput, PingInput, ReportInput, Source};

const TRACE_PRESETS: [(&str, &str); 3] = [("Cloudflare", "1.1.1.1"), ("Google", "8.8.8.8"), ("Quad9", "9.9.9.9")];
const DEFAULT_TRACE_TARGET: &str = "1.1.1.1";
const DEFAULT_MAX_HOPS: u8 = 30;
const PROBES_PER_HOP: usize = 3;

const DOWN_CAPS: [Option<u32>; 4] = [Some(25), Some(100), Some(250), None];
const UP_CAPS: [Option<u32>; 4] = [Some(5), Some(20), Some(50), None];
const DEFAULT_PHASE_SECS: u32 = 8;
const DEFAULT_DOWN_CAP: Option<u32> = Some(100);
const DEFAULT_UP_CAP: Option<u32> = Some(20);
/// The bufferbloat prober sends one echo every 200 ms.
const BLOAT_SAMPLES_PER_SEC: usize = 5;
const PHASES: [BloatPhase; 4] = [BloatPhase::Idle, BloatPhase::Download, BloatPhase::Upload, BloatPhase::Both];

/// How long app shutdown waits for a cancelled bufferbloat test to stop its curl children.
const SHUTDOWN_WAIT: Duration = Duration::from_millis(2500);

/// The test a busy pre-check is in front of.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreFor {
    Conn,
    Bloat,
}

/// Adapter inventory slot filled by a background thread.
#[derive(Default)]
struct AdapterSlot {
    loading: bool,
    result: Option<Result<Vec<AdapterInfo>, String>>,
}

/// Everything the network diagnostics own (lives on `WardenApp::diag`).
pub(in crate::ui) struct NetDiagState {
    // Connection check (0.8)
    conn_secs: u32,
    conn_public: String,
    conn: Arc<Mutex<CheckProgress>>,
    conn_handle: Option<CheckHandle>,

    // Busy pre-check (0.9): runs before the connection check or the bufferbloat test.
    pre: Arc<Mutex<PreCheck>>,
    /// The test the pre-check is in front of (None: no pre-check pending).
    pre_for: Option<PreFor>,
    pre_cancel: Arc<AtomicBool>,

    // Traceroute
    trace_input: String,
    trace_max_hops: u8,
    trace: Arc<Mutex<TraceProgress>>,
    trace_handle: Option<TraceHandle>,

    // Bufferbloat
    bloat_secs: u32,
    bloat_down: Option<u32>,
    bloat_up: Option<u32>,
    /// Run the combined (download and upload at once) phase.
    bloat_combined: bool,
    bloat: Arc<Mutex<BloatProgress>>,
    bloat_handle: Option<BloatHandle>,
    /// Configuration shown in the consent modal; started once it is accepted.
    bloat_pending: Option<BloatConfig>,
    /// Configuration of the current / last run.
    bloat_cfg: Option<BloatConfig>,

    // Adapters
    adapters: Arc<Mutex<AdapterSlot>>,
    adapters_requested: bool,

    // Stability report
    report: ReportUi,
}

/// Last generated stability report and its Markdown export.
#[derive(Default)]
struct ReportUi {
    markdown: Option<String>,
    /// The generated report as History would keep it (saved only on request).
    snapshot: Option<crate::net_history::SavedReport>,
    /// The current report was kept in History.
    kept: bool,
    /// Generate was pressed; waiting for the adapters to be read.
    pending: bool,
    /// Local time of generation, for display ("2026-12-12 14:03").
    generated_at: String,
    /// Same time, safe for a file name ("2026-12-12 1403").
    file_stamp: String,
    export: Arc<Mutex<ExportSlot>>,
}

impl ReportUi {
    /// The exported text: like the copy kept in History, it names no local addresses.
    fn export_text(&self) -> Option<String> {
        self.markdown.as_deref().map(crate::net_history::mask_local_addresses)
    }
}

impl Default for NetDiagState {
    fn default() -> Self {
        NetDiagState {
            conn_secs: net_check::DEFAULT_SECS,
            conn_public: net_check::DEFAULT_PUBLIC.to_string(),
            conn: Arc::new(Mutex::new(CheckProgress::default())),
            conn_handle: None,
            pre: Arc::new(Mutex::new(PreCheck::default())),
            pre_for: None,
            pre_cancel: Arc::new(AtomicBool::new(false)),
            trace_input: DEFAULT_TRACE_TARGET.to_string(),
            trace_max_hops: DEFAULT_MAX_HOPS,
            trace: Arc::new(Mutex::new(TraceProgress::default())),
            trace_handle: None,
            bloat_secs: DEFAULT_PHASE_SECS,
            bloat_down: DEFAULT_DOWN_CAP,
            bloat_up: DEFAULT_UP_CAP,
            bloat_combined: false, // opt-in: it roughly doubles the data a test uses
            bloat: Arc::new(Mutex::new(BloatProgress::default())),
            bloat_handle: None,
            bloat_pending: None,
            bloat_cfg: None,
            adapters: Arc::new(Mutex::new(AdapterSlot::default())),
            adapters_requested: false,
            report: ReportUi::default(),
        }
    }
}

impl NetDiagState {
    fn bloat_config(&self) -> BloatConfig {
        BloatConfig {
            phase_secs: self.bloat_secs.clamp(5, 15),
            down_limit_mbps: self.bloat_down,
            up_limit_mbps: self.bloat_up,
            combined: self.bloat_combined,
            ..Default::default()
        }
    }
}

impl WardenApp {
    /// Network > Connection diagnostics.
    pub(in crate::ui) fn connection_section(&mut self, ui: &mut Ui) {
        // Each card names itself: no overline repeating its title.
        self.pre_poll();
        self.conn_card(ui);
        self.trace_card(ui);
        self.bloat_card(ui);
    }

    /// Network > Adapter configuration (first part).
    pub(in crate::ui) fn adapters_section(&mut self, ui: &mut Ui) {
        self.adapters_cards(ui);
    }

    /// Navigated to Adapters: load adapter info once; `force` (Refresh) reloads it.
    pub(in crate::ui) fn netdiag_enter(&mut self, force: bool) {
        if crate::ui::READS_OFF {
            return;
        }
        if force || !self.diag.adapters_requested {
            self.diag.adapters_requested = true;
            self.refresh_adapters();
        }
    }

    /// Left Connection diagnostics: a pre-check still pending is dropped, so
    /// its test doesn't start by itself on the way back.
    pub(in crate::ui) fn netdiag_leave(&mut self) {
        self.diag.pre_cancel.store(true, Ordering::SeqCst);
        self.diag.pre_for = None;
    }

    /// App is closing: cancel traceroute / bufferbloat (the bufferbloat worker kills
    /// its curl children; wait briefly so none outlive the app).
    pub(in crate::ui) fn netdiag_shutdown(&mut self) {
        self.diag.pre_cancel.store(true, Ordering::SeqCst);
        if let Some(h) = self.diag.conn_handle.take() {
            h.cancel();
        }
        if let Some(h) = self.diag.trace_handle.take() {
            h.cancel();
        }
        if let Some(h) = self.diag.bloat_handle.take() {
            h.cancel();
            let deadline = Instant::now() + SHUTDOWN_WAIT;
            while lock(&self.diag.bloat).running && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
    }

    // -----------------------------------------------------------------------
    // Traceroute
    // -----------------------------------------------------------------------

    // -----------------------------------------------------------------------
    // Connection check (0.8)
    // -----------------------------------------------------------------------

    fn start_conn(&mut self) {
        if self.diag.conn_public.trim().is_empty() {
            self.toast(false, "Enter a hostname or IP address for the public endpoint");
            return;
        }
        if lock(&self.diag.conn).running {
            return;
        }
        self.pre_begin(PreFor::Conn);
    }

    /// After the pre-check (or "Run anyway"): the connection check itself.
    fn start_conn_now(&mut self, pre: Option<PreCheck>) {
        let public = self.diag.conn_public.trim().to_string();
        if public.is_empty() || lock(&self.diag.conn).running {
            return;
        }
        if let Some(old) = self.diag.conn_handle.take() {
            old.cancel();
        }
        let ctx = self.ctx.clone();
        let h = net_check::start(self.diag.conn_secs, &public, pre, Arc::clone(&self.diag.conn), move || {
            ctx.request_repaint()
        });
        self.diag.conn_handle = Some(h);
    }

    // -----------------------------------------------------------------------
    // Busy pre-check (0.9)
    // -----------------------------------------------------------------------

    /// Sample this PC's traffic for a few seconds before `test` starts.
    fn pre_begin(&mut self, test: PreFor) {
        if self.diag.pre_for.is_some() {
            return;
        }
        self.diag.pre_cancel.store(true, Ordering::SeqCst);
        let cancel = Arc::new(AtomicBool::new(false));
        self.diag.pre_cancel = Arc::clone(&cancel);
        self.diag.pre_for = Some(test);
        let ctx = self.ctx.clone();
        net_busy::start_precheck(Arc::clone(&self.diag.pre), cancel, move || ctx.request_repaint());
    }

    /// Each frame: a quiet pre-check starts its test; a busy one waits for the user.
    fn pre_poll(&mut self) {
        let Some(test) = self.diag.pre_for else { return };
        let p = lock(&self.diag.pre).clone();
        if !p.finished {
            return;
        }
        if p.cancelled || p.stale() {
            self.diag.pre_for = None;
        } else if !p.busy() {
            self.pre_proceed(test, p);
        }
    }

    fn pre_proceed(&mut self, test: PreFor, p: PreCheck) {
        self.diag.pre_for = None;
        match test {
            PreFor::Conn => self.start_conn_now(Some(p)),
            PreFor::Bloat => self.open_bloat_confirm(p.busy()),
        }
    }

    /// The pre-check in front of `test`, inside its card: a timer while it
    /// runs, then (only when busy) the warning with Run anyway / Cancel.
    fn pre_ui(&mut self, ui: &mut Ui, test: PreFor) {
        if self.diag.pre_for != Some(test) {
            return;
        }
        let t = self.theme;
        let p = lock(&self.diag.pre).clone();
        let (mut go, mut stop) = (false, false);
        if !p.finished {
            ui.horizontal_wrapped(|ui| {
                widgets::muted(
                    ui,
                    &t,
                    format!(
                        "Checking whether this PC is downloading or uploading… {:.0} of {} s",
                        p.elapsed_s.floor(),
                        net_busy::PRECHECK_SECS
                    ),
                );
                if ui.add(secondary_button(&t, "Cancel")).clicked() {
                    stop = true;
                }
            });
        } else if p.busy() {
            let r = p.rate.unwrap_or_default();
            widgets::callout_with(ui, &t, Tone::Warning, Some("Your connection is busy"), |ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!(
                            "This PC is downloading about {} and uploading about {} right now. A test run now \
                             mostly measures that traffic, not your connection.",
                            net_busy::fmt_mbps(r.down_mbps),
                            net_busy::fmt_mbps(r.up_mbps)
                        ))
                        .color(t.text),
                    )
                    .wrap(),
                );
                if !p.hints.is_empty() {
                    ui.label(RichText::new("Likely sources").color(t.text_muted));
                    for h in &p.hints {
                        widgets::bullet(ui, &t, &h.text(), t.warning);
                    }
                }
                widgets::muted(ui, &t, net_busy::ALSO_CHECK);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(secondary_button(&t, "Run anyway")).clicked() {
                        go = true;
                    }
                    if ui.add(secondary_button(&t, "Cancel")).clicked() {
                        stop = true;
                    }
                });
            });
        }
        if stop {
            self.diag.pre_cancel.store(true, Ordering::SeqCst);
            self.diag.pre_for = None;
        } else if go {
            self.pre_proceed(test, p);
        }
    }

    fn conn_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let p = lock(&self.diag.conn).clone();
        let running = p.running;
        let mut start = false;
        let mut cancel = false;
        let reading = (p.finished && p.error.is_none() && !p.public_samples.is_empty()).then(|| p.reading());
        let pre_active = self.diag.pre_for.is_some();
        let bloat_running = lock(&self.diag.bloat).running;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Connection check");
                    if let Some(r) = &reading {
                        let (label, tone) = match r.pointer {
                            // The badge doesn't name a place the headline isn't sure of.
                            _ if r.maybe_traffic => ("Unsteady", Tone::Warning),
                            Pointer::Steady => ("Looks healthy", Tone::Success),
                            Pointer::HomeNetwork => ("Home network", Tone::Warning),
                            Pointer::Busy => ("Busy connection", Tone::Warning),
                            Pointer::Isp => ("ISP", Tone::Warning),
                            Pointer::Route => ("Route", Tone::Warning),
                            Pointer::BeyondRouter => ("Beyond your router", Tone::Warning),
                            Pointer::Unclassified => ("Unsteady", Tone::Warning),
                            Pointer::RouterSilent => ("Router silent", Tone::Muted),
                            Pointer::NoRouter => ("No router found", Tone::Muted),
                            Pointer::NoReplies => ("No replies", Tone::Warning),
                            Pointer::TooShort => ("Too short", Tone::Muted),
                        };
                        status_badge(ui, &t, label, tone);
                    }
                },
                |ui| {
                    let label = if running {
                        "Running…"
                    } else if p.finished {
                        "Run again"
                    } else {
                        "Run"
                    };
                    let r = ui
                        .add_enabled(!running && !pre_active && !bloat_running, primary_button(&t, label))
                        .on_disabled_hover_text(if running {
                            "The check is running"
                        } else if bloat_running {
                            "Wait for the bufferbloat test: it fills the connection, which would disturb this check"
                        } else {
                            "Another test is starting"
                        });
                    if r.clicked() {
                        start = true;
                    }
                    if running && ui.add(secondary_button(&t, "Stop")).clicked() {
                        cancel = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Lag spikes? Start here. Press Run and wait for the result: it shows whether the trouble is in your \
                 home network, at your provider or further away. It changes nothing and doesn't measure game servers.",
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Length").color(t.text_muted));
                for secs in net_check::DURATIONS {
                    let text = if secs < 60 { format!("{secs} s") } else { format!("{} min", secs / 60) };
                    if ui.add_enabled(!running, chip(&t, &text, self.diag.conn_secs == secs)).clicked() {
                        self.diag.conn_secs = secs;
                    }
                }
                ui.add_space(6.0);
                ui.label(RichText::new("Public endpoint").color(t.text_muted));
                ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut self.diag.conn_public)
                        .hint_text("Host or IP")
                        .desired_width(140.0)
                        .margin(Margin::symmetric(8, 6)),
                );
            });

            self.pre_ui(ui, PreFor::Conn);
            if running {
                progress_strip(ui, &t);
                let elapsed = p.elapsed_s().floor() as u32;
                let route = if !p.route_done {
                    " · finding the route".to_string()
                } else if p.isp_hop.is_some() {
                    String::new()
                } else {
                    format!(" · {} not found", p.outside_router())
                };
                widgets::note(ui, &t, format!("{} of {}{route}", mmss(elapsed), mmss(p.secs)));
            }
            if let Some(e) = &p.error {
                // The interrupted error says what to do itself.
                let hint = if e == net_check::INTERRUPTED { "" } else { "Check the endpoint name, then run again." };
                widgets::error_line(ui, &t, e, hint);
            }
            if !p.public_samples.is_empty() {
                let row = |ui: &mut Ui, name: String, s: &net_check::TargetStats| {
                    let v = fmt_ms;
                    widgets::labelled_line(
                        ui,
                        &t,
                        &name,
                        &format!(
                            "typical {}, 95th percentile {}, jitter {}, spikes {}, no reply: {}",
                            v(s.median_ms),
                            v(s.p95_ms),
                            v(s.jitter_ms),
                            s.spikes,
                            net_check::loss_text(s)
                        ),
                    );
                };
                match (&p.router, p.router_stats()) {
                    (Some(ip), Some(s)) => {
                        let who = if p.home_router == Some(true) { "Router" } else { "First hop" };
                        row(ui, format!("{who} {ip}"), &s)
                    }
                    _ => {
                        widgets::muted(
                            ui,
                            &t,
                            "No router on the route to the endpoint: only the whole path is measured.",
                        );
                    }
                }
                if let (Some(label), Some(s)) = (p.isp_label_on_screen(), p.isp_stats()) {
                    if s.sent > 0 {
                        row(ui, format!("{} ({label})", crate::util::capitalise(p.outside_router())), &s);
                    }
                }
                let name = match &p.public_ip {
                    Some(ip) if ip != &p.public => format!("{} ({ip})", p.public),
                    _ => p.public.clone(),
                };
                row(ui, name, &p.public_stats());
                if let Some(tr) = p.traffic_summary() {
                    widgets::labelled_line(ui, &t, "This PC's traffic", &tr.text());
                }
                if let Some(line) = p.ipv6_line().filter(|_| p.ipv6 != Ipv6State::NotChecked) {
                    widgets::muted(ui, &t, line);
                }
            }
            if p.pre.as_ref().is_some_and(|x| x.busy()) {
                widgets::muted(ui, &t, "Started with Run anyway while the connection was busy.");
            }
            if let Some(r) = &reading {
                ui.add_space(4.0);
                ui.label(RichText::new(&r.headline).font(semibold(14.0)).color(t.text));
                for x in r.points.iter().chain(&r.next) {
                    widgets::bullet(ui, &t, x, t.text_muted);
                }
                if p.cancelled {
                    widgets::muted(ui, &t, "Stopped early: judged on the echoes sent so far.");
                }
                widgets::muted(
                    ui,
                    &t,
                    "Warden's heuristics: jitter above 3 ms at the router or 5 ms beyond it (spikes left out), two \
                     or more spikes, or a no-reply rate clearly above 1%. Some endpoints and routers limit ping, which can look like loss. \
                     Busy: this PC above 2 Mb/s down or 1 Mb/s up for at least a quarter of the check.",
                );
            }
            if !p.route.is_empty() {
                egui::CollapsingHeader::new(RichText::new("Route (short traceroute)").color(t.text))
                    .id_salt("conn_route")
                    .default_open(false)
                    .show(ui, |ui| {
                        for h in &p.route {
                            let avg = {
                                let ok: Vec<f64> = h.rtts.iter().flatten().copied().collect();
                                (!ok.is_empty()).then(|| ok.iter().sum::<f64>() / ok.len() as f64)
                            };
                            let mut text = match (&h.addr, &h.hostname) {
                                (Some(a), Some(n)) => format!("{a} ({n}), {}", fmt_ms(avg)),
                                (Some(a), None) => format!("{a}, {}", fmt_ms(avg)),
                                _ => "no answer (normal: many routers ignore ping)".to_string(),
                            };
                            if p.isp_hop.as_ref().is_some_and(|(ttl, _)| *ttl == h.ttl) {
                                text.push_str(&format!(" · {}", p.outside_router()));
                            } else if h.ttl == 1 && h.addr.is_some() && h.addr == p.router {
                                text.push_str(" · your router");
                            } else if h.reached {
                                text.push_str(" · the endpoint");
                            }
                            widgets::labelled_line(ui, &t, &format!("{}", h.ttl), &text);
                        }
                        if let Some(e) = &p.route_error {
                            widgets::muted(ui, &t, e);
                        }
                    });
            }
            egui::CollapsingHeader::new(RichText::new("Where latency comes from").color(t.text))
                .id_salt("conn_layers")
                .default_open(false)
                .show(ui, |ui| {
                    widgets::note(
                        ui,
                        &t,
                        "The check pings your router and a public endpoint at the same time (ICMP echo, one each every \
                         0.5 s), and your ISP's first router once a second, found with a short traceroute. It also \
                         checks IPv6 and this PC's own traffic.",
                    );
                    for (name, what, test) in net_check::LAYERS {
                        widgets::labelled_line(ui, &t, name, &format!("{what} {test}"));
                    }
                });
            egui::CollapsingHeader::new(RichText::new("Testing a change (before and after)").color(t.text))
                .id_salt("conn_procedure")
                .default_open(false)
                .show(ui, |ui| {
                    for (i, step) in net_check::PROCEDURE.iter().enumerate() {
                        widgets::labelled_line(ui, &t, &format!("{}.", i + 1), step);
                    }
                });
        });

        if cancel {
            if let Some(h) = &self.diag.conn_handle {
                h.cancel();
            }
        }
        if start {
            self.start_conn();
        }
    }

    fn start_trace(&mut self, target: String) {
        let target = target.trim().to_string();
        if target.is_empty() {
            self.toast(false, "Enter a hostname or IP address to trace");
            return;
        }
        if lock(&self.diag.trace).running {
            return;
        }
        if let Some(old) = self.diag.trace_handle.take() {
            old.cancel();
        }
        self.diag.trace_input = target.clone();
        let ctx = self.ctx.clone();
        let hops = self.diag.trace_max_hops.clamp(1, 30);
        let h = net_trace::start_trace(&target, hops, Arc::clone(&self.diag.trace), move || ctx.request_repaint());
        self.diag.trace_handle = Some(h);
    }

    fn trace_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let p = lock(&self.diag.trace).clone();
        let running = p.running;
        let mut start: Option<String> = None;
        let mut cancel = false;

        let summary = trace_summary(&p);
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Traceroute");
                    // Outcome of the last run, inline with the title.
                    if let Some(s) = &summary {
                        let tone = if p.cancelled {
                            Tone::Muted
                        } else if p.hops.iter().any(|h| h.reached) {
                            Tone::Success
                        } else {
                            Tone::Warning
                        };
                        status_badge(ui, &t, s, tone);
                    }
                },
                |ui| {
                    let label = if running {
                        "Running…"
                    } else if p.finished {
                        "Run again"
                    } else {
                        "Run"
                    };
                    if ui.add_enabled(!running, primary_button(&t, label)).clicked() {
                        start = Some(self.diag.trace_input.clone());
                    }
                    if running && ui.add(secondary_button(&t, "Cancel")).clicked() {
                        cancel = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Uses standard ICMP echo with increasing TTL. Some routers don't answer ICMP, so '*' rows are normal and are not packet loss.",
            );

            ui.horizontal_wrapped(|ui| {
                let edit = ui.add_enabled(
                    !running,
                    egui::TextEdit::singleline(&mut self.diag.trace_input)
                        .hint_text("Host or IP")
                        .desired_width(200.0)
                        .margin(Margin::symmetric(8, 6)),
                );
                if edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !running {
                    start = Some(self.diag.trace_input.clone());
                }
                ui.add_space(6.0);
                for (name, ip) in TRACE_PRESETS {
                    let selected = self.diag.trace_input.trim() == ip;
                    if ui.add_enabled(!running, chip(&t, &format!("{name} {ip}"), selected)).clicked() {
                        self.diag.trace_input = ip.to_string();
                    }
                }
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new("Max hops").color(t.text_muted)).extend());
                ui.add_enabled(!running, egui::DragValue::new(&mut self.diag.trace_max_hops).range(1..=30));
            });

            if running {
                progress_strip(ui, &t);
                let text = if p.resolved.is_none() {
                    format!("Resolving {}…", p.target)
                } else {
                    format!("Hop {}…", p.hops.last().map(|h| h.ttl).unwrap_or(1))
                };
                widgets::note(ui, &t, text);
            }
            if let Some(e) = &p.error {
                widgets::error_line(ui, &t, e, "Check the host name or IP, then run again.");
            }

            if summary.is_some() {
                if let Some(ip) = &p.resolved {
                    widgets::muted(ui, &t, format!("Target {} ({ip})", p.target));
                }
            }
            if !p.hops.is_empty() {
                trace_table(ui, &t, &p);
            }
        });

        if cancel {
            if let Some(h) = &self.diag.trace_handle {
                h.cancel();
            }
        }
        if let Some(target) = start {
            self.start_trace(target);
        }
    }

    // -----------------------------------------------------------------------
    // Bufferbloat
    // -----------------------------------------------------------------------

    /// `started_busy`: the pre-check found this PC downloading or uploading.
    fn open_bloat_confirm(&mut self, started_busy: bool) {
        if lock(&self.diag.bloat).running {
            return;
        }
        let cfg = BloatConfig { started_busy, ..self.diag.bloat_config() };
        let (down, up) = net_bloat::max_data_bytes(&cfg);
        let secs = cfg.phase_secs;
        let lines = vec![
            format!(
                "Measures ping to {} for {secs} s idle, then {secs} s while downloading, then {secs} s while uploading{} (about {} s in total)",
                cfg.ping_target,
                if cfg.combined { format!(", then {secs} s while doing both at once") } else { String::new() },
                secs * net_bloat::phase_count(&cfg)
            ),
            "Load is generated with Windows' built-in curl.exe against speed.cloudflare.com".to_string(),
            format!("Download cap: {}, upload cap: {}", cap_label(cfg.down_limit_mbps), cap_label(cfg.up_limit_mbps)),
            format!(
                "Uses at most about {} MB of data ({} MB download + {} MB upload), which counts towards metered plans",
                fmt_mb(down + up),
                fmt_mb(down),
                fmt_mb(up)
            ),
        ];
        self.diag.bloat_pending = Some(cfg);
        self.confirm_generic(GenericConfirm {
            title: "Run bufferbloat test".into(),
            lines,
            note: Some(
                "Nothing on your PC or router is changed. Pause downloads, streams and games on this network for accurate results. You can cancel at any time."
                    .into(),
            ),
            confirm_label: "Run test".into(),
            danger: false,
            busy_label: "Starting bufferbloat test".into(),
            after: After { then: Some(bloat_start_confirmed), ..Default::default() },
            // Consent only: the test itself runs outside the one-action busy lock.
            action: Box::new(|| (true, "Bufferbloat test started".to_string())),
        });
    }

    fn bloat_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        // Test builds only (WARDEN_DEV_DEMO=bloat): a finished sample run, so the
        // results can be checked on screen without loading a real line.
        #[cfg(feature = "test-instance")]
        if super::super::devtools::demo("bloat") && self.diag.bloat_handle.is_none() {
            let mut b = lock(&self.diag.bloat);
            if !b.finished {
                *b = demo_bloat();
            }
        }
        let p = lock(&self.diag.bloat).clone();
        let running = p.running;
        let busy = self.busy.is_some() || self.diag.pre_for.is_some();
        let conn_running = lock(&self.diag.conn).running;
        let run_cfg = self.diag.bloat_cfg.clone();
        let mut run = false;
        let mut cancel = false;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Bufferbloat test"),
                |ui| {
                    let label = if running {
                        "Running…"
                    } else if p.finished {
                        "Run again"
                    } else {
                        "Run test"
                    };
                    let r = ui
                        .add_enabled(!running && !busy && !conn_running, primary_button(&t, label))
                        .on_disabled_hover_text(if running {
                            "A test is running"
                        } else if conn_running {
                            "Wait for the connection check: this test fills the connection, which would disturb it"
                        } else {
                            "Another action is running"
                        });
                    if r.clicked() {
                        run = true;
                    }
                    if running && ui.add(secondary_button(&t, "Cancel")).clicked() {
                        cancel = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Compares your ping at idle with your ping while the connection is fully loaded. Large increases cause lag spikes in games.",
            );
            self.pre_ui(ui, PreFor::Bloat);

            egui::CollapsingHeader::new(RichText::new("What is bufferbloat and what does this test do?").color(t.text))
                .id_salt("bloat_explanation")
                .default_open(false)
                .show(ui, |ui| {
                    for para in net_bloat::EXPLANATION.split("\n\n") {
                        widgets::note(ui, &t, para.trim());
                    }
                });

            // Settings (locked while a test runs).
            // Settings as labelled rows (locked while a test runs).
            ui.add_enabled_ui(!running, |ui| {
                setting_row(ui, &t, "Phase length", |ui| {
                    ui.add(egui::Slider::new(&mut self.diag.bloat_secs, 5..=15).suffix(" s"));
                });
                setting_row(ui, &t, "Download cap", |ui| {
                    for c in DOWN_CAPS {
                        if ui.add(chip(&t, &cap_label(c), self.diag.bloat_down == c)).clicked() {
                            self.diag.bloat_down = c;
                        }
                    }
                });
                setting_row(ui, &t, "Upload cap", |ui| {
                    for c in UP_CAPS {
                        if ui.add(chip(&t, &cap_label(c), self.diag.bloat_up == c)).clicked() {
                            self.diag.bloat_up = c;
                        }
                    }
                });
                setting_row(ui, &t, "Combined phase", |ui| {
                    let on = self.diag.bloat_combined;
                    let r = pill_switch(ui, &t, PillSwitch::new(on, "Combined phase").enabled(!running))
                        .on_hover_text("A last phase that downloads and uploads at the same time. It uses the same caps and data limits, so turning it off halves the data the test uses.");
                    if r.clicked() {
                        self.diag.bloat_combined = !on;
                    }
                    widgets::note(ui, &t, "Download and upload at once");
                });
            });
            widgets::muted(ui, &t, data_usage_line(&self.diag.bloat_config()));
            if self.diag.bloat_down.is_some() || self.diag.bloat_up.is_some() {
                widgets::note(
                    ui,
                    &t,
                    "A cap below your line speed may not saturate the link, so bufferbloat can be under-reported.",
                );
            }

            let phase_secs = run_cfg.as_ref().map(|c| c.phase_secs).unwrap_or(self.diag.bloat_secs).clamp(5, 15);
            let phases = shown_phases(
                p.both.is_some() || run_cfg.as_ref().map(|c| c.combined).unwrap_or(self.diag.bloat_combined),
            );

            if running {
                phase_indicator(ui, &t, &p, phase_secs, phases);
            }

            if !p.live.is_empty() {
                bloat_graph(ui, &t, &p.live, phase_secs, phases);
            }

            if let Some(e) = &p.error {
                widgets::error_line(ui, &t, e, "Check your connection, then run the test again.");
            }

            // The grade is the headline, so it leads; the per-phase table backs it up.
            if p.finished && !running {
                ui.add_space(4.0);
                grade_block(ui, &t, &p);
            }

            if p.idle.is_some() || p.download.is_some() || p.upload.is_some() {
                ui.add_space(2.0);
                bloat_results(ui, &t, &p, phases);
            }

            for n in &p.notes {
                widgets::bullet(ui, &t, n, t.warning);
            }

            widgets::note(
                ui,
                &t,
                "DNS settings do not affect bufferbloat. Router SQM/QoS (e.g. CAKE, fq_codel) is the usual fix.",
            );
        });

        if cancel {
            if let Some(h) = &self.diag.bloat_handle {
                h.cancel();
            }
        }
        if run {
            self.pre_begin(PreFor::Bloat);
        }
    }

    // -----------------------------------------------------------------------
    // Adapters
    // -----------------------------------------------------------------------

    fn refresh_adapters(&mut self) {
        {
            let mut s = lock(&self.diag.adapters);
            if s.loading {
                return;
            }
            s.loading = true;
        }
        if crate::ui::READS_OFF {
            return; // a UI test delivers the result (test_adapters)
        }
        let slot = Arc::clone(&self.diag.adapters);
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new().name("warden-adapters".into()).spawn(move || {
            let r = std::panic::catch_unwind(net_adapters::list)
                .unwrap_or_else(|_| Err("The adapter query failed unexpectedly".into()));
            {
                let mut s = lock(&slot);
                s.result = Some(r);
                s.loading = false;
            }
            ctx.request_repaint();
        });
        if let Err(e) = spawned {
            let mut s = lock(&self.diag.adapters);
            s.loading = false;
            s.result = Some(Err(format!("Could not start the adapter query: {e}")));
        }
    }

    fn adapters_cards(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let (loading, result) = {
            let s = lock(&self.diag.adapters);
            (s.loading, s.result.clone())
        };

        // The page header's Refresh reads them again.
        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Network adapters"),
                |ui| {
                    if loading && result.is_some() {
                        widgets::spinner(ui, &t);
                    }
                },
            );
            widgets::note(ui, &t, ADAPTERS_NOTE);
            match &result {
                None if loading => widgets::loading_line(ui, &t, "Reading network adapters…"),
                Some(Err(e)) => widgets::error_line(ui, &t, e, "Press Refresh above to try again."),
                Some(Ok(list)) if list.is_empty() => {
                    widgets::empty_state(
                        ui,
                        &t,
                        "No network adapters found",
                        "Check that an adapter is enabled in Windows, then press Refresh.",
                    );
                }
                None => {
                    widgets::muted(
                        ui,
                        &t,
                        "Adapter details have not been loaded yet. Press Refresh above to read them.",
                    );
                }
                // One open section: adapters follow each other between hairlines.
                Some(Ok(list)) => {
                    for (i, a) in list.iter().enumerate() {
                        ui.add_space(if i == 0 { 2.0 } else { tokens::SP_S });
                        adapter_block(ui, &t, i, a);
                    }
                }
            }
        });
    }

    // -----------------------------------------------------------------------
    // Stability report (plan 2.F): built from results already on this page.
    // -----------------------------------------------------------------------

    /// Snapshot of this session's measurements. Reads shared state only; starts
    /// nothing and sends nothing.
    fn report_input(&self, generated_at: String) -> ReportInput {
        let stats = self.ping.stats();
        let ping =
            (stats.count > 0).then(|| PingInput { target: self.ping.target(), stats, running: self.ping.running() });

        let view = self.bench_view();
        let dns = if view.running {
            Source::Running
        } else if view.finished && !view.results.is_empty() {
            Source::Done(view.results)
        } else if let Some(e) = view.error {
            Source::Failed(e)
        } else {
            Source::NotRun
        };

        let tr = lock(&self.diag.trace).clone();
        let trace = if tr.running {
            Source::Running
        } else if tr.finished && !tr.hops.is_empty() {
            Source::Done(tr)
        } else if let Some(e) = tr.error.clone().filter(|_| tr.finished) {
            Source::Failed(e)
        } else if tr.finished && tr.cancelled {
            Source::Failed("cancelled before any hop answered".into())
        } else {
            Source::NotRun
        };

        let bp = lock(&self.diag.bloat).clone();
        let has_phase = bp.idle.is_some() || bp.download.is_some() || bp.upload.is_some();
        let bloat = if bp.running {
            Source::Running
        } else if bp.finished && has_phase {
            let ping_target = self.diag.bloat_cfg.as_ref().map(|c| c.ping_target.clone()).unwrap_or_else(|| {
                BloatConfig::default().ping_target // the test's fixed default endpoint
            });
            Source::Done(BloatInput { progress: bp, ping_target, settings: self.diag.bloat_cfg.clone() })
        } else if let Some(e) = bp.error.clone().filter(|_| bp.finished) {
            Source::Failed(e)
        } else if bp.finished && bp.cancelled {
            Source::Failed("cancelled before a phase finished".into())
        } else {
            Source::NotRun
        };

        let adapters = {
            let s = lock(&self.diag.adapters);
            match &s.result {
                Some(Ok(list)) => Source::Done(list.clone()),
                Some(Err(e)) => Source::Failed(e.clone()),
                None if s.loading => Source::Running,
                None => Source::NotRun,
            }
        };

        let cp = lock(&self.diag.conn).clone();
        let conn = if cp.running {
            Source::Running
        } else if cp.finished && cp.error.is_none() && !cp.public_samples.is_empty() {
            Source::Done(cp)
        } else if let Some(e) = cp.error.clone().filter(|_| cp.finished) {
            Source::Failed(e)
        } else if cp.finished && cp.cancelled {
            Source::Failed("cancelled before any echo was sent".into())
        } else {
            Source::NotRun
        };

        ReportInput { generated_at, ping, dns, trace, bloat, adapters, conn }
    }

    /// Read the adapters again (they can have changed since the Adapters page
    /// read them), then build the report when that is done.
    fn generate_report(&mut self) {
        self.refresh_adapters();
        self.diag.report.pending = true;
    }

    fn build_report(&mut self) {
        self.diag.report.pending = false;
        let (shown, file) = local_time_stamps();
        let input = self.report_input(shown.clone());
        let md = netreport::build(&input);
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.diag.report.snapshot = Some(crate::net_history::snapshot(&input, md.clone(), now));
        self.diag.report.kept = false;
        let r = &mut self.diag.report;
        r.markdown = Some(md);
        r.generated_at = shown;
        r.file_stamp = file;
    }

    /// Save dialog and write on a worker thread (the dialog blocks).
    fn export_report(&mut self) {
        let Some(md) = self.diag.report.export_text() else { return };
        let name = format!("Warden network report {}", self.diag.report.file_stamp);
        let pick =
            move || crate::util::pick_save_file("Export network report", &name, &[("Markdown (*.md)", "*.md")], "md");
        let slot = &self.diag.report.export;
        if let Err(e) = export::start(slot, &self.ctx, "warden-report-export", "report", md.into_bytes(), pick) {
            lock(slot).done = Some(Err(format!("Could not open the save dialog: {e}")));
        }
    }

    pub(in crate::ui) fn netreport_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let (exporting, done) = {
            let mut s = lock(&self.diag.report.export);
            (s.running, s.done.take())
        };
        match done {
            Some(Ok(path)) => self.toast(true, format!("Report saved to {}", path.display())),
            Some(Err(e)) => self.toast(false, e),
            None => {}
        }
        if self.diag.report.pending && !lock(&self.diag.adapters).loading {
            self.build_report();
        }
        let has = self.diag.report.markdown.is_some();
        let pending = self.diag.report.pending;
        let mut generate = false;
        let mut keep = false;
        let mut export = false;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "Network stability report"),
                |ui| {
                    let can_keep = self.diag.report.snapshot.is_some() && !self.diag.report.kept;
                    if ui
                        .add_enabled(
                            can_keep,
                            secondary_button(&t, if self.diag.report.kept { "Kept" } else { "Keep in history" }),
                        )
                        .on_hover_text("Save this report on this PC to compare with later ones")
                        .clicked()
                    {
                        keep = true;
                    }
                    let r = ui
                        .add_enabled(has && !exporting, secondary_button(&t, "Export Markdown…"))
                        .on_disabled_hover_text(if exporting { "Saving…" } else { "Generate the report first" });
                    if r.clicked() {
                        export = true;
                    }
                    let label = if has { "Regenerate" } else { "Generate report" };
                    if ui.add_enabled(!pending, primary_button(&t, label)).clicked() {
                        generate = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Summarises the network measurements you ran in this session (DNS, latency, traceroute, bufferbloat). Generating it reads \
                 your network adapters again, sends no traffic and changes nothing. Latency is ICMP to public endpoints, not to a game server. \
                 An export leaves out local addresses but keeps public ones, such as your provider's routers.",
            );
            if pending {
                widgets::loading_line(ui, &t, "Reading network adapters…");
            }
            if let Some(md) = &self.diag.report.markdown {
                widgets::muted(
                    ui,
                    &t,
                    format!(
                        "Generated {}. Press Regenerate to include later measurements.",
                        self.diag.report.generated_at
                    ),
                );
                // The generated document gets its own inset frame.
                widgets::panel(ui, &t, |ui| report_view(ui, &t, md));
            }
        });

        if generate {
            self.generate_report();
        }
        if export {
            self.export_report();
        }
        if keep {
            if let Some(s) = self.diag.report.snapshot.clone() {
                match crate::net_history::save(&crate::net_history::dir(), &s) {
                    Ok(()) => {
                        self.diag.report.kept = true;
                        self.nethist_reload();
                        self.toast(true, "Report kept. Compare it with others under Saved reports.");
                    }
                    Err(e) => self.toast(false, e),
                }
            }
        }
    }
}

/// Local time as ("2026-12-12 14:03", "2026-12-12 1403").
fn local_time_stamps() -> (String, String) {
    let st = crate::civil::local_now();
    let date = format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay);
    (format!("{date} {:02}:{:02}", st.wHour, st.wMinute), format!("{date} {:02}{:02}", st.wHour, st.wMinute))
}

/// Light on-screen rendering of the report's Markdown (headings, bullets,
/// table rows in monospace); the export keeps the Markdown itself.
pub(super) fn report_view(ui: &mut Ui, t: &Theme, md: &str) {
    for line in md.lines() {
        if let Some(h) = line.strip_prefix("# ") {
            ui.label(widgets::title_text(t, netreport::unescape(h)));
        } else if let Some(h) = line.strip_prefix("## ") {
            ui.add_space(4.0);
            ui.label(RichText::new(netreport::unescape(h)).font(semibold(13.5)).color(t.text));
        } else if let Some(b) = line.strip_prefix("- ") {
            widgets::bullet(ui, t, &netreport::unescape(b), t.text_muted);
        } else if line.starts_with("|---") || line.trim().is_empty() {
            continue;
        } else if line.starts_with('|') {
            ui.label(RichText::new(netreport::unescape(line)).monospace().size(12.0).color(t.text));
        } else {
            widgets::muted(ui, t, netreport::unescape(line));
        }
    }
}

/// `After::then` of the consent modal: starts the accepted bufferbloat test.
fn bloat_start_confirmed(app: &mut WardenApp) {
    let Some(cfg) = app.diag.bloat_pending.take() else { return };
    if lock(&app.diag.bloat).running {
        return;
    }
    let ctx = app.ctx.clone();
    let h = net_bloat::start(cfg.clone(), Arc::clone(&app.diag.bloat), move || ctx.request_repaint());
    app.diag.bloat_handle = Some(h);
    app.diag.bloat_cfg = Some(cfg);
}

// ---------------------------------------------------------------------------
// Rendering helpers
// ---------------------------------------------------------------------------

/// Thin animated bar for work of unknown length.
fn progress_strip(ui: &mut Ui, t: &Theme) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 3.0), Sense::hover());
    let time = ui.input(|i| i.time);
    widgets::indeterminate_bar(ui.painter(), rect, t, time, 1.0);
    ui.ctx().request_repaint_after(Duration::from_millis(33));
}

/// Hop, Address, Hostname, RTT 1-3, Avg.
const TRACE_COLS: [Col; 7] = [
    Col::Fixed(34.0),
    table::flex(1.0, 150.0),
    table::flex(1.3, 110.0),
    Col::Fixed(52.0),
    Col::Fixed(52.0),
    Col::Fixed(52.0),
    Col::Fixed(56.0),
];

/// Hop list in an inset well (it reads as tool output), hairline rows.
/// On narrow windows RTT 3, then RTT 2, give way; Avg always stays.
fn trace_table(ui: &mut Ui, t: &Theme, p: &TraceProgress) {
    widgets::panel(ui, t, |ui| {
        list_block(ui, t, |ui| {
            let w = table::layout_dropping(ui, &TRACE_COLS, &[5, 4]);
            list_header(
                ui,
                t,
                &w,
                &[
                    ("Hop", ""),
                    ("Address", ""),
                    ("Hostname", ""),
                    ("RTT 1", ""),
                    ("RTT 2", ""),
                    ("RTT 3", ""),
                    ("Avg", ""),
                ],
            );
            for (n, hop) in p.hops.iter().enumerate() {
                if n > 0 {
                    widgets::divider(ui, t);
                }
                table::row(ui, &w, 26.0, |c, ui| match c {
                    0 => {
                        ui.label(RichText::new(hop.ttl.to_string()).color(t.text_muted));
                    }
                    1 => {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        match &hop.addr {
                            Some(a) => {
                                ui.add(egui::Label::new(RichText::new(a).color(t.text)).selectable(true));
                            }
                            None if hop.rtts.len() >= PROBES_PER_HOP => {
                                ui.label(RichText::new("*").color(t.text_muted));
                            }
                            None => {
                                ui.label(RichText::new("…").color(t.text_muted));
                            }
                        }
                        if hop.reached {
                            widgets::accent_pill(ui, t, "destination");
                        }
                    }
                    2 => {
                        match &hop.hostname {
                            Some(h) => ui.add(
                                egui::Label::new(RichText::new(h).color(t.text_muted)).selectable(true).truncate(),
                            ),
                            None => ui.label(RichText::new("n/a").color(t.text_muted)),
                        };
                    }
                    3..=5 => match hop.rtts.get(c - 3) {
                        Some(Some(v)) => {
                            ui.label(RichText::new(fmt_rtt(Some(*v))).color(t.text));
                        }
                        Some(None) => {
                            ui.label(RichText::new(fmt_rtt(None)).color(t.text_muted));
                        }
                        None => {}
                    },
                    _ => {
                        let avg = avg_rtt(&hop.rtts);
                        let color = if avg.is_some() { t.text } else { t.text_muted };
                        let text = if hop.rtts.is_empty() { String::new() } else { fmt_rtt(avg) };
                        ui.label(RichText::new(text).font(semibold(14.0)).color(color));
                    }
                });
            }
        });
    });
}

/// A labelled settings line: fixed-width muted label, then the control(s).
fn setting_row(ui: &mut Ui, t: &Theme, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.allocate_ui_with_layout(vec2(104.0, widgets::SMALL_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_size(vec2(104.0, widgets::SMALL_HEIGHT));
            ui.label(RichText::new(label).color(t.text_muted));
        });
        add(ui);
    });
}

fn phase_name(p: BloatPhase) -> &'static str {
    match p {
        BloatPhase::Idle => "Idle",
        BloatPhase::Download => "Download",
        BloatPhase::Upload => "Upload",
        BloatPhase::Both => "Down + up",
    }
}

fn phase_color(t: &Theme, p: BloatPhase) -> Color32 {
    match p {
        BloatPhase::Idle => t.graph_secondary,
        BloatPhase::Download => t.graph_primary,
        BloatPhase::Upload => t.warning,
        // Purple: apart from the idle blue, download accent and upload orange in every theme.
        BloatPhase::Both => super::super::theme::mix(t.danger, t.info, 0.5),
    }
}

/// Phases a run shows: the combined phase only when it runs (or ran).
fn shown_phases(combined: bool) -> &'static [BloatPhase] {
    if combined {
        &PHASES
    } else {
        &PHASES[..3]
    }
}

fn phase_indicator(ui: &mut Ui, t: &Theme, p: &BloatProgress, phase_secs: u32, phases: &[BloatPhase]) {
    let current = p.phase.map(phase_pos);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (i, ph) in phases.iter().enumerate() {
            let name = phase_name(*ph);
            match current {
                Some(c) if c == i => {
                    widgets::accent_pill(ui, t, name);
                }
                Some(c) if i < c => {
                    widgets::semantic_pill(ui, t, name, t.success);
                }
                _ => {
                    widgets::tag(ui, t, name);
                }
            }
        }
    });
    match p.phase {
        Some(ph) => {
            let secs = phase_secs.max(1) as f32;
            let elapsed = p.phase_elapsed_secs.clamp(0.0, secs);
            ui.add(
                egui::ProgressBar::new(elapsed / secs).fill(phase_color(t, ph)).corner_radius(3).desired_height(4.0),
            );
            widgets::note(ui, t, format!("{} phase: {elapsed:.1} / {phase_secs} s", phase_name(ph)));
        }
        None => {
            progress_strip(ui, t);
            widgets::note(ui, t, "Preparing…");
        }
    }
}

fn phase_pos(p: BloatPhase) -> usize {
    PHASES.iter().position(|x| *x == p).unwrap_or(0)
}

fn bloat_graph(ui: &mut Ui, t: &Theme, live: &[(BloatPhase, Option<f64>)], phase_secs: u32, phases: &[BloatPhase]) {
    let len = live.len().max(expected_samples(phase_secs, phases.len()));
    let series_values: Vec<Vec<Option<f64>>> = phases.iter().map(|ph| phase_series(live, *ph, len)).collect();
    let series: Vec<Series<'_>> = phases
        .iter()
        .zip(series_values.iter())
        .map(|(ph, v)| Series { values: v, color: phase_color(t, *ph), loss_ticks: false })
        .collect();
    let mut g = LineGraph::new(series, len);
    g.unit = "ms";
    g.min_y_max = 23.0;
    g.height = 150.0;
    g.caption = Some("ping during the test".into());
    line_graph(ui, t, &g);

    let lost = live.iter().filter(|(_, r)| r.is_none()).count();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 14.0;
        for &ph in phases {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (r, _) = ui.allocate_exact_size(vec2(10.0, 14.0), Sense::hover());
                ui.painter().circle_filled(r.center(), 4.0, phase_color(t, ph));
                ui.label(RichText::new(phase_name(ph)).size(12.5).color(t.text_muted));
            });
        }
        let lost_text = if lost == 0 { "no lost pings".to_string() } else { format!("{lost} lost (gaps)") };
        ui.label(RichText::new(lost_text).size(12.5).color(if lost == 0 { t.text_muted } else { t.warning }));
    });
}

/// Download / upload speed of one phase column (`i` = position in [`PHASES`]):
/// the combined phase has both, the single-direction phases one each.
fn speed_cell(r: &PhaseResult, i: usize, upload: bool) -> String {
    match (PHASES.get(i), upload) {
        (Some(BloatPhase::Download), false) | (Some(BloatPhase::Both), false) => fmt_mbps(r.throughput_mbps),
        (Some(BloatPhase::Upload), true) => fmt_mbps(r.throughput_mbps),
        (Some(BloatPhase::Both), true) => fmt_mbps(r.upload_mbps),
        _ => "n/a".into(),
    }
}

/// Per-phase results: metric rows against Idle / Download / Upload (/ Down + up)
/// columns, hairline-separated, phase names in their graph colours.
fn bloat_results(ui: &mut Ui, t: &Theme, p: &BloatProgress, phases: &[BloatPhase]) {
    let all: [Option<&PhaseResult>; 4] = [p.idle.as_ref(), p.download.as_ref(), p.upload.as_ref(), p.both.as_ref()];
    let cols = &all[..phases.len()];
    type Cell = fn(&PhaseResult, usize) -> (String, bool);
    let rows: [(&str, Cell); 7] = [
        ("Median", |r, _| (fmt_ms(r.median_ms), false)),
        ("95th percentile", |r, _| (fmt_ms(r.p95_ms), false)),
        ("Jitter", |r, _| (if r.median_ms.is_some() { format!("{:.1} ms", r.jitter_ms) } else { "n/a".into() }, false)),
        ("Loss", |r, _| (format!("{:.0}%", r.loss_pct), r.loss_pct > 0.0)),
        ("Download speed", |r, i| (speed_cell(r, i, false), false)),
        ("Upload speed", |r, i| (speed_cell(r, i, true), false)),
        ("Samples", |r, _| (r.samples.to_string(), false)),
    ];
    let mut widths = vec![table::flex(1.0, 120.0)];
    widths.extend(phases.iter().map(|_| table::flex(1.0, 84.0)));
    list_block(ui, t, |ui| {
        let w = table::layout(ui, &widths);
        list_header_with(ui, t, &w, |i, ui| {
            if i > 0 {
                let ph = phases[i - 1];
                ui.label(RichText::new(phase_name(ph)).font(semibold(13.0)).color(phase_color(t, ph)));
            }
        });
        for (n, (label, cell)) in rows.into_iter().enumerate() {
            if n > 0 {
                widgets::divider(ui, t);
            }
            table::row(ui, &w, 26.0, |i, ui| {
                if i == 0 {
                    ui.label(RichText::new(label).color(t.text_muted));
                    return;
                }
                match cols.get(i - 1).copied().flatten() {
                    Some(r) => {
                        let (text, warn) = cell(r, i - 1);
                        ui.label(RichText::new(text).color(if warn { t.warning } else { t.text }));
                    }
                    None => {
                        ui.label(RichText::new("n/a").color(t.text_muted));
                    }
                }
            });
        }
    });
}

fn grade_block(ui: &mut Ui, t: &Theme, p: &BloatProgress) {
    match &p.grade {
        Some(g) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 14.0;
                ui.label(RichText::new(g).font(semibold(36.0)).color(grade_color(t, g)));
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.label(RichText::new("Bufferbloat grade").size(12.0).color(t.text_muted));
                    if let Some(a) = p.added_ms {
                        ui.label(RichText::new(format!("+{a:.0} ms under load")).font(semibold(14.0)).color(t.text));
                    }
                    if let Some(a) = p.added_p95_ms {
                        ui.label(
                            RichText::new(format!("+{a:.0} ms at the 95th percentile (the slowest 1 in 20 pings)"))
                                .size(12.5)
                                .color(t.text_muted),
                        );
                    }
                    ui.label(RichText::new(grade_blurb(g)).size(12.5).color(t.text_muted));
                });
            });
            if p.may_understate {
                widgets::note(ui, t, UNDERSTATE_NOTE);
            }
        }
        None => {
            let why = if p.cancelled {
                "Test cancelled. No grade."
            } else if p.error.is_some() {
                "The test could not complete, so no grade was computed."
            } else {
                "No grade could be computed. See the notes below."
            };
            widgets::muted(ui, t, why);
        }
    }
}

/// Under the grade when the line may not have been full in a graded phase.
const UNDERSTATE_NOTE: &str =
    "This grade may understate bufferbloat. Real bufferbloat can be the same or worse; the notes below say why.";

/// `WARDEN_DEV_DEMO=bloat`: a finished run with every phase, a p95 rise and the
/// "may understate" caveat (display only; nothing is measured or saved).
#[cfg(feature = "test-instance")]
fn demo_bloat() -> BloatProgress {
    let ph = |median: f64, p95: f64, down: Option<f64>, up: Option<f64>| PhaseResult {
        median_ms: Some(median),
        p95_ms: Some(p95),
        jitter_ms: 1.8,
        loss_pct: 0.0,
        samples: 40,
        throughput_mbps: down,
        upload_mbps: up,
    };
    let mut live = Vec::new();
    for (phase, base) in
        [(BloatPhase::Idle, 12.0), (BloatPhase::Download, 48.0), (BloatPhase::Upload, 95.0), (BloatPhase::Both, 120.0)]
    {
        for i in 0..40 {
            live.push((phase, Some(base + (i % 7) as f64 * 3.0)));
        }
    }
    BloatProgress {
        finished: true,
        idle: Some(ph(12.0, 18.0, None, None)),
        download: Some(ph(48.0, 66.0, Some(96.4), None)),
        upload: Some(ph(95.0, 131.0, Some(19.1), None)),
        both: Some(ph(120.0, 158.0, Some(61.0), Some(18.7))),
        grade: Some("C".into()),
        added_ms: Some(108.0),
        added_p95_ms: Some(140.0),
        may_understate: true,
        live,
        notes: vec!["Download load reached your 100 Mbps speed cap, so the line itself may not have been full. \
             Bufferbloat may be understated; a higher cap or no cap tests it fully."
            .into()],
        ..Default::default()
    }
}

/// One adapter inside the Network adapters section: name, primary and link
/// status on one line, then its details as a property sheet (link facts on
/// the left, addresses on the right when there is room).
fn adapter_block(ui: &mut Ui, t: &Theme, i: usize, a: &AdapterInfo) {
    let up = a.status.eq_ignore_ascii_case("up");
    widgets::list_row(
        ui,
        |ui| {
            let title = if a.description.is_empty() { a.name.as_str() } else { a.description.as_str() };
            widgets::user_name(ui, widgets::title_text(t, title), if a.is_primary { 0.85 } else { 1.0 });
            if a.is_primary {
                widgets::accent_pill(ui, t, "Primary");
            }
        },
        |ui| {
            let status = if a.status.is_empty() { "Unknown" } else { a.status.as_str() };
            widgets::dot_pill(ui, t, status, if up { t.success } else { t.text_muted });
        },
    );
    let one = |v: &str| if v.is_empty() { None } else { Some(v.to_string()) };
    let many = |v: &[String]| if v.is_empty() { None } else { Some(v.join("\n")) };
    let rows = vec![
        Kv::new("Name", one(&a.name)),
        Kv::new("Status", one(&a.status)),
        Kv::new("Link speed", a.link_speed.clone()),
        Kv::new("Media", a.media.clone()),
        // Wi-Fi shares the air and is half duplex by design; "Half" there isn't a fault.
        Kv::new(
            "Duplex",
            if a.media.as_deref() == Some("Wi-Fi") { Some("Not used by Wi-Fi".into()) } else { a.duplex.clone() },
        ),
        Kv::new("MAC", a.mac.clone()),
        Kv::new("IPv4", many(&a.ipv4)),
        Kv::new("IPv6", many(&a.ipv6)),
        Kv::new("Gateways", many(&a.gateways)),
        Kv::new("DNS servers", many(&a.dns_servers)),
        Kv::new("Driver version", a.driver_version.clone()),
    ];
    kv_sheet(ui, t, ("adapter_kv", i), 110.0, rows);
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// One RTT cell: "*" for a timeout, "<1 ms" for sub-millisecond replies.
fn fmt_rtt(v: Option<f64>) -> String {
    match v {
        Some(ms) if ms.is_finite() && ms < 1.0 => "<1 ms".into(),
        Some(ms) if ms.is_finite() => format!("{ms:.0} ms"),
        _ => "*".into(),
    }
}

/// Mean of the answered probes; None when every probe timed out.
fn avg_rtt(rtts: &[Option<f64>]) -> Option<f64> {
    let ok: Vec<f64> = rtts.iter().flatten().copied().filter(|v| v.is_finite()).collect();
    if ok.is_empty() {
        None
    } else {
        Some(ok.iter().sum::<f64>() / ok.len() as f64)
    }
}

/// Footer status of a traceroute; None while running or before the first run.
fn trace_summary(p: &TraceProgress) -> Option<String> {
    if p.running || !p.finished {
        return None;
    }
    let hops = |n| crate::util::count(n, "hop", "hops");
    if p.cancelled {
        return Some(format!("Cancelled after {}", hops(p.hops.len())));
    }
    if p.error.is_some() && p.hops.is_empty() {
        return None;
    }
    match p.hops.iter().find(|h| h.reached) {
        Some(h) => Some(format!("Reached in {}", hops(h.ttl as usize))),
        None => Some(format!("Did not reach destination within {}", hops(p.hops.len()))),
    }
}

fn grade_tone(grade: &str) -> Tone {
    match grade.trim() {
        "A+" | "A" => Tone::Success,
        "B" => Tone::Info,
        "C" | "D" => Tone::Warning,
        "F" => Tone::Danger,
        _ => Tone::Muted,
    }
}

fn grade_color(t: &Theme, grade: &str) -> Color32 {
    tone_color(t, grade_tone(grade))
}

fn grade_blurb(grade: &str) -> &'static str {
    match grade.trim() {
        "A+" => "Excellent: almost no extra latency when the connection is busy.",
        "A" => "Good: a little extra latency under load, rarely noticeable in games.",
        "B" => "Fair: noticeable extra latency while something else uses the connection.",
        "C" => "Poor: expect lag spikes when the connection is busy.",
        "D" => "Bad: heavy lag whenever the connection is busy.",
        "F" => "Severe: the connection becomes very laggy under load.",
        _ => "",
    }
}

fn cap_label(c: Option<u32>) -> String {
    match c {
        Some(m) => format!("{m} Mbps"),
        None => "No cap".into(),
    }
}

/// Bytes → whole megabytes (decimal), rounded up so the estimate is never low.
fn fmt_mb(bytes: u64) -> String {
    bytes.div_ceil(1_000_000).to_string()
}

fn data_usage_line(cfg: &BloatConfig) -> String {
    let (down, up) = net_bloat::max_data_bytes(cfg);
    format!(
        "Max data this test can use: ~{} MB ({} MB download + {} MB upload)",
        fmt_mb(down + up),
        fmt_mb(down),
        fmt_mb(up)
    )
}

fn fmt_mbps(v: Option<f64>) -> String {
    match v {
        Some(m) if m.is_finite() && m >= 100.0 => format!("{m:.0} Mbps"),
        Some(m) if m.is_finite() => format!("{m:.1} Mbps"),
        _ => "n/a".into(),
    }
}

/// Samples a full test produces (graph width): `phases` phases at 5 samples/s.
fn expected_samples(phase_secs: u32, phases: usize) -> usize {
    phases * phase_secs.clamp(5, 15) as usize * BLOAT_SAMPLES_PER_SEC
}

/// One phase's samples on the shared time axis (other phases and padding = gaps).
fn phase_series(live: &[(BloatPhase, Option<f64>)], phase: BloatPhase, len: usize) -> Vec<Option<f64>> {
    let mut v: Vec<Option<f64>> = live.iter().map(|(p, r)| if *p == phase { *r } else { None }).collect();
    if v.len() < len {
        v.resize(len, None);
    }
    v
}

/// A read is running (the page header disables Refresh meanwhile).
impl NetDiagState {
    pub(super) fn reading(&self) -> bool {
        lock(&self.adapters).loading
    }
}

/// Injected states for the headless UI tests (ui/smoke.rs): no test runs.
#[cfg(test)]
impl NetDiagState {
    /// A pre-check that just finished in front of the bufferbloat test.
    pub(in crate::ui) fn test_precheck(&mut self, down_mbps: f64) {
        self.pre_for = Some(PreFor::Bloat);
        *lock(&self.pre) =
            PreCheck { finished: true, rate: Some(net_busy::Rate { down_mbps, up_mbps: 0.0 }), ..Default::default() };
    }

    /// The pre-check finished this long ago.
    pub(in crate::ui) fn test_precheck_age(&mut self, age: Duration) {
        lock(&self.pre).finished_at = Instant::now().checked_sub(age);
    }

    /// Which tests are shown as running.
    pub(in crate::ui) fn test_running(&mut self, conn: bool, bloat: bool) {
        lock(&self.conn).running = conn;
        lock(&self.bloat).running = bloat;
    }

    pub(in crate::ui) fn test_conn(&mut self, p: CheckProgress) {
        *lock(&self.conn) = p;
    }

    /// Deliver an adapter read.
    pub(in crate::ui) fn test_adapters(&mut self, list: Vec<AdapterInfo>) {
        *lock(&self.adapters) = AdapterSlot { loading: false, result: Some(Ok(list)) };
    }

    pub(in crate::ui) fn test_report(&self) -> Option<&str> {
        self.report.markdown.as_deref()
    }

    /// The bufferbloat test waiting for its confirmation: started while busy?
    pub(in crate::ui) fn test_pending_busy(&self) -> Option<bool> {
        self.bloat_pending.as_ref().map(|c| c.started_busy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::net_trace::Hop;
    use crate::ui::theme::ThemeId;

    /// The Adapters page must not claim Warden never changes adapter settings:
    /// the RSS, EEE and interrupt moderation tweaks write driver keywords.
    #[test]
    fn adapters_text_is_accurate_about_what_warden_changes() {
        for text in [ADAPTERS_NOTE, ADAPTERS_SUBTITLE] {
            let lower = text.to_lowercase();
            assert!(!lower.contains("never changes adapter"), "{text}");
            assert!(!lower.contains("driver settings.") || lower.contains("only reads"), "{text}");
        }
        for kw in ["RSS", "Energy-Efficient Ethernet", "interrupt moderation", "Revert", "Optimize > Tweaks"] {
            assert!(ADAPTERS_NOTE.contains(kw), "{kw}");
        }
        // Each tweak the note names exists and writes an adapter driver keyword.
        for id in ["nic_rss_on", "nic_eee_off", "nic_im_off"] {
            let t = crate::tweaks::all().into_iter().find(|t| t.id == id).unwrap_or_else(|| panic!("{id}"));
            assert!(t.description.contains("keyword"), "{id}");
        }
    }
    #[test]
    fn exported_report_names_no_local_addresses() {
        assert!(ReportUi::default().export_text().is_none());
        let md = "Latency to your router 192.168.1.1 (ICMP). Hop 2: 10.0.0.1. Latency to 1.1.1.1 (ICMP).";
        let r = ReportUi { markdown: Some(md.into()), ..Default::default() };
        let text = r.export_text().unwrap();
        assert!(!text.contains("192.168.1.1") && !text.contains("10.0.0.1"), "{text}");
        assert!(text.contains("router (local address) (ICMP)") && text.contains("Latency to 1.1.1.1"), "{text}");
    }

    #[test]
    fn rtt_formatting() {
        assert_eq!(fmt_rtt(None), "*");
        assert_eq!(fmt_rtt(Some(0.4)), "<1 ms");
        assert_eq!(fmt_rtt(Some(1.0)), "1 ms");
        assert_eq!(fmt_rtt(Some(12.6)), "13 ms");
        assert_eq!(fmt_rtt(Some(f64::NAN)), "*");
        assert_eq!(avg_rtt(&[Some(10.0), None, Some(20.0)]), Some(15.0));
        assert_eq!(avg_rtt(&[None, None, None]), None);
        assert_eq!(avg_rtt(&[]), None);
    }

    #[test]
    fn grade_colors() {
        assert_eq!(grade_tone("A+"), Tone::Success);
        assert_eq!(grade_tone("A"), Tone::Success);
        assert_eq!(grade_tone("B"), Tone::Info);
        assert_eq!(grade_tone("C"), Tone::Warning);
        assert_eq!(grade_tone("D"), Tone::Warning);
        assert_eq!(grade_tone("F"), Tone::Danger);
        assert_eq!(grade_tone("?"), Tone::Muted);
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            assert_eq!(grade_color(&t, "A+"), t.success);
            assert_eq!(grade_color(&t, "B"), t.info);
            assert_eq!(grade_color(&t, "D"), t.warning);
            assert_eq!(grade_color(&t, "F"), t.danger);
        }
        for g in ["A+", "A", "B", "C", "D", "F"] {
            assert!(!grade_blurb(g).is_empty());
        }
    }

    #[test]
    fn data_usage_estimate() {
        let s = NetDiagState::default();
        let cfg = s.bloat_config();
        assert_eq!(cfg.phase_secs, 8);
        assert_eq!(cfg.down_limit_mbps, Some(100));
        assert_eq!(cfg.up_limit_mbps, Some(20));
        // The combined phase is opt-in: it roughly doubles the data a test uses.
        assert!(!cfg.combined);
        assert_eq!(data_usage_line(&cfg), "Max data this test can use: ~135 MB (113 MB download + 23 MB upload)");
        // 100 Mbps and 20 Mbps for 8 s (+1 s slack), alone and in the combined phase:
        // 2 x 112.5 MB + 2 x 22.5 MB.
        let both = BloatConfig { combined: true, ..cfg };
        assert_eq!(data_usage_line(&both), "Max data this test can use: ~270 MB (225 MB download + 45 MB upload)");
        let mut uncapped =
            BloatConfig { phase_secs: 15, down_limit_mbps: None, up_limit_mbps: None, ..Default::default() };
        assert_eq!(
            data_usage_line(&uncapped),
            "Max data this test can use: ~1300 MB (1000 MB download + 300 MB upload)"
        );
        uncapped.combined = false;
        assert_eq!(data_usage_line(&uncapped), "Max data this test can use: ~650 MB (500 MB download + 150 MB upload)");
        assert_eq!(shown_phases(true).len(), 4);
        assert_eq!(shown_phases(false), &PHASES[..3]);
        let r = PhaseResult { throughput_mbps: Some(90.0), upload_mbps: Some(18.0), ..Default::default() };
        assert_eq!((speed_cell(&r, 0, false), speed_cell(&r, 0, true)), ("n/a".into(), "n/a".into()));
        assert_eq!((speed_cell(&r, 1, false), speed_cell(&r, 1, true)), ("90.0 Mbps".into(), "n/a".into()));
        assert_eq!((speed_cell(&r, 2, false), speed_cell(&r, 2, true)), ("n/a".into(), "90.0 Mbps".into()));
        assert_eq!((speed_cell(&r, 3, false), speed_cell(&r, 3, true)), ("90.0 Mbps".into(), "18.0 Mbps".into()));
        assert_eq!(fmt_mb(0), "0");
        assert_eq!(fmt_mb(1), "1");
        assert_eq!(fmt_mb(1_000_000), "1");
        assert_eq!(cap_label(None), "No cap");
        assert_eq!(cap_label(Some(25)), "25 Mbps");
    }

    #[test]
    fn trace_summaries() {
        let hop = |ttl: u8, reached: bool| Hop { ttl, reached, ..Default::default() };
        let mut p = TraceProgress { running: true, ..Default::default() };
        assert_eq!(trace_summary(&p), None);
        p.running = false;
        p.finished = true;
        p.hops = vec![hop(1, false), hop(2, false), hop(3, true)];
        assert_eq!(trace_summary(&p).as_deref(), Some("Reached in 3 hops"));
        p.hops = vec![hop(1, false), hop(2, false)];
        assert_eq!(trace_summary(&p).as_deref(), Some("Did not reach destination within 2 hops"));
        p.cancelled = true;
        assert_eq!(trace_summary(&p).as_deref(), Some("Cancelled after 2 hops"));
        let err = TraceProgress { finished: true, error: Some("x".into()), ..Default::default() };
        assert_eq!(trace_summary(&err), None);
        assert_eq!(trace_summary(&TraceProgress::default()), None);
    }

    #[test]
    fn graph_series_split() {
        let live = vec![(BloatPhase::Idle, Some(10.0)), (BloatPhase::Idle, None), (BloatPhase::Download, Some(50.0))];
        assert_eq!(phase_series(&live, BloatPhase::Idle, 4), vec![Some(10.0), None, None, None]);
        assert_eq!(phase_series(&live, BloatPhase::Download, 2), vec![None, None, Some(50.0)]);
        assert_eq!(phase_series(&live, BloatPhase::Upload, 3), vec![None, None, None]);
        assert_eq!(expected_samples(8, 3), 120);
        assert_eq!(expected_samples(8, 4), 160);
        assert_eq!(expected_samples(1, 3), 75);
        assert_eq!(fmt_mbps(Some(94.44)), "94.4 Mbps");
        assert_eq!(fmt_mbps(Some(940.4)), "940 Mbps");
        assert_eq!(fmt_mbps(None), "n/a");
    }
}
