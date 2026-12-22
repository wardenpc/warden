use eframe::egui::{self, Margin, RichText, Ui};

use super::super::onboarding::Target;
use super::super::table::{self, Col};
use super::super::theme::{semibold, tokens};
use super::super::widgets::{
    self, card, card_title, chip, header_row, line_graph, primary_button, secondary_button, section_header, LineGraph,
    Series, Stat,
};
use super::super::{fmt_ms, BenchView, Confirm, WardenApp};
use super::display::{list_block, list_header};
use crate::net_dns::{self, BenchPhase};

const GRAPH_SLOTS: usize = 120;
const PING_PRESETS: [(&str, &str); 3] = [("Cloudflare", "1.1.1.1"), ("Google", "8.8.8.8"), ("Quad9", "9.9.9.9")];

impl WardenApp {
    /// Network > DNS and latency.
    pub(in crate::ui) fn page_latency(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let top = ui.cursor().top();
        self.dns_card(ui);
        self.tour_mark(ui, Target::Dns, top);

        self.latency_card(ui);

        // Stability report from the measurements above (ui/pages/netdiag.rs).
        section_header(ui, &t, "Stability report", None);
        self.netreport_card(ui);
        self.net_history_card(ui);

        self.quick_actions(ui);
    }

    /// Network > Connection diagnostics (ui/pages/netdiag.rs).
    pub(in crate::ui) fn page_connection(&mut self, ui: &mut Ui) {
        self.connection_section(ui);
    }

    /// Network > Adapter configuration.
    pub(in crate::ui) fn page_adapters(&mut self, ui: &mut Ui) {
        let t = self.theme;
        self.adapters_section(ui);
        section_header(
            ui,
            &t,
            "Adapter driver settings",
            Some("Read-only. Local adapter settings affect your PC's side only, not internet or game-server latency."),
        );
        self.adapter_props_card(ui);
        widgets::note(ui, &t, "Network tweaks are on Optimize > Tweaks, under Network.");
    }

    fn dns_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let view = self.bench_view();
        let busy = self.busy.is_some();
        let mut run = false;
        let mut cancel = false;
        let mut restore = false;
        let mut use_dns: Option<Confirm> = None;

