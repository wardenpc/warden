//! System > BIOS guide. Advice only: Warden never changes BIOS or UEFI
//! settings and never updates firmware (see `crate::bios_guide`).

use eframe::egui::{self, RichText, Ui};

use super::super::theme::Theme;
use super::super::widgets::{self, card, card_title, Tone};
use super::super::WardenApp;
use super::system::{prop_row, row_rule};
use crate::bios_guide::{self, Advice, Class, Evidence, OemVerified, Status, Verified};
use crate::firmware::FirmwareType;

const ADVICE_ONLY: &str = "Warden never changes BIOS settings and never updates firmware. This page explains \
                           settings for the hardware Windows reports; you decide, and you make any change yourself \
                           in the BIOS.";

/// Microsoft's documented route into the firmware settings from Windows.
const WINDOWS_ROUTE: &str = "Settings > System > Recovery > Advanced startup > Restart now, then \
                             Troubleshoot > Advanced options > UEFI Firmware Settings > Restart. Save your work \
                             first.";

/// Windows offers UEFI Firmware Settings only when it started in UEFI mode.
const LEGACY_ROUTE: &str = "Windows started in legacy (CSM) mode, so its Advanced startup menu may not offer UEFI \
                            Firmware Settings. Restart and press the start-up key instead.";

fn windows_route(firmware: Option<FirmwareType>) -> &'static str {
    match firmware {
        Some(FirmwareType::Bios) => LEGACY_ROUTE,
        _ => WINDOWS_ROUTE,
    }
}

