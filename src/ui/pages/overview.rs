use eframe::egui::{self, RichText, Ui};

use super::super::icons::Icon;
use super::super::onboarding::Target;
use super::super::widgets::{self, card, card_title, danger_button, header_row, small_button, stat_tile_icon, Tone};
use super::super::{Confirm, WardenApp};
use super::Page;
use crate::net_ping::PingStats;
use crate::tweaks::Status;

impl WardenApp {
    pub(in crate::ui) fn page_overview(&mut self, ui: &mut Ui) {
        let t = self.theme;
        // Corrections count only once Warden applied one: "Applied" for them just
        // means nothing needs correcting.
        let counted: Vec<_> = self
            .tweaks
            .iter()
            .filter(|tw| !crate::corrections::is_correction(tw.id) || self.tweak_has_backup(tw.id))
            .collect();
        let total = counted.len();
        let applied = counted.iter().filter(|tw| self.status_of(tw.id) == Status::Applied).count();
        // Live stats only: a stopped or paused monitor shows no stale numbers.
        let live = self.ping.live_stats();
        let user_stopped = self.ping.user_stopped();
        let dns_label = self.dns_label();
        let dns_sub = if self.current_dns.is_empty() {
            if self.loading_dns { "Active network adapters" } else { "No DNS servers found" }.to_string()
        } else {
            // The first server, and how many more (all of them on hover): two
            // addresses side by side were cut off in a narrow window.
            match self.current_dns.len() - 1 {
                0 => self.current_dns[0].clone(),
                more => format!("{} · +{more} more", self.current_dns[0]),
            }
        };
        let dns_all = self.current_dns.join("\n");
        let (ping_value, ping_sub) = ping_tile(live, user_stopped, &self.ping.target());

        ui.columns(3, |cols| {
            let tweaks = format!("{applied} / {total}");
            stat_tile_icon(&mut cols[0], &t, Icon::Optimize, "Settings already on", &tweaks, "Performance + network");
            let dns = cols[1].scope(|ui| stat_tile_icon(ui, &t, Icon::Network, "Current DNS", &dns_label, &dns_sub));
            if self.current_dns.len() > 1 {
                dns.response.on_hover_text(&dns_all);
            }
            stat_tile_icon(&mut cols[2], &t, Icon::Performance, "Live ping (ICMP)", &ping_value, &ping_sub);
        });
        // Same rule and gaps as the end of an open section.
        ui.add_space(widgets::SECTION_GAP - ui.spacing().item_spacing.y);
        widgets::divider(ui, &t);
        ui.add_space(widgets::SECTION_GAP - ui.spacing().item_spacing.y);

        // A display change that was never confirmed (ui/pages/resolution.rs).
        self.leftover_card(ui, &t);

        // Critical issues, if any (ui/pages/diagnostics.rs).
        let found = self.overview_findings();
        self.alerts_card(ui, &found);

        // Hardware changed since the last start (ui/pages/hw_changes.rs).
        self.hardware_changes_card(ui);

        // Changes Warden applied that no longer hold: one line, to Diagnostics.
        self.drift_line(ui);

        // A laptop on battery: one line.
        self.on_battery_line(ui);

        // The main monitor held back by its cable, port or menu: one line.
        self.main_monitor_line(ui, &found);

        // Memory slower than it could be: one line, to Diagnostics.
        self.slow_memory_line(ui, &found);

        // Windows settings other tools moved from their defaults: one line.
        self.changed_defaults_line(ui, &found);

        // Competitive Readiness (ui/pages/readiness.rs).
        let top = ui.cursor().top();
        self.readiness_section(ui);
        self.tour_mark(ui, Target::Readiness, top);

        let busy = self.busy.is_some();
        card(ui, &t, |ui| {
            // Title and its one action on a single line; the explanation below.
            header_row(
                ui,
                |ui| card_title(ui, &t, "Undo Warden's changes"),
                |ui| {
                    if ui
                        .add_enabled(!busy, danger_button(&t, "Revert everything"))
                        .on_disabled_hover_text("Another action is running")
                        .clicked()
                    {
                        self.confirm = Some(Confirm::RevertAll);
                    }
                },
            );
            widgets::muted(
                ui,
                &t,
                "Revert everything puts back the settings Warden changed. You see what it will do and confirm first. \
                 Apps you removed have to be reinstalled.",
            );
        });

        card(ui, &t, |ui| {
            card_title(ui, &t, "What to expect");
            for line in [
                "DNS affects lookup and connection time (launchers, matchmaking, browsing). It does not change in-game ping.",
                "No tweak is guaranteed to raise FPS or lower ping. Results depend on your hardware and games.",
                "Settings changes can be undone: the original values are backed up first. Apps you remove in Debloat have to be reinstalled.",
                "Warden never reads or writes game memory, opens game processes, or installs drivers. This keeps anti-cheat compatibility risk low, but no tool can guarantee compatibility.",
            ] {
                widgets::bullet(ui, &t, line, t.text_muted);
            }
        });
    }
}