        let current = if self.current_dns.is_empty() {
            if self.loading_dns {
                "reading…".to_string()
            } else {
                "unknown".to_string()
            }
        } else {
            self.current_dns.join(", ")
        };
        let dns_backup = self.dns_backup;
        let current_lc: Vec<String> = self.current_dns.iter().map(|s| s.to_ascii_lowercase()).collect();
        let adapters = self.dns_adapters.clone();

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| card_title(ui, &t, "DNS benchmark"),
                |ui| {
                    let label = if view.running {
                        "Running…"
                    } else if view.finished {
                        "Run again"
                    } else {
                        "Run benchmark"
                    };
                    if ui.add_enabled(!view.running, primary_button(&t, label)).clicked() {
                        run = true;
                    }
                    if view.running
                        && ui
                            .add_enabled(!view.cancelling, secondary_button(&t, "Cancel"))
                            .on_hover_text("Stop the benchmark. Results so far are discarded.")
                            .clicked()
                    {
                        cancel = true;
                    }
                    if dns_backup {
                        let r = ui
                            .add_enabled(!busy, secondary_button(&t, "Restore original DNS"))
                            .on_disabled_hover_text("Another action is running");
                        if r.clicked() {
                            restore = true;
                        }
                    }
                },
            );
            widgets::muted(ui, &t, format!("Current DNS: {current}"));
            widgets::note(
                ui,
                &t,
                "Finds the DNS server that answers fastest for you. That can speed up connecting and loading sites, \
                 not in-game ping. Nothing changes until you press Use and confirm.",
            );

            if view.running {
                let frac = if view.total > 0 { view.done as f32 / view.total as f32 } else { 0.0 };
                ui.add(
                    egui::ProgressBar::new(frac)
                        .fill(t.accent)
                        .corner_radius(3)
                        .desired_height(4.0)
                        .animate(view.total == 0),
                );
                widgets::note(ui, &t, bench_status_text(&view));
            }
            if view.cancelled {
                widgets::muted(ui, &t, "Benchmark cancelled. Nothing was changed.");
            }
            if let Some(note) = &view.note {
                widgets::muted(ui, &t, note);
            }
            if let Some(err) = &view.error {
                widgets::error_line(ui, &t, err, "Run the benchmark again to retry.");
            }

            if !view.results.is_empty() {
                let mut rows = view.results.clone();
                rows.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap_or(std::cmp::Ordering::Equal));
                // The best one is only named when its lead is more than chance.
                let equal = if view.finished { net_dns::about_equal(&rows) } else { 0 };

                // Hairline rows; Jitter, then Loss, give way on narrow windows.
                list_block(ui, &t, |ui| {
                    let w = table::layout_dropping(ui, &DNS_COLS, &[4, 5]);
                    list_header(ui, &t, &w, &DNS_COLUMNS);
                    for (i, r) in rows.iter().enumerate() {
                        if i > 0 {
                            widgets::divider(ui, &t);
                        }
                        let is_best = i == 0 && equal == 1;
                        let is_current = net_dns::in_use(r, &current_lc);
                        table::row(ui, &w, 30.0, |c, ui| match c {
                            0 => {
                                ui.label(RichText::new(format!("{}", i + 1)).color(t.text_muted));
                            }
                            1 => {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                ui.label(
                                    RichText::new(net_dns::shown_name(r, is_current))
                                        .font(semibold(14.0))
                                        .color(t.text),
                                );
                                if is_best {
                                    widgets::accent_pill(ui, &t, "best");
                                }
                                if is_current {
                                    widgets::tag(ui, &t, "current");
                                }
                            }
                            2 => {
                                ui.label(RichText::new(fmt_ms(r.cached_ms)).color(t.text));
                            }
                            3 => {
                                ui.label(RichText::new(fmt_ms(r.uncached_ms)).color(t.text));
                            }
                            4 => {
                                ui.label(RichText::new(format!("{:.1} ms", r.jitter_ms)).color(t.text));
                            }
                            5 => {
                                let loss_color = if r.loss_pct > 0.0 { t.warning } else { t.text };
                                ui.label(RichText::new(format!("{:.0}%", r.loss_pct)).color(loss_color));
                            }
                            6 => {
                                if r.score.is_finite() {
                                    ui.label(
                                        RichText::new(format!("{:.1}", r.score)).font(semibold(14.0)).color(t.text),
                                    );
                                } else {
                                    ui.label(RichText::new("unreachable").color(t.danger));
                                }
                            }
                            // Only Warden's own choices can be switched to.
                            _ if !net_dns::is_preset(&r.name) => {}
                            _ => {
                                let set = net_dns::set_everywhere(r, &adapters);
                                let can_use = !busy && !view.running && !set && r.score.is_finite() && !r.v4.is_empty();
                                let hover = if set { "Already in use" } else { "Not available right now" };
                                let resp = ui
                                    .add_enabled(can_use, widgets::small_button(&t, "Use", t.text))
                                    .on_disabled_hover_text(hover);
                                if resp.clicked() {
                                    use_dns = Some(Confirm::UseDns {
                                        name: r.name.clone(),
                                        v4: r.v4.clone(),
                                        v6: r.v6.clone(),
                                    });
                                }
                            }
                        });
                    }
                });
                if equal > 1 {
                    widgets::note(
                        ui,
                        &t,
                        format!("The first {equal} are about equal: the difference is too small to matter."),
                    );
                }
            }
        });

        if run {
            self.start_benchmark();
        }
        if cancel {
            self.cancel_benchmark();
        }
        if restore {
            self.confirm = Some(Confirm::RestoreDns);
        }
        if let Some(c) = use_dns {
            // The question names the adapters: a VPN may have connected since the last read.
            self.refresh_dns();
            self.confirm = Some(c);
        }
    }

    fn latency_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let running = self.ping.running();
        let user_stopped = self.ping.user_stopped();
        let target = self.ping.target();
        let samples = self.ping.samples();
        let stats = self.ping.stats();
        let error = self.ping.error();
        let scan_spikes = self.ping.scan_spikes();

        let mut set_target: Option<String> = None;
        let mut toggle = false;

        card(ui, &t, |ui| {
            // Live state sits next to the title; the action on the right.
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Latency monitor");
                    if running {
                        widgets::dot_pill(ui, &t, "live", t.success);
                    } else if user_stopped {
                        widgets::dot_pill(ui, &t, "off", t.text_muted);
                    }
                },
                |ui| {
                    let btn = if running { secondary_button(&t, "Stop") } else { primary_button(&t, "Start") };
                    if ui.add(btn).clicked() {
                        toggle = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Shows whether your connection is steady. This is ping to the server below, not to your game, and some \
                 servers answer ping slowly or not at all. Once started, it runs only while this page or Overview is \
                 visible, and Warden remembers your choice.",
            );

            ui.horizontal_wrapped(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut self.ping_input)
                        .hint_text("Host or IP")
                        .desired_width(160.0)
                        .margin(Margin::symmetric(8, 6)),
                );
                let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add(secondary_button(&t, "Set target")).clicked() || enter {
                    set_target = Some(self.ping_input.clone());
                }
                ui.add_space(6.0);
                for (name, ip) in PING_PRESETS {
                    if ui.add(chip(&t, &format!("{name} {ip}"), target == ip)).clicked() {
                        set_target = Some(ip.to_string());
                    }
                }
            });
            if let Some(e) = &error {
                widgets::error_line(ui, &t, e, "Check the host name or IP, then press Set target.");
            }

            let mut graph = LineGraph::new(
                vec![Series { values: &samples, color: t.graph_primary, loss_ticks: true }],
                GRAPH_SLOTS,
            );
            graph.unit = "ms";
            graph.min_y_max = 23.0;
            if !running {
                graph.empty_text = "Off. Press Start to measure.";
            }
            graph.caption = Some(format!("last {GRAPH_SLOTS} samples"));
            line_graph(ui, &t, &graph);

            {
                let last = match stats.last {
                    Some(v) => format!("{v:.0} ms"),
                    None if stats.count > 0 => "timeout".into(),
                    None => "n/a".into(),
                };
                let has = stats.count > 0 && stats.loss_pct < 100.0;
                let ms = |v: f64| if has { format!("{v:.0} ms") } else { "n/a".into() };
                let loss = if stats.count > 0 { format!("{:.0}%", stats.loss_pct) } else { "n/a".into() };
                let jitter = if has { format!("{:.1} ms", stats.jitter) } else { "n/a".into() };
                widgets::stat_strip(
                    ui,
                    &t,
                    &[
                        Stat::new("Target", target.clone()),
                        Stat::new("Last", last),
                        Stat::new("Avg", ms(stats.avg)).help("Average round-trip time (ping). Lower is better."),
                        Stat::new("Min", ms(stats.min)),
                        Stat::new("Max", ms(stats.max)),
                        Stat::new("Jitter", jitter).help(
                            "How much ping changes from one sample to the next. High jitter makes games feel uneven.",
                        ),
                        Stat::new("Loss", loss).help(
                            "Share of pings that got no reply. Any steady loss can cause rubber-banding in games.",
                        ),
                        Stat::new("Samples", stats.count.to_string()),
                    ],
                );
            }
            super::scanspike::scan_spike_note(ui, &t, scan_spikes.as_ref(), running);
        });

        if let Some(tg) = set_target {
            self.set_ping_target(&tg);
        }
        // Stop is a user stop: no automatic resume until the user presses Start
        // (choosing a target doesn't start it). See net_ping's module docs.
        if toggle {
            if running {
                self.ping.stop();
            } else {
                let c = self.ctx.clone();
                self.ping.start(move || c.request_repaint());
            }
            self.remember_live_ping(!running);
        }
    }
}