impl WardenApp {
    pub(in crate::ui) fn page_bios_guide(&mut self, ui: &mut Ui) {
        let t = self.theme;
        let intel = self.intel.data.clone();
        widgets::callout(ui, &t, Tone::Info, Some("Advice only"), ADVICE_ONLY);
        ui.add_space(widgets::SECTION_GAP);
        let Some(snap) = intel.as_deref() else {
            card(ui, &t, |ui| {
                if let Some(e) = &self.intel.error {
                    widgets::error_line(ui, &t, e, "Press Refresh above to try again.");
                } else if self.intel.loading {
                    widgets::loading_line(ui, &t, "Reading hardware…");
                } else {
                    widgets::muted(ui, &t, "Not loaded yet. Press Refresh above to read it.");
                }
            });
            return;
        };
        #[allow(unused_mut)]
        let mut input = bios_guide::input(snap);
        // Test builds only (WARDEN_DEV_DEMO=bios): show a known board on a PC
        // without one (the Sandbox), so the page can be checked on screen.
        #[cfg(feature = "test-instance")]
        if super::super::devtools::demo("bios") {
            input.board_maker = Some("Micro-Star International Co., Ltd.");
            input.board_model = Some("PRO B650M-A WIFI (MS-7D77)");
            input.memory = Some((4800, Some(6000)));
            input.gpu = Some(("AMD Radeon RX 9070 XT", crate::knowledge::gpu::lookup(0x1002, 0x7550)));
            input.laptop = Some(false);
        }
        let catalogue = crate::knowledge::catalogue::active();
        let guide = bios_guide::build(&catalogue, &input);

        let row = |ui: &mut Ui, first: &mut bool, label: &str, value: &str| {
            if !std::mem::take(first) {
                row_rule(ui, &t);
            }
            prop_row(ui, &t, label, |ui| {
                ui.label(RichText::new(value).color(t.text));
            });
        };

        let top = ui.cursor().top();
        card(ui, &t, |ui| {
            card_title(ui, &t, "This PC");
            let inv = &snap.inventory;
            widgets::prop_group(ui, &t, |ui| {
                let first = &mut true;
                let na = || "Unavailable".to_string();
                let board = match (input.board_maker, input.board_model) {
                    (Some(m), Some(b)) => format!("{m} {b}"),
                    _ => inv.board.clone().unwrap_or_else(na),
                };
                row(ui, first, "Board", &board);
                let platform = match guide.platform {
                    Some(bios_guide::Platform::Am5) => "AMD AM5",
                    Some(bios_guide::Platform::Am4) => "AMD AM4",
                    Some(bios_guide::Platform::Lga1700) => "Intel LGA1700",
                    Some(bios_guide::Platform::Lga1851) => "Intel LGA1851",
                    None => "Unknown",
                };
                row(ui, first, "Platform", platform);
                let bios = match (&inv.bios_version, &inv.bios_date) {
                    (Some(v), Some(d)) => format!("{v} ({d})"),
                    (Some(v), None) => v.clone(),
                    _ => na(),
                };
                row(ui, first, "BIOS", &bios);
                row(ui, first, "Processor", &snap.facts.cpu.as_ref().map(|c| c.model.clone()).unwrap_or_else(na));
                let mem = match input.memory {
                    Some((run, Some(r))) => format!("Runs at {run} MT/s, rated {r} MT/s"),
                    Some((run, None)) => format!("Runs at {run} MT/s, rating unknown"),
                    None => na(),
                };
                row(ui, first, "Memory", &mem);
                row(ui, first, "Graphics", &input.gpu.map(|(n, _)| n.to_string()).unwrap_or_else(na));
                let boot = match input.firmware {
                    Some(crate::firmware::FirmwareType::Uefi) => "UEFI",
                    Some(crate::firmware::FirmwareType::Bios) => "Legacy BIOS (CSM)",
                    None => "Unavailable",
                };
                row(ui, first, "Boot mode", boot);
                let sb = match input.secure_boot {
                    Some(true) => "On",
                    Some(false) => "Off",
                    None => "Unavailable",
                };
                row(ui, first, "Secure Boot", sb);
            });
            if let Some(why) = &guide.limited {
                widgets::callout(ui, &t, Tone::Warning, None, why);
            }
            // Board or processor changed since the last start: the guide above
            // and below already describes the new hardware; say so.
            if !guide.changes.is_empty() {
                widgets::callout_with(ui, &t, Tone::Info, Some("Hardware changed"), |ui| {
                    for note in &guide.changes {
                        widgets::bullet_text(ui, RichText::new(note).color(t.text), t.info);
                    }
                });
            }
        });
        self.tour_mark(ui, super::super::onboarding::Target::BiosGuide, top);

        card(ui, &t, |ui| {
            card_title(ui, &t, "Before you change anything");
            for line in [
                "If your drive is encrypted (BitLocker or Device encryption), have the recovery key before \
                 changing firmware settings: turning Secure Boot, the TPM or CSM on or off, or updating the BIOS, \
                 can make Windows ask for it. If you signed in with a Microsoft account, the key is at \
                 account.microsoft.com/devices/recoverykey. Settings > Privacy & security > Device encryption, or \
                 BitLocker in Control Panel, shows whether the drive is encrypted.",
                "Save a BIOS profile or photograph each page you change, so you can put it back.",
                "Change one thing at a time and use the PC normally for a while before the next change.",
            ] {
                widgets::bullet(ui, &t, line, t.text_muted);
            }
        });

        card(ui, &t, |ui| {
            card_title(ui, &t, "Getting into the BIOS and back to safe settings");
            let manual = widgets::prop_group(ui, &t, |ui| {
                let first = &mut true;
                row(ui, first, "From Windows", windows_route(input.firmware));
                match guide.keys {
                    Some(k) => {
                        row(ui, first, "At start-up", &k.enter);
                        row(ui, first, "Safe settings", &k.defaults);
                        row(ui, first, "Save a profile", &k.profile);
                    }
                    None if guide.handheld.is_some() => {
                        let maker = guide.handheld.map_or("the maker", |h| h.maker);
                        row(
                            ui,
                            first,
                            "At start-up",
                            &format!(
                                "Handhelds use a button combination instead of a key; {maker}'s support page or \
                                 manual for this model shows it."
                            ),
                        );
                    }
                    None => {
                        match guide.oem {
                            Some(o) if o.verified == OemVerified::Unverified => {
                                // The key, then an "Unverified" badge and why.
                                if !std::mem::take(first) {
                                    row_rule(ui, &t);
                                }
                                prop_row(ui, &t, "At start-up", |ui| {
                                    ui.label(RichText::new(&o.enter).color(t.text));
                                    ui.horizontal_top(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        widgets::status_badge(ui, &t, "Unverified", Tone::Warning);
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(format!(
                                                    "Warden saw this only in a summary of {}'s support page, not in \
                                                 the page itself; the start screen shows the right key.",
                                                    o.maker
                                                ))
                                                .size(widgets::NOTE_SIZE)
                                                .color(t.text_muted),
                                            )
                                            .wrap(),
                                        );
                                    });
                                });
                            }
                            Some(o) => row(ui, first, "At start-up", &o.enter),
                            None => row(
                                ui,
                                first,
                                "At start-up",
                                "Press the key shown on the start screen (often Delete or F2).",
                            ),
                        }
                        row(ui, first, "Safe settings", "Load Optimized Defaults (the name varies by maker).");
                    }
                }
                let (cmos, manual) = match guide.board {
                    Some(b) => (b.clear_cmos.as_str(), Some(b.url.as_str())),
                    None if guide.handheld.is_some() => {
                        ("The maker's support page or manual for this model shows how to reset its BIOS.", None)
                    }
                    None => (
                        "Your board's manual shows how: a jumper or button, or on some boards removing the battery, \
                     with the PC switched off and unplugged.",
                        None,
                    ),
                };
                row(
                    ui,
                    first,
                    "If it won't start",
                    "The BIOS usually goes back to safe settings by itself after a few failed starts.",
                );
                if let Some(s) = guide.board.and_then(|b| b.safe_boot.as_deref()) {
                    row(ui, first, "Safe Boot jumper", s);
                }
                row(ui, first, "Clear CMOS", cmos);
                if let Some(f) = guide.board.and_then(|b| b.flashback.as_deref()) {
                    row(ui, first, "BIOS Flashback", f);
                }
                manual
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.hyperlink_to(
                    RichText::new("Microsoft: Windows startup settings").size(widgets::NOTE_SIZE),
                    "https://support.microsoft.com/en-us/windows/windows-startup-settings-1af6ec8c-4d4a-4b23-adb7-e76eef0b847f",
                );
                if let Some(k) = guide.keys {
                    ui.hyperlink_to(RichText::new("BIOS manual").size(widgets::NOTE_SIZE), &k.url).on_hover_text(&k.url);
                }
                if let Some(url) = manual {
                    ui.hyperlink_to(RichText::new("Board manual").size(widgets::NOTE_SIZE), url).on_hover_text(url);
                }
                if let Some(h) = guide.handheld {
                    if let Some(url) = h.support_url {
                        ui.hyperlink_to(RichText::new(format!("{} support page", h.maker)).size(widgets::NOTE_SIZE), url)
                            .on_hover_text(url);
                    }
                    let amd = crate::knowledge::handheld::AMD_HANDHELD_NOTE;
                    ui.hyperlink_to(RichText::new("AMD: drivers for handhelds").size(widgets::NOTE_SIZE), amd)
                        .on_hover_text(amd);
                }
                if let Some(o) = guide.oem {
                    for url in &o.urls {
                        ui.hyperlink_to(RichText::new(format!("{} support page", o.maker)).size(widgets::NOTE_SIZE), url)
                            .on_hover_text(url);
                    }
                }
            });
            if guide.keys.is_some() {
                widgets::note(
                    ui,
                    &t,
                    "From the maker's manuals. Names and places can differ with your BIOS version; most BIOSes \
                     have a search.",
                );
            }
        });

        for (n, a) in guide.advice.iter().enumerate() {
            advice_card(ui, &t, a, guide.vendor.map(|v| v.name()), n);
        }
        // Footer: where the facts above come from.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.label(widgets::overline_text(&t, "Hardware knowledge catalogue"));
            widgets::note(ui, &t, format!("{}.", catalogue.describe()))
                .on_hover_text("Settings > Hardware knowledge shows the catalogue in use and its online updates.");
        });
    }
}