impl WardenApp {
    /// One line when changes Warden applied no longer hold, with Review
    /// (the finding on Diagnostics, opened). Nothing when there are none.
    fn drift_line(&mut self, ui: &mut Ui) {
        let Some(text) = self.drift_now().and_then(|r| drift_summary(&r)) else { return };
        let hover = "Opens Diagnostics: what changed, the likely cause, Re-apply or Forget.";
        let review = review_line(ui, &self.theme, Tone::Warning, &text, hover);
        if review {
            super::diagnostics::open_finding(ui.ctx(), crate::findings::DRIFT_KEY);
            self.go_to(Page::Diagnostics);
        }
    }
}

impl WardenApp {
    /// One line while a laptop runs on battery: games lose far more there than
    /// any setting gives back.
    fn on_battery_line(&self, ui: &mut Ui) {
        let Some(d) = self.intel.data.as_deref() else { return };
        let i = &d.inventory;
        let handheld = crate::knowledge::handheld::identify(
            i.system_maker.as_deref(),
            i.system_model.as_deref(),
            i.board_maker.as_deref(),
            i.board_model.as_deref(),
        );
        let Some(text) = on_battery_text(d.facts.is_laptop(), handheld.is_some(), crate::hw::on_ac_now()) else {
            return;
        };
        widgets::callout(ui, &self.theme, Tone::Info, None, text);
        ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
    }

    /// One line when the main monitor can't reach its refresh rate or hangs on
    /// the motherboard's video output, with Review (that finding on
    /// Diagnostics). Other monitors stay on Diagnostics only.
    fn main_monitor_line(&mut self, ui: &mut Ui, found: &crate::findings::Findings) {
        let Some(monitors) = self.intel.data.as_deref().map(|d| d.platform.monitors.as_slice()) else { return };
        // The displays are read more often than the hardware: after a cable or
        // dock change the older reading is dropped until the next full one.
        let live = self.display_report().filter(|_| crate::util::test_hardware().is_none());
        if live.is_some_and(|r| !same_main_monitor(monitors, r)) {
            return;
        }
        let Some(main) = monitors.iter().find(|m| m.primary) else { return };
        let own = crate::findings::hardware::monitor_caps(main);
        let Some((key, text)) = main_monitor_summary(found, main, own.as_ref()) else { return };
        let hover = "Opens Diagnostics: what Warden read, the likely cause and what to try.";
        if review_line(ui, &self.theme, Tone::Warning, &text, hover) {
            super::diagnostics::open_finding(ui.ctx(), &key);
            self.go_to(Page::Diagnostics);
        }
    }
}

impl WardenApp {
    /// One line when the memory runs below its rating or in one channel, with
    /// Review (Diagnostics, those findings opened). Nothing when neither.
    fn slow_memory_line(&mut self, ui: &mut Ui, found: &crate::findings::Findings) {
        let keys: Vec<String> = found.slow_memory().map(|f| f.key.clone()).collect();
        let Some(text) = slow_memory_summary(&keys) else { return };
        let hover = "Opens Diagnostics: what Warden read, what it costs and what to do.";
        if review_line(ui, &self.theme, Tone::Warning, text, hover) {
            for k in &keys {
                super::diagnostics::open_finding(ui.ctx(), k);
            }
            self.go_to(Page::Diagnostics);
        }
    }
}

