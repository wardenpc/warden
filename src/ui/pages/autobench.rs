//! Benchmarks page: "Automatic recording" (0.9.0, hidden preview).
//!
//! Compiled only into `test-instance` builds and shown only with
//! `WARDEN_DEV_DEMO=autobench`. It shows whether a PresentMon the user
//! installed was found (Intel's folder, or a file the user picks) and what
//! Warden makes of it ([`presentmon::Verdict`]): only an exact build on
//! Warden's tested list is usable, and the list ships empty until a build
//! passes the anti-cheat test. Recording itself is not built: the Record
//! button stays disabled. Nothing here runs PresentMon or touches a game.

use std::sync::{Arc, Mutex};

use eframe::egui::{RichText, Ui};

use super::super::widgets::{self, card, card_title, header_row, primary_button, secondary_button, Tone};
use super::super::WardenApp;
use crate::bench::presentmon::{self, Found};

const RECORD_LATER: &str = "Coming in a later build, pending anti-cheat testing.";

#[derive(Default)]
struct Slot {
    checking: bool,
    /// Intel's install folder: None until checked, then what was found there.
    installed: Option<Option<Found>>,
    /// A file the user chose (held for this run only; nothing is saved).
    picked: Option<Found>,
    picking: bool,
}

#[derive(Default)]
pub(in crate::ui) struct AutoState {
    requested: bool,
    slot: Arc<Mutex<Slot>>,
}

fn lock(m: &Mutex<Slot>) -> std::sync::MutexGuard<'_, Slot> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl WardenApp {
    pub(in crate::ui) fn autobench_card(&mut self, ui: &mut Ui) {
        if !super::super::devtools::demo("autobench") {
            return;
        }
        let t = self.theme;
        let slot = self.benchp.auto.slot.clone();
        if !self.benchp.auto.requested {
            self.benchp.auto.requested = true;
            lock(&slot).checking = true;
            let s = slot.clone();
            let ctx = ui.ctx().clone();
            let spawned = std::thread::Builder::new().name("presentmon-detect".into()).spawn(move || {
                let found = presentmon::detect_installed();
                let dev_pick = super::super::devtools::presentmon_file().map(|p| presentmon::check_file(&p));
                let mut g = lock(&s);
                g.installed = Some(found);
                if dev_pick.is_some() {
                    g.picked = dev_pick;
                }
                g.checking = false;
                ctx.request_repaint();
            });
            if spawned.is_err() {
                let mut g = lock(&slot);
                g.installed = Some(None);
                g.checking = false;
            }
        }
        let (checking, picking, shown) = {
            let g = lock(&slot);
            let shown =
                g.picked.clone().map(|f| (f, true)).or_else(|| g.installed.clone().flatten().map(|f| (f, false)));
            (g.checking, g.picking, shown)
        };
        let usable = shown.as_ref().is_some_and(|(f, _)| f.verdict.usable());
        let mut pick = false;

        card(ui, &t, |ui| {
            header_row(
                ui,
                |ui| {
                    card_title(ui, &t, "Automatic recording");
                    widgets::tag(ui, &t, "Preview");
                },
                |ui| {
                    ui.add_enabled(false, primary_button(&t, "Record")).on_disabled_hover_text(RECORD_LATER);
                    let r = ui
                        .add_enabled(!picking, secondary_button(&t, "Choose PresentMon…"))
                        .on_hover_text("Choose Intel's PresentMon console app (PresentMon-<version>-x64.exe). Warden checks its signature and fingerprint; it doesn't run it.");
                    if r.clicked() {
                        pick = true;
                    }
                },
            );
            widgets::note(
                ui,
                &t,
                "Warden will record frame times with Intel's PresentMon, which you install yourself. Warden never ships or \
                 downloads it, and it reads Windows' frame-timing events; it doesn't touch the game.",
            );
            if checking {
                widgets::loading_line(ui, &t, "Looking for PresentMon…");
            } else if picking {
                widgets::loading_line(ui, &t, "Waiting for you to choose a file…");
            } else {
                match &shown {
                    None => {
                        ui.add_enabled_ui(false, |ui| {
                            ui.label(presentmon::Verdict::NotFound.text());
                        });
                        not_found_links(ui);
                    }
                    Some((f, picked)) => {
                        let tone = if usable { Tone::Success } else { Tone::Warning };
                        let title = if usable { "PresentMon found" } else { "This PresentMon can't be used" };
                        widgets::callout(ui, &t, tone, Some(title), &f.verdict.text());
                        let source = if *picked { "Chosen file" } else { "Installed at" };
                        widgets::note(ui, &t, format!("{source}: {}", f.path.display()));
                        if let Some(sha) = &f.sha256 {
                            widgets::note(ui, &t, format!("Fingerprint (SHA-256): {sha}"));
                        }
                        if usable {
                            widgets::note(
                                ui,
                                &t,
                                "Warden copies it into a protected folder in Program Files, checks the copy again, \
                                 and only ever runs that copy.",
                            );
                        }
                        if !usable {
                            not_found_links(ui);
                        }
                    }
                }
            }
            widgets::note(ui, &t, RECORD_LATER);
            widgets::note(ui, &t, "Importing CSV files you recorded yourself keeps working as before.");
        });

        if pick {
            lock(&slot).picking = true;
            let s = slot.clone();
            let ctx = ui.ctx().clone();
            let spawned = std::thread::Builder::new().name("presentmon-pick".into()).spawn(move || {
                let chosen = crate::util::pick_open_file(
                    "Choose Intel's PresentMon console app",
                    &[("PresentMon console (PresentMon-*.exe)", "PresentMon-*.exe"), ("Programs (*.exe)", "*.exe")],
                );
                let found = chosen.map(|p| presentmon::check_file(&p));
                let mut g = lock(&s);
                if found.is_some() {
                    g.picked = found;
                }
                g.picking = false;
                ctx.request_repaint();
            });
            if spawned.is_err() {
                lock(&slot).picking = false;
            }
        }
    }
}

fn not_found_links(ui: &mut Ui) {
    ui.horizontal_wrapped(|ui| {
        ui.hyperlink_to(RichText::new("Intel's PresentMon page").size(widgets::NOTE_SIZE), presentmon::INTEL_PAGE)
            .on_hover_text(presentmon::INTEL_PAGE);
    });
}