fn class_tone(c: Class) -> Tone {
    match c {
        Class::Recommended => Tone::Success,
        Class::Optional => Tone::Info,
        Class::Advanced => Tone::Warning,
        Class::LeaveAsIs => Tone::Neutral,
    }
}

fn evidence_tone(e: Evidence) -> Tone {
    match e {
        Evidence::Official => Tone::Info,
        Evidence::IndependentMeasurement => Tone::Success,
        Evidence::Community => Tone::Neutral,
        Evidence::Experimental => Tone::Warning,
    }
}

fn evidence_hint(e: Evidence) -> &'static str {
    match e {
        Evidence::Official => "The maker's own documentation",
        Evidence::IndependentMeasurement => "Measured by an independent reviewer or lab",
        Evidence::Community => "Reports from users or the press, not a controlled measurement",
        Evidence::Experimental => "Untested or disputed; for information only",
    }
}

fn status_parts(s: &Status) -> (&'static str, Tone, &str) {
    match s {
        Status::Suggested(w) => ("Worth considering", Tone::Info, w),
        Status::AlreadySet(w) => ("Already set", Tone::Success, w),
        Status::Keep(w) => ("Keep as it is", Tone::Neutral, w),
        Status::Unknown(w) => ("Check yourself", Tone::Muted, w),
    }
}

