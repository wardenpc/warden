use eframe::egui::Ui;

use super::super::onboarding::Target;
use super::super::widgets::{self, card, card_title, danger_button, header_row, stat_tile};
use super::super::{Confirm, WardenApp};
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
            self.current_dns.iter().take(2).cloned().collect::<Vec<_>>().join(", ")
        };
        let (ping_value, ping_sub) = ping_tile(live, user_stopped, &self.ping.target());

        ui.columns(3, |cols| {
            stat_tile(&mut cols[0], &t, "TWEAKS APPLIED", &format!("{applied} / {total}"), "Performance + network");
            stat_tile(&mut cols[1], &t, "CURRENT DNS", &dns_label, &dns_sub);
            stat_tile(&mut cols[2], &t, "LIVE PING (ICMP)", &ping_value, &ping_sub);
        });
        // Same rule and gaps as the end of an open section.
        ui.add_space(widgets::SECTION_GAP - ui.spacing().item_spacing.y);
        widgets::divider(ui, &t);
        ui.add_space(widgets::SECTION_GAP - ui.spacing().item_spacing.y);

        // Critical issues, if any (ui/pages/diagnostics.rs).
        self.alerts_card(ui);

        // Hardware changed since the last start (ui/pages/hw_changes.rs).
        self.hardware_changes_card(ui);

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

/// Value and subtitle of the live-ping tile (pure, unit-tested).
fn ping_tile(live: Option<PingStats>, user_stopped: bool, target: &str) -> (String, String) {
    match live {
        Some(s) if s.count > 0 && s.loss_pct < 100.0 => {
            (format!("{:.0} ms", s.avg), format!("to {target} · jitter {:.1} ms · loss {:.0}%", s.jitter, s.loss_pct))
        }
        Some(s) if s.count > 0 => ("n/a".into(), format!("to {target} · no replies")),
        Some(_) => ("n/a".into(), format!("to {target} · measuring…")),
        None if user_stopped => ("n/a".into(), "Stopped · start it on DNS and latency".into()),
        None => ("n/a".into(), "Not measured right now".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(ping_tile(None, true, "x").1, "Stopped · start it on DNS and latency");
    }
}