impl WardenApp {
    /// One line when Diagnostics found Windows settings away from their
    /// defaults, with Review (Diagnostics, those findings opened). Nothing
    /// when there are none.
    fn changed_defaults_line(&mut self, ui: &mut Ui, found: &crate::findings::Findings) {
        let keys: Vec<String> = found.changed_from_defaults().map(|f| f.key.clone()).collect();
        let Some(text) = changed_defaults_summary(keys.len()) else { return };
        let hover =
            "Opens Diagnostics with each of them expanded: what changed, why it matters and how to put it back.";
        let review = review_line(ui, &self.theme, Tone::Info, &text, hover);
        if review {
            for k in &keys {
                super::diagnostics::open_finding(ui.ctx(), k);
            }
            self.go_to(Page::Diagnostics);
        }
    }
}

/// A callout of one line with a Review button. True when it was pressed.
fn review_line(ui: &mut Ui, t: &super::super::theme::Theme, tone: Tone, text: &str, hover: &str) -> bool {
    let mut review = false;
    widgets::callout_with(ui, t, tone, None, |ui| {
        widgets::list_row(
            ui,
            |ui| {
                ui.add(egui::Label::new(RichText::new(text).color(t.text)).wrap());
            },
            |ui| review = ui.add(small_button(t, "Review", t.accent)).on_hover_text(hover).clicked(),
        );
    });
    ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
    review
}

/// Pure: the Overview line for a laptop on battery. Handhelds are left out:
/// playing on battery is what they're for.
fn on_battery_text(laptop: Option<bool>, handheld: bool, on_ac: Option<bool>) -> Option<&'static str> {
    (laptop == Some(true) && !handheld && on_ac == Some(false)).then_some(
        "This laptop runs on battery, which can cost games a large part of their frame rate. Plug in the charger it \
         came with before you play or test anything.",
    )
}

/// Pure: the newer display reading still shows the same main monitor, on the
/// same adapter and with the same fastest rate.
fn same_main_monitor(monitors: &[crate::platform::MonitorCaps], live: &crate::display::DisplayReport) -> bool {
    let top = |rates: &[f64]| rates.iter().copied().fold(0.0, f64::max).round();
    let (Some(m), Some(l)) = (monitors.iter().find(|m| m.primary), live.primary()) else { return false };
    m.label == crate::display::monitor_label(l) && m.adapter == l.adapter && top(&m.offered) == top(&l.refresh_rates)
}

/// Pure: the Overview line for the main monitor, and the finding it opens.
/// The wrong port comes first: it also explains a lower rate. `own` is the
/// finding for this very monitor: two of the same model share a key.
fn main_monitor_summary(
    found: &crate::findings::Findings,
    main: &crate::platform::MonitorCaps,
    own: Option<&crate::findings::Finding>,
) -> Option<(String, String)> {
    use crate::findings::hardware::{gpu_kind, GpuKind};
    let listed = |key: &str| {
        found.items.iter().find(|f| f.key == key && f.severity == crate::findings::Severity::NeedsAttention)
    };
    let on_board = main.adapter.as_deref().is_some_and(|a| gpu_kind(a) == GpuKind::Integrated);
    if let Some(f) = listed("hw:monitor_igpu").filter(|_| on_board) {
        let text =
            "Your main monitor seems to be plugged into the motherboard instead of the graphics card, which slows \
                    games down.";
        return Some((f.key.clone(), text.into()));
    }
    let f = own.filter(|f| f.severity == crate::findings::Severity::NeedsAttention && listed(&f.key).is_some())?;
    Some((
        f.key.clone(),
        format!(
            "Main monitor: {} This can come from the cable, an adapter, the port, the driver or the monitor's menu.",
            f.found
        ),
    ))
}

/// Pure: the Overview line for slow memory.
fn slow_memory_summary(keys: &[String]) -> Option<&'static str> {
    let has = |k: &str| keys.iter().any(|x| x == k);
    match (has("hw:mem_speed"), has("hw:mem_channels")) {
        (true, true) => {
            Some("Memory runs below its rated speed and in one channel, which can cost frame rate in CPU-heavy games.")
        }
        (true, false) => Some("Memory runs below its rated speed, which can cost frame rate in CPU-heavy games."),
        (false, true) => Some("Memory runs in one channel, which can cost frame rate in CPU-heavy games."),
        (false, false) => None,
    }
}