fn advice_card(ui: &mut Ui, t: &Theme, a: &Advice, vendor: Option<&str>, n: usize) {
    let s = a.setting;
    card(ui, t, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.label(widgets::title_text(t, &s.name));
            widgets::status_badge(ui, t, a.class.label(), class_tone(a.class));
            let (label, tone, _) = status_parts(&a.status);
            // "Leave as it is" already says "keep as it is".
            if !(a.class == Class::LeaveAsIs && matches!(a.status, Status::Keep(_))) {
                widgets::status_badge(ui, t, label, tone);
            }
        });
        let (_, _, why) = status_parts(&a.status);
        widgets::note(ui, t, why);
        egui::CollapsingHeader::new(RichText::new("What it does, risks and where to find it").color(t.text))
            .id_salt(("bios_advice", n))
            .default_open(false)
            .show(ui, |ui| {
                for (label, text) in [
                    ("What it does", &s.what),
                    ("Benefit", &s.benefit),
                    ("Risks", &s.risks),
                    ("Safe start", &s.start),
                    ("Keep the default when", &s.leave_default),
                    ("Checking it", &s.check),
                ] {
                    // "No need to update" doesn't fit a PC Warden just told to.
                    let suggested = matches!(a.status, bios_guide::Status::Suggested(_));
                    if s.id == "bios_update" && suggested && std::ptr::eq(text, &s.leave_default) {
                        continue;
                    }
                    widgets::labelled_line(ui, t, label, text);
                }
                ui.add_space(4.0);
                if a.nav.is_empty() {
                    let who = vendor.unwrap_or("your board");
                    widgets::note(
                        ui,
                        t,
                        format!(
                            "Where to find it: Warden has no menu path from {who}'s documentation for this \
                             setting yet. Look for it by name; if your BIOS doesn't show it, it may be named \
                             differently or not be available. Don't change other settings while looking."
                        ),
                    );
                }
                for nav in &a.nav {
                    let basis = match &nav.verified {
                        // Pages are numbers; web articles say what they are.
                        Verified::Documentation { page, .. } if page.starts_with(|c: char| c.is_ascii_digit()) => {
                            format!("{} manual, p. {page}", nav.vendor.name())
                        }
                        Verified::Documentation { page, .. } => format!("{} documentation, {page}", nav.vendor.name()),
                        Verified::Hardware(board) => format!("checked on a {board}"),
                    };
                    widgets::labelled_line(ui, t, "Where to find it", &format!("{} ({basis})", nav.path));
                    if let Verified::Documentation { url, .. } = &nav.verified {
                        ui.hyperlink_to(RichText::new("Source").size(widgets::NOTE_SIZE), url).on_hover_text(url);
                    }
                }
                ui.add_space(4.0);
                // Each source with its kind of evidence: a maker's document,
                // an independent measurement, community reports or an
                // experiment are never presented as equal.
                for src in &s.sources {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        widgets::status_badge(ui, t, src.category.label(), evidence_tone(src.category))
                            .on_hover_text(evidence_hint(src.category));
                        let title = match &src.published {
                            Some(d) => format!("{} ({d})", src.title),
                            None => src.title.clone(),
                        };
                        ui.hyperlink_to(RichText::new(title).size(widgets::NOTE_SIZE), &src.url)
                            .on_hover_text(&src.url);
                    });
                }
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_boot_is_sent_to_the_start_up_key() {
        assert!(windows_route(Some(FirmwareType::Bios)).contains("start-up key"));
        assert!(!windows_route(Some(FirmwareType::Bios)).contains("Troubleshoot"));
        assert_eq!(windows_route(Some(FirmwareType::Uefi)), WINDOWS_ROUTE);
        assert_eq!(windows_route(None), WINDOWS_ROUTE);
    }
}