/// Progress line for a running DNS benchmark. Never "0/0": until the
/// resolvers are known it says what the run is actually doing.
fn bench_status_text(view: &BenchView) -> String {
    if view.cancelling {
        return "Cancelling… (waiting for queries already sent, at most a second)".into();
    }
    match view.phase {
        BenchPhase::Idle | BenchPhase::ReadingCurrent => "Reading your current DNS servers…".into(),
        BenchPhase::Testing if view.total > 0 => format!("Testing… {}/{} lookups", view.done, view.total),
        BenchPhase::Testing => "Preparing resolvers…".into(),
        BenchPhase::Done => "Finishing…".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(phase: BenchPhase, done: usize, total: usize) -> BenchView {
        BenchView {
            done,
            total,
            running: true,
            finished: false,
            error: None,
            results: Vec::new(),
            phase,
            cancelling: false,
            cancelled: false,
            note: None,
        }
    }

    #[test]
    fn status_text_never_shows_zero_of_zero() {
        for phase in [BenchPhase::Idle, BenchPhase::ReadingCurrent, BenchPhase::Testing, BenchPhase::Done] {
            assert!(!bench_status_text(&view(phase, 0, 0)).contains("0/0"), "{phase:?}");
        }
        assert_eq!(bench_status_text(&view(BenchPhase::Testing, 3, 34)), "Testing… 3/34 lookups");
        let mut v = view(BenchPhase::Testing, 3, 34);
        v.cancelling = true;
        assert!(bench_status_text(&v).starts_with("Cancelling"));
    }
}

impl WardenApp {
    /// Advanced properties of each active adapter's driver (v0.5, read-only).
    fn adapter_props_card(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        let loading = self.intel.loading;
        card(ui, &t, |ui| {
            let Some(intel) = intel else {
                if loading {
                    widgets::loading_line(ui, &t, "Reading adapter settings…");
                } else {
                    widgets::muted(ui, &t, "Adapter settings haven't been read. Press Refresh above.");
                }
                return;
            };
            if intel.facts.nics.is_empty() {
                widgets::muted(ui, &t, "No active adapter with driver settings was found.");
                return;
            }
            for (i, n) in intel.facts.nics.iter().enumerate() {
                if i > 0 {
                    ui.add_space(tokens::SP_S);
                }
                ui.horizontal(|ui| {
                    card_title(ui, &t, &n.description);
                    widgets::tag(ui, &t, if n.wireless { "Wi-Fi" } else { "Wired" }).on_hover_text(&n.guid);
                });
                widgets::group(ui, &t, |ui| {
                    let w = table::layout(ui, &[table::flex(1.0, 170.0), Col::Fixed(180.0), table::flex(1.8, 200.0)]);
                    ui.add_space(4.0);
                    table::header(ui, &t, &w, &["Setting", "In effect", "What it means"]);
                    for (k, p) in n.props.iter().enumerate() {
                        if k > 0 {
                            widgets::divider(ui, &t);
                        }
                        let name = p.label.clone().unwrap_or_else(|| p.keyword.clone());
                        let value = p.effective_label().unwrap_or_else(|| "n/a".into());
                        let default = if p.value.is_none() { " (driver default)" } else { "" };
                        let value = format!("{value}{default}");
                        let (note, warn) = nic_prop_note(&p.keyword, p.effective(), n.wireless);
                        table::row(ui, &w, 24.0, |i, ui| match i {
                            0 => {
                                table::text(ui, RichText::new(&name).color(t.text), &format!("{name}\n{}", p.keyword));
                            }
                            1 => {
                                table::text(ui, RichText::new(&value).color(t.text), &value);
                            }
                            _ => {
                                table::wrapped(
                                    ui,
                                    RichText::new(note).color(if warn { t.warning } else { t.text_muted }),
                                );
                            }
                        });
                    }
                    if !n.props.is_empty() {
                        widgets::divider(ui, &t);
                    }
                    let power = match n.pnp_capabilities {
                        Some(v) if v & 0x10 != 0 => "Windows may not turn it off",
                        Some(_) => "Windows may turn it off to save power",
                        None => "Windows may turn it off to save power (default)",
                    };
                    table::row(ui, &w, 24.0, |i, ui| match i {
                        0 => {
                            table::text(ui, RichText::new("Power management").color(t.text), "");
                        }
                        1 => {
                            table::text(ui, RichText::new(power).color(t.text), power);
                        }
                        _ => {
                            table::wrapped(
                                ui,
                                RichText::new(
                                    "Device Manager > Power Management. Only matters if the link drops after idle.",
                                )
                                .color(t.text_muted),
                            );
                        }
                    });
                });
            }
            widgets::note(
                ui,
                &t,
                "Changing these needs administrator rights; Warden only changes Receive Side Scaling, \
                 Energy-Efficient Ethernet and interrupt moderation, in Optimize > Tweaks.",
            );
        });
    }
}

/// Pure: a short, honest note for an adapter property. (text, is a warning)
fn nic_prop_note(keyword: &str, value: Option<&str>, wireless: bool) -> (&'static str, bool) {
    let on = value.is_some_and(|v| v != "0");
    match keyword.to_ascii_lowercase().as_str() {
        "*rss" if !on && wireless => ("Off. Warden leaves it alone on Wi-Fi: no benefit is documented there.", false),
        "*rss" if !on => ("Off: all receive work on one CPU core. Windows' default is on.", true),
        "*rss" => ("Spreads receive work across cores (Windows default).", false),
        "*numrssqueues" => ("How many cores can share receive work.", false),
        "*interruptmoderation" if on => ("Batches interrupts: less CPU, slightly more delay per packet.", false),
        "*interruptmoderation" => ("Off: lowest per-packet delay, more CPU and DPC load.", false),
        "*rscipv4" | "*rscipv6" if on => {
            ("Coalesces TCP segments; can add delay to TCP. Game traffic is mostly UDP.", false)
        }
        "*rscipv4" | "*rscipv6" => ("TCP receive coalescing off.", false),
        "*eee" if on => ("Link may sleep between packets; waking takes microseconds.", false),
        "*eee" => ("Energy-Efficient Ethernet off.", false),
        "enablegreenethernet"
        | "greenethernet"
        | "advancedeee"
        | "eeelinkadvertisement"
        | "powersavingmode"
        | "ulpmode" => ("Vendor power saving. Not changed by Warden.", false),
        "*receivebuffers" | "*transmitbuffers" => {
            ("Buffer slots. More absorbs bursts at a little memory cost; rarely matters for games.", false)
        }
        "*flowcontrol" => ("Pause frames between adapter and switch.", false),
        "*jumbopacket" => ("Large frames; only useful on networks set up for them.", false),
        "*speedduplex" => ("Leave on auto unless the link negotiates wrongly.", false),
        "*selectivesuspend" | "*devicesleepondisconnect" => ("Power saving when idle or unplugged.", false),
        k if k.starts_with("*lso") => ("Offloads splitting large sends to the adapter (saves CPU).", false),
        k if k.contains("checksumoffload") => ("Offloads checksum work to the adapter (saves CPU).", false),
        k if k.starts_with("*wakeon") => ("Wake-on-LAN. No effect on latency.", false),
        "enablepme" => ("Lets the adapter wake the PC. No effect on latency.", false),
        "itr" => ("Vendor interrupt-rate setting.", false),
        _ => ("", false),
    }
}

#[cfg(test)]
mod adapter_tests {
    use super::*;

    #[test]
    fn notes_flag_only_rss_off() {
        assert!(nic_prop_note("*RSS", Some("0"), false).1);
        assert!(!nic_prop_note("*RSS", Some("0"), true).1, "left alone on Wi-Fi, so no warning");
        assert!(!nic_prop_note("*RSS", Some("1"), false).1);
        for k in crate::hw::INTERESTING_PROPS {
            for v in [Some("0"), Some("1"), None] {
                let (note, warn) = nic_prop_note(k, v, false);
                assert!(!note.is_empty(), "{k} has a note");
                assert!(!warn || k.eq_ignore_ascii_case("*RSS"), "{k}");
                assert!(!note.to_lowercase().contains("ping"), "no ping claims: {k}");
            }
        }
    }
}

/// DNS result column widths (same order as [`DNS_COLUMNS`]).
const DNS_COLS: [Col; 8] = [
    Col::Fixed(22.0),
    table::flex(1.0, 170.0),
    Col::Fixed(70.0),
    Col::Fixed(76.0),
    Col::Fixed(62.0),
    Col::Fixed(44.0),
    Col::Fixed(84.0),
    Col::Fixed(48.0),
];

/// DNS result columns and what each one means.
const DNS_COLUMNS: [(&str, &str); 8] = [
    ("#", ""),
    ("Resolver", ""),
    ("Cached", "Time to answer for a popular site it has probably looked up already. Lower is better."),
    ("Uncached", "Time to answer for a name it has to look up fresh. Lower is better."),
    ("Jitter", "How much the answer time varies. Lower means more consistent."),
    ("Loss", "Share of lookups that got no answer."),
    ("Score", "Combines the columns above. Lower is better."),
    ("", ""),
];
