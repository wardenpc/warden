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
            stat_tile_icon(&mut cols[0], &t, Icon::Optimize, "Tweaks applied", &tweaks, "Performance + network");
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

        // Critical issues, if any (ui/pages/diagnostics.rs).
        let found = self.overview_findings();
        self.alerts_card(ui, &found);

        // Hardware changed since the last start (ui/pages/hw_changes.rs).
        self.hardware_changes_card(ui);

        // Changes Warden applied that no longer hold: one line, to Diagnostics.
        self.drift_line(ui);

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
                "Whether a tweak helps depends on your hardware and games. Apply them from Optimize. \
                 Diagnostics, under Performance, lists everything Warden checked. Revert everything restores what Warden changed.",
            );
        });

        card(ui, &t, |ui| {
            card_title(ui, &t, "What to expect");
            for line in [
                "DNS affects lookup and connection time (launchers, matchmaking, browsing). It does not change in-game ping.",
                "No tweak is guaranteed to raise FPS or lower ping. Results depend on your hardware and games.",
                "Everything is reversible. Original values are backed up before any change.",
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
        let t = self.theme;
        let mut review = false;
        widgets::callout_with(ui, &t, Tone::Warning, None, |ui| {
            header_row(
                ui,
                |ui| {
                    ui.add(egui::Label::new(RichText::new(&text).color(t.text)).truncate());
                },
                |ui| {
                    review = ui
                        .add(small_button(&t, "Review", t.accent))
                        .on_hover_text("Opens Diagnostics: what changed, the likely cause, Re-apply or Forget.")
                        .clicked();
                },
            );
        });
        ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
        if review {
            super::diagnostics::open_finding(ui.ctx(), crate::findings::DRIFT_KEY);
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
        let t = self.theme;
        let mut review = false;
        widgets::callout_with(ui, &t, Tone::Info, None, |ui| {
            header_row(
                ui,
                |ui| {
                    ui.add(egui::Label::new(RichText::new(&text).color(t.text)).truncate()).on_hover_text(&text);
                },
                |ui| {
                    review = ui
                        .add(small_button(&t, "Review", t.accent))
                        .on_hover_text("Opens Diagnostics with each of them expanded: what changed, why it matters and how to put it back.")
                        .clicked();
                },
            );
        });
        ui.add_space(widgets::CARD_GAP - ui.spacing().item_spacing.y);
        if review {
            for k in &keys {
                super::diagnostics::open_finding(ui.ctx(), k);
            }
            self.go_to(Page::Diagnostics);
        }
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