/// Pure: the Overview line for Windows settings away from their defaults.
/// It never claims which program changed them.
fn changed_defaults_summary(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some(
            "1 Windows setting differs from Windows' default, often left by another optimizer or debloat tool.".into(),
        ),
        n => Some(format!(
            "{n} Windows settings differ from Windows' defaults, often left by other optimizers or debloat tools."
        )),
    }
}

/// Pure: the Overview line for changes that no longer hold, or None.
/// "Undone by Windows or a driver update" only when that is the likely cause
/// of every one of them.
fn drift_summary(r: &crate::drift::Report) -> Option<String> {
    use crate::drift::Cause;
    let n = r.items.len();
    if n == 0 {
        return None;
    }
    let updates = r.items.iter().all(|d| !matches!(d.cause, Cause::Outside | Cause::Unknown));
    let count = if n == 1 { "1 change".to_string() } else { format!("{n} changes") };
    Some(if updates {
        format!(
            "{count} you applied with Warden {} undone by a Windows or driver update",
            if n == 1 { "was" } else { "were" }
        )
    } else {
        format!("{count} you applied with Warden {} no longer in place", if n == 1 { "is" } else { "are" })
    })
}

/// Value and subtitle of the live-ping tile (pure, unit-tested).
fn ping_tile(live: Option<PingStats>, user_stopped: bool, target: &str) -> (String, String) {
    match live {
        Some(s) if s.count > 0 && s.loss_pct < 100.0 => {
            (format!("{:.0} ms", s.avg), format!("to {target} · jitter {:.1} ms · loss {:.0}%", s.jitter, s.loss_pct))
        }
        Some(s) if s.count > 0 => ("n/a".into(), format!("to {target} · no replies")),
        Some(_) => ("n/a".into(), format!("to {target} · measuring…")),
        None if user_stopped => ("Off".into(), "Start it on DNS and latency".into()),
        None => ("n/a".into(), "Not measured right now".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_defaults_line_counts_and_never_names_a_program() {
        assert_eq!(changed_defaults_summary(0), None);
        let one = changed_defaults_summary(1).unwrap();
        assert!(one.starts_with("1 Windows setting differs"), "{one}");
        let three = changed_defaults_summary(3).unwrap();
        assert!(three.starts_with("3 Windows settings differ"), "{three}");
        assert!(!three.to_lowercase().contains("warden"), "{three}");
    }

    #[test]
    fn ping_tile_never_shows_stale_values() {
        let s = PingStats { count: 10, avg: 12.4, jitter: 1.3, loss_pct: 10.0, ..Default::default() };
        assert_eq!(
            ping_tile(Some(s), false, "1.1.1.1"),
            ("12 ms".into(), "to 1.1.1.1 · jitter 1.3 ms · loss 10%".into())
        );
        let lost = PingStats { count: 4, loss_pct: 100.0, ..Default::default() };
        assert_eq!(ping_tile(Some(lost), false, "x").0, "n/a");
        assert_eq!(ping_tile(Some(PingStats::default()), false, "x").1, "to x · measuring…");
        assert_eq!(ping_tile(None, false, "x"), ("n/a".into(), "Not measured right now".into()));
        assert_eq!(ping_tile(None, true, "x"), ("Off".into(), "Start it on DNS and latency".into()));
    }

    #[test]
    fn main_monitor_line_leaves_other_monitors_out() {
        use crate::findings::{Findings, Severity};
        let finding = |key: &str, severity| {
            let mut f = crate::findings::hardware::base_finding("x", crate::findings::Area::Display, "t", severity);
            f.key = key.into();
            f.found = "The monitor advertises 240 Hz at 2560x1440, but Windows offers at most 144 Hz.".into();
            f
        };
        let all = |items| Findings { items, ..Default::default() };
        let card = "NVIDIA GeForce RTX 4070";
        let monitor = |label: &str, primary, adapter: &str| crate::platform::MonitorCaps {
            label: label.into(),
            primary,
            duplicated: false,
            adapter: Some(adapter.into()),
            connection: Some("DisplayPort".into()),
            resolution: Some((2560, 1440)),
            native: Some((2560, 1440)),
            refresh_hz: Some(144.0),
            offered: vec![60.0, 144.0],
            bits_per_color: None,
            edid: Err("not read".into()),
        };
        let main = [monitor("Main", true, card), monitor("Side", false, card)];
        let limited = all(vec![finding("hw:monitor:Main", Severity::NeedsAttention)]);
        let bad = finding("hw:monitor:Main", Severity::NeedsAttention);
        let good = finding("hw:monitor:Main", Severity::Healthy);
        let (key, text) = main_monitor_summary(&limited, &main[0], Some(&bad)).unwrap();
        assert_eq!(key, "hw:monitor:Main");
        assert!(text.starts_with("Main monitor:") && text.contains("240 Hz"), "{text}");
        assert_eq!(main_monitor_summary(&limited, &main[0], None), None);
        // Two of the same model: the listed one is the other monitor's.
        assert_eq!(main_monitor_summary(&limited, &main[0], Some(&good)), None);
        // Not in the list (anymore): no line either.
        assert_eq!(main_monitor_summary(&all(vec![]), &main[0], Some(&bad)), None);
        let wrong_port = all(vec![finding("hw:monitor_igpu", Severity::NeedsAttention)]);
        let on_board = monitor("Main", true, "Intel(R) UHD Graphics 770");
        assert!(main_monitor_summary(&wrong_port, &on_board, None).unwrap().1.contains("motherboard"));
        assert_eq!(main_monitor_summary(&wrong_port, &main[0], None), None);

        // A newer display reading with another cable, port or monitor.
        let live = |label: &str, adapter: &str, rates: &[f64]| crate::display::DisplayReport {
            monitors: vec![crate::display::Monitor {
                friendly_name: Some(label.into()),
                primary: true,
                adapter: Some(adapter.into()),
                refresh_rates: rates.to_vec(),
                ..Default::default()
            }],
            errors: vec![],
        };
        assert!(same_main_monitor(&main, &live("Main", card, &[60.0, 143.98])));
        assert!(!same_main_monitor(&main, &live("Main", card, &[60.0, 240.0])));
        assert!(!same_main_monitor(&main, &live("Other", card, &[60.0, 144.0])));
        assert!(!same_main_monitor(&main, &live("Main", "Intel(R) UHD Graphics 770", &[60.0, 144.0])));
    }

    #[test]
    fn battery_line_only_for_a_laptop_on_battery() {
        assert!(on_battery_text(Some(true), false, Some(false)).unwrap().contains("charger"));
        for (laptop, handheld, on_ac) in
            [(Some(true), false, Some(true)), (Some(true), false, None), (Some(false), false, Some(false))]
        {
            assert_eq!(on_battery_text(laptop, handheld, on_ac), None);
        }
        assert_eq!(on_battery_text(Some(true), true, Some(false)), None, "handhelds are made for it");
    }

    #[test]
    fn slow_memory_line_names_what_is_slow() {
        let line = |keys: &[&str]| slow_memory_summary(&keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        assert_eq!(line(&[]), None);
        assert!(line(&["hw:mem_speed"]).unwrap().contains("rated speed"));
        assert!(line(&["hw:mem_channels"]).unwrap().contains("one channel"));
        let both = line(&["hw:mem_channels", "hw:mem_speed"]).unwrap();
        assert!(both.contains("rated speed") && both.contains("one channel"));
    }

    #[test]
    fn drift_line_only_when_something_changed_and_never_overstates_the_cause() {
        use crate::drift::{Cause, Drifted, Report};
        let item = |id: &str, cause: Cause| Drifted { id: id.into(), partial: false, cause, since: 0 };
        assert_eq!(drift_summary(&Report { holding: 3, ..Default::default() }), None);
        let update = Cause::CumulativeUpdate { from: "a".into(), to: "b".into() };
        let net = Cause::NetworkDriver { adapters: vec!["x".into()] };
        let r = Report { items: vec![item("game_mode", update), item("nic_im_off", net)], ..Default::default() };
        assert_eq!(
            drift_summary(&r).unwrap(),
            "2 changes you applied with Warden were undone by a Windows or driver update"
        );
        let r = Report { items: vec![item("game_mode", Cause::Outside)], ..Default::default() };
        assert_eq!(drift_summary(&r).unwrap(), "1 change you applied with Warden is no longer in place");
    }
}
