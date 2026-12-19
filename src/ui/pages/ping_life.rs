//! Ping monitor lifecycle hooks, called
//! from WardenApp::new, page navigation and window visibility changes.
//!
//! Behaviour (docs/design/v0.4-features.md section 3): the monitor runs only while
//! Overview or DNS and latency is shown AND the window is visible AND the user has not
//! pressed Stop. It stops on leaving those pages, when minimised and when
//! hidden to the tray, and resumes when the conditions hold again. The tray
//! never starts it: restoring the window only reports "visible", and the same
//! rule decides. The decision itself is `net_ping::decide` (pure, unit-tested);
//! its inputs (window visibility, user stop) live in `PingMonitor`.

use super::super::WardenApp;
use super::Page;

/// Pages that show live latency.
pub(in crate::ui) fn is_ping_page(page: Page) -> bool {
    matches!(page, Page::Overview | Page::Latency)
}

impl WardenApp {
    /// App start (called once from WardenApp::new). The window is assumed
    /// visible until the first visibility change is reported.
    pub(in crate::ui) fn ping_app_started(&mut self) {
        self.ping.set_window_visible(true);
        self.ping_sync(self.page);
    }

    /// Navigated to `page` (after the page changed).
    pub(in crate::ui) fn ping_page_entered(&mut self, page: Page) {
        self.ping_sync(page);
    }

    /// Navigated away from `page`. `go_to` always calls `ping_page_entered`
    /// right after this, and the decision is made there: that way moving
    /// between Overview and Network keeps the current run (and its samples)
    /// instead of stopping and restarting the worker.
    pub(in crate::ui) fn ping_page_left(&mut self, page: Page) {
        let _ = page;
    }

    /// Window became visible (true) or minimised / hidden to tray (false).
    pub(in crate::ui) fn ping_visibility(&mut self, visible: bool) {
        self.ping.set_window_visible(visible);
        self.ping_sync(self.page);
    }

    /// Start or pause the monitor for `page` per the lifecycle rule.
    fn ping_sync(&mut self, page: Page) {
        if crate::ui::READS_OFF {
            return;
        }
        let c = self.ctx.clone();
        self.ping.sync_lifecycle(is_ping_page(page), move || c.request_repaint());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_overview_and_network_show_ping() {
        assert!(is_ping_page(Page::Overview));
        assert!(is_ping_page(Page::Latency));
        for p in Page::ALL {
            if !matches!(p, Page::Overview | Page::Latency) {
                assert!(!is_ping_page(p), "{p:?}");
            }
        }
    }
}
