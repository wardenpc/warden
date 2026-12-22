//! Gaming & Display > Resolution: change a monitor's resolution and refresh
//! rate. Every change shows a countdown and goes back unless the user keeps it.
//! The engine (checks, apply, revert, profiles) is `crate::display_modes`.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

use eframe::egui::{self, ComboBox, Key, Margin, RichText, Ui};

use super::super::theme::{self, Theme};
use super::super::widgets::{
    self, card, card_title, chip, primary_button, secondary_button, section_header, small_button, status_badge, Tone,
};
use super::super::WardenApp;
use super::display::{kv_sheet, Kv};
use crate::display::{self, FeatureState, Monitor};
use crate::display_modes::{
    self as dm, Current, Decision, DisplayIo, Mode, Pending, Profile, Scaling, Status, Target, WinDisplay,
};

/// One active display, as read for this page. Duplicated monitors share one
/// picture and one mode, so they are one entry.
#[derive(Clone)]
struct Screen {
    device: String,
    path: Option<String>,
    /// "AW2524HF", or "AW2524HF + LG TV" when duplicated.
    name: String,
    /// The monitors that show it (one, unless duplicated).
    monitors: Vec<dm::Connected>,
    primary: bool,
    connection: Option<String>,
    native: Option<(u32, u32)>,
    current: Result<Current, String>,
    modes: Vec<Mode>,
    hdr: FeatureState,
}

impl Screen {
    /// "AW2524HF · Display 1 · primary · DisplayPort · left": enough to tell
    /// two identical monitors apart.
    fn label(&self, all: &[Screen]) -> String {
        let mut s =
            format!("{} · {}", self.name, self.device.trim_start_matches(r"\\.\").replace("DISPLAY", "Display "));
        if self.duplicated() {
            s.push_str(" · duplicated");
        }
        if self.primary {
            s.push_str(" · primary");
        }
        if let Some(c) = &self.connection {
            s.push_str(&format!(" · {c}"));
        }
        if let (Ok(c), true) = (&self.current, all.len() > 1) {
            let min_x = all.iter().filter_map(|o| o.current.as_ref().ok()).map(|o| o.position.0).min().unwrap_or(0);
            let max_x = all.iter().filter_map(|o| o.current.as_ref().ok()).map(|o| o.position.0).max().unwrap_or(0);
            if min_x != max_x {
                s.push_str(if c.position.0 == min_x {
                    " · left"
                } else if c.position.0 == max_x {
                    " · right"
                } else {
                    " · middle"
                });
            }
        }
        s
    }

    fn duplicated(&self) -> bool {
        self.monitors.len() > 1
    }

    fn rotated(&self) -> bool {
        self.current.as_ref().is_ok_and(|c| c.orientation != 0)
    }
}

fn read_screens() -> Vec<Screen> {
    screens_from(display::collect().monitors, &WinDisplay)
}

fn screens_from(monitors: Vec<Monitor>, io: &dyn DisplayIo) -> Vec<Screen> {
    let mut out: Vec<Screen> = Vec::new();
    for m in monitors.into_iter().filter(|m| !m.device_name.is_empty()) {
        let name = display::monitor_label(&m);
        let monitor = (m.device_path.clone(), name.clone());
        if let Some(s) = out.iter_mut().find(|s| s.device.eq_ignore_ascii_case(&m.device_name)) {
            // Duplicated: only what is true for every monitor is kept.
            s.name = format!("{} + {name}", s.name);
            s.monitors.push(monitor);
            s.primary |= m.primary;
            s.connection = s.connection.take().filter(|c| Some(c) == m.connection.as_ref());
            s.native = s.native.filter(|n| Some(*n) == m.native_resolution);
            if s.hdr != m.hdr {
                s.hdr = FeatureState::Unknown;
            }
            continue;
        }
        out.push(Screen {
            current: io.current(&m.device_name),
            modes: io.modes(&m.device_name).unwrap_or_default(),
            name,
            monitors: vec![monitor],
            device: m.device_name,
            path: m.device_path,
            primary: m.primary,
            connection: m.connection,
            native: m.native_resolution,
            hdr: m.hdr,
        });
    }
    out
}

/// The display an unconfirmed change was made on. By monitor: its device name
/// may be another one by now.
fn screen_of<'a>(screens: &'a [Screen], p: &Pending) -> Option<&'a Screen> {
    screens.iter().find(|s| if p.monitor_path.is_some() { s.path == p.monitor_path } else { s.device == p.device })
}

/// A change in progress on its own thread.
struct Change {
    rx: Receiver<Status>,
    decide: Option<Sender<Decision>>,
    /// The new mode is showing, with when the countdown ends.
    waiting: Option<(Pending, Instant)>,
}

/// Everything the Resolution page owns (lives on `WardenApp::reso`).
#[derive(Default)]
pub(in crate::ui) struct ResolutionState {
    screens: Option<Vec<Screen>>,
    loading: Option<Receiver<Result<Vec<Screen>, String>>>,
    /// Why the displays couldn't be read.
    load_error: Option<String>,
    device: Option<String>,
    res: Option<(u32, u32)>,
    hz: Option<u32>,
    scaling: Scaling,
    change: Option<Change>,
    /// `Err`: the saved modes file couldn't be read; nothing is saved over it
    /// and it is read again the next time the page opens.
    profiles: Option<Result<Vec<Profile>, String>>,
    profile_name: String,
    /// Checked once: a change a previous run left unconfirmed.
    leftover: Option<Option<Pending>>,
}

impl WardenApp {
    pub(in crate::ui) fn resolution_enter(&mut self) {
        if crate::ui::READS_OFF {
            return;
        }
        if self.reso.loading.is_some() || self.reso.change.is_some() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::crash::guarded(|| Ok(read_screens())));
            ctx.request_repaint();
        });
        self.reso.loading = Some(rx);
        if self.reso.leftover.is_none() {
            self.reso.leftover = Some(dm::leftover());
        }
        if !matches!(self.reso.profiles, Some(Ok(_))) {
            self.reso.profiles = Some(dm::load_profiles());
        }
    }

    /// Start-up: a change that was never confirmed is shown on Overview. The
    /// displays are read only then, to offer the old mode.
    pub(in crate::ui) fn resolution_start(&mut self) {
        self.reso.leftover = Some(dm::leftover());
        if matches!(self.reso.leftover, Some(Some(_))) {
            self.resolution_enter();
        }
    }

    /// Warden is closing: a mode nobody confirmed goes back first. Waits for
    /// the thread that does it, at most `longest`.
    pub(in crate::ui) fn resolution_shutdown(&mut self, longest: Duration) {
        self.decide(Decision::Revert);
        let Some(c) = self.reso.change.take() else { return };
        let end = Instant::now() + longest;
        while let Ok(Status::Waiting(_)) = c.rx.recv_timeout(end.saturating_duration_since(Instant::now())) {}
    }

    /// A finished read of these monitors, and an unconfirmed change from before.
    #[cfg(test)]
    pub(in crate::ui) fn reso_test_read(
        &mut self,
        monitors: Vec<Monitor>,
        io: &dyn DisplayIo,
        leftover: Option<Pending>,
        profiles: Vec<Profile>,
    ) {
        let (tx, rx) = channel();
        let _ = tx.send(Ok(screens_from(monitors, io)));
        self.reso.loading = Some(rx);
        self.reso.leftover = Some(leftover);
        self.reso.profiles = Some(Ok(profiles));
    }

    #[cfg(test)]
    pub(in crate::ui) fn reso_test_error(&mut self, e: &str) {
        self.reso.load_error = Some(e.into());
    }

    /// A change during its countdown, with the test in place of its thread.
    #[cfg(test)]
    pub(in crate::ui) fn reso_test_change(&mut self) -> (Sender<Status>, Receiver<Decision>, Pending) {
        let mode = |hz| Target { mode: Mode { width: 1920, height: 1080, hz, bpp: 32 }, scaling: Scaling::Keep };
        let p = Pending {
            device: r"\\.\DISPLAY1".into(),
            monitor_path: Some("A".into()),
            monitor: "Test monitor".into(),
            previous: mode(60),
            new: mode(144),
            applied_at: 1,
        };
        let (status, rx) = channel();
        let (decide, decision) = channel();
        let _ = status.send(Status::Waiting(p.clone()));
        self.reso.change = Some(Change { rx, decide: Some(decide), waiting: None });
        (status, decision, p)
    }

    fn reso_poll(&mut self) {
        if let Some(rx) = &self.reso.loading {
            let got = rx.try_recv();
            if got.is_ok() {
                self.reso.loading = None;
            }
            if let Ok(Err(e)) = got {
                self.reso.load_error = Some(e);
            } else if let Ok(Ok(s)) = got {
                self.reso.load_error = None;
                let keep = self.reso.device.as_ref().is_some_and(|d| s.iter().any(|x| &x.device == d));
                if !keep {
                    self.reso.device = s.iter().find(|x| x.primary).or(s.first()).map(|x| x.device.clone());
                    self.reso.res = None;
                }
                // After a restart the old mode is back by itself.
                if let (Some(Some(p)), None) = (&self.reso.leftover, &self.reso.change) {
                    let now = screen_of(&s, p).and_then(|x| x.current.as_ref().ok());
                    if now.is_some_and(|c| dm::already_back(p, c)) {
                        dm::forget_leftover();
                        self.reso.leftover = Some(None);
                    }
                }
                self.reso.screens = Some(s);
            }
        }
        let mut finished = None;
        if let Some(c) = &mut self.reso.change {
            while let Ok(st) = c.rx.try_recv() {
                match st {
                    Status::Waiting(p) => {
                        c.waiting = Some((p, Instant::now() + Duration::from_secs(dm::CONFIRM_SECS)));
                    }
                    other => finished = Some(other),
                }
            }
        }
        if let Some(st) = finished {
            self.reso.change = None;
            match st {
                Status::Failed(e) => {
                    // Going back can have failed too: look for the marker again.
                    self.reso.leftover = None;
                    self.toast(false, e);
                }
                Status::Kept(p, saved, note) => {
                    let how = if saved { "saved" } else { "until restart" };
                    self.toast(true, format!("{}: kept {} ({how}).", p.monitor, p.new.describe()));
                    if let Some(n) = note {
                        self.toast(false, n);
                    }
                }
                Status::Reverted(p, d, r) => match r {
                    Ok(()) => {
                        let why = if d == Decision::TimedOut { "No answer in time: " } else { "" };
                        self.toast(true, format!("{why}{} is back to {}.", p.monitor, p.previous.describe()));
                    }
                    Err(e) => {
                        self.toast(
                            false,
                            format!(
                                "Putting {} back failed: {e}. Restarting Windows also returns it to its saved mode.",
                                p.monitor
                            ),
                        );
                        self.reso.leftover = Some(Some(p));
                    }
                },
                Status::Waiting(_) => {}
            }
            self.resolution_enter();
            // Overview and Display judge the refresh rate from their own read,
            // Diagnostics and Hardware from the hardware read.
            self.display_enter();
            self.changed_something();
        }
    }

    /// Start a change on its own thread. The thread reverts by itself when
    /// the countdown runs out, so a hidden or stuck window can't block it.
    fn start_change(&mut self, s: &Screen, target: Target) {
        if self.reso.change.is_some() {
            return;
        }
        let (status_tx, rx) = channel();
        let (decide, decision_rx) = channel::<Decision>();
        let (device, path, name) = (s.device.clone(), s.path.clone(), s.name.clone());
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let mut io = WinDisplay;
            let mut marker = dm::FileMarker;
            dm::session(
                &mut io,
                &mut marker,
                &device,
                path.as_deref(),
                &name,
                target,
                crate::util::now(),
                || decision_rx.recv_timeout(Duration::from_secs(dm::CONFIRM_SECS)).unwrap_or(Decision::TimedOut),
                |st| {
                    let _ = status_tx.send(st);
                    ctx.request_repaint();
                },
            );
        });
        self.reso.change = Some(Change { rx, decide: Some(decide), waiting: None });
        self.ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
    }

    fn decide(&mut self, d: Decision) {
        if let Some(c) = &mut self.reso.change {
            if let Some(tx) = c.decide.take() {
                let _ = tx.send(d);
            }
        }
    }

    pub(in crate::ui) fn page_resolution(&mut self, ui: &mut Ui) {
        self.reso_poll();
        let t = self.theme;
        self.leftover_card(ui, &t);

        let Some(screens) = self.reso.screens.clone() else {
            let error = self.reso.load_error.as_ref().filter(|_| self.reso.loading.is_none());
            card(ui, &t, |ui| match error {
                Some(e) => widgets::error_line(ui, &t, e, "Press Refresh above to try again."),
                None => widgets::loading_line(ui, &t, "Reading display modes…"),
            });
            return;
        };
        if screens.is_empty() {
            card(ui, &t, |ui| {
                widgets::empty_state(ui, &t, "No active displays found", "Connect a monitor, then press Refresh.");
            });
            return;
        }
        let busy = self.reso.change.is_some();

        // Which display.
        card(ui, &t, |ui| {
            card_title(ui, &t, "Display");
            let selected = screens.iter().find(|s| Some(&s.device) == self.reso.device.as_ref());
            let text = selected.map(|s| s.label(&screens)).unwrap_or_else(|| "Choose a display".into());
            ui.add_enabled_ui(!busy, |ui| {
                ComboBox::from_id_salt("reso_display")
                    .icon(widgets::combo_icon)
                    .width(ui.available_width().min(460.0))
                    .selected_text(text)
                    .show_ui(ui, |ui| {
                        for s in &screens {
                            let on = self.reso.device.as_ref() == Some(&s.device);
                            if ui.selectable_label(on, s.label(&screens)).clicked() && !on {
                                self.reso.device = Some(s.device.clone());
                                self.reso.res = None;
                                self.reso.hz = None;
                                self.reso.scaling = Scaling::Keep;
                            }
                        }
                    });
            });
            widgets::note(
                ui,
                &t,
                if selected.is_some_and(Screen::duplicated) {
                    "These displays are duplicated: they show the same picture, so a change applies to all of them."
                } else {
                    "Changes the mode of this display only. Windows may move the others to line up with its new size."
                },
            );
        });

        let Some(s) = screens.iter().find(|s| Some(&s.device) == self.reso.device.as_ref()).cloned() else {
            return;
        };
        let current = match &s.current {
            Ok(c) => *c,
            Err(e) => {
                card(ui, &t, |ui| widgets::error_line(ui, &t, e, "Press Refresh to read it again."));
                return;
            }
        };

        // Now.
        section_header(ui, &t, "Current mode", None);
        card(ui, &t, |ui| {
            let native = s.native.map(|r| {
                let best = dm::rates(&s.modes, r).first().copied();
                match best {
                    Some(hz) => format!("{} ({}), up to {hz} Hz", display::fmt_res(r), dm::aspect(r)),
                    None => format!("{} ({})", display::fmt_res(r), dm::aspect(r)),
                }
            });
            let scaling = match current.scaling {
                Some(sc) => sc.label().to_string(),
                None => "Not reported by the driver".into(),
            };
            let hdr = match s.hdr {
                FeatureState::On => "On",
                FeatureState::Off => "Off",
                FeatureState::NotSupported => "Not supported",
                _ => "Unknown",
            };
            kv_sheet(
                ui,
                &t,
                ("reso_now", &s.device),
                150.0,
                vec![
                    Kv::new(
                        "Resolution and rate",
                        Some(format!("{} ({})", current.mode.label(), dm::aspect(current.mode.res()))),
                    )
                    .strong(),
                    Kv::new("Native (panel)", native).key_help("The monitor's preferred mode, from its EDID."),
                    Kv::new("Scaling request", Some(scaling)).key_help(
                        "Windows' request for how a lower resolution fills the screen. GPU driver settings can \
                         override it.",
                    ),
                    Kv::new("HDR", Some(hdr.into())),
                    Kv::new("Modes Windows lists", Some(s.modes.len().to_string())),
                ],
            );
        });

        if s.rotated() {
            card(ui, &t, |ui| {
                status_badge(ui, &t, "Rotated", Tone::Warning);
                widgets::muted(
                    ui,
                    &t,
                    "This display is rotated. Warden doesn't change rotated displays; use Windows Settings > System > \
                     Display instead.",
                );
            });
            self.scaling_help(ui, &t);
            return;
        }

        // Choose a mode.
        section_header(ui, &t, "Change", None);
        let resolutions = dm::resolutions(&s.modes);
        let res = self.reso.res.filter(|r| resolutions.contains(r)).unwrap_or(current.mode.res());
        let rates = dm::rates(&s.modes, res);
        let hz = self
            .reso
            .hz
            .filter(|h| rates.contains(h))
            .or_else(|| rates.contains(&current.mode.hz).then_some(current.mode.hz))
            .or(rates.first().copied());
        let mut apply = None;
        card(ui, &t, |ui| {
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Resolution").color(t.text_muted));
                    ComboBox::from_id_salt(("reso_res", &s.device))
            .icon(widgets::combo_icon)
                        .width(260.0)
                        .selected_text(res_text(res, &s, current))
                        .height(420.0)
                        .show_ui(ui, |ui| {
                            for r in &resolutions {
                                if ui.selectable_label(*r == res, res_text(*r, &s, current)).clicked() {
                                    self.reso.res = Some(*r);
                                    self.reso.hz = None;
                                }
                            }
                        });
                });
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Refresh rate").color(t.text_muted));
                    for r in &rates {
                        let label = if res == current.mode.res() && *r == current.mode.hz {
                            format!("{r} Hz (now)")
                        } else {
                            format!("{r} Hz")
                        };
                        if ui.add(chip(&t, &label, Some(*r) == hz)).clicked() {
                            self.reso.hz = Some(*r);
                        }
                    }
                });
                if s.native.is_some_and(|(nw, nh)| res != (nw, nh) && res.0 <= nw && res.1 <= nh) {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new("Scaling").color(t.text_muted));
                        for sc in [Scaling::Keep, Scaling::Stretch, Scaling::Center, Scaling::Default] {
                            if ui.add(chip(&t, sc.label(), self.reso.scaling == sc)).clicked() {
                                self.reso.scaling = sc;
                            }
                        }
                    });
                    match self.reso.scaling {
                        Scaling::Stretch => widgets::note(ui, &t, dm::NOTE_STRETCH),
                        Scaling::Center => widgets::note(ui, &t, dm::NOTE_CENTER),
                        _ => widgets::note(ui, &t, "Below the panel's resolution, how the image fills the screen depends on the scaling settings. See \"How scaling works\" below."),
                    };
                } else {
                    // Hidden choices are never sent.
                    self.reso.scaling = Scaling::Keep;
                }
                if s.native.is_some_and(|(nw, nh)| res.0 > nw || res.1 > nh) {
                    widgets::note(
                        ui,
                        &t,
                        "Above the panel's own resolution: the graphics driver renders more pixels and shrinks them \
                         to fit (AMD Virtual Super Resolution or NVIDIA DSR). Sharper edges, more GPU load.",
                    );
                }
                ui.add_space(6.0);
                let same = hz == Some(current.mode.hz) && res == current.mode.res() && self.reso.scaling == Scaling::Keep;
                ui.horizontal(|ui| {
                    let mode = hz.and_then(|h| dm::find(&s.modes, res, h));
                    if ui
                        .add_enabled(!same && mode.is_some(), primary_button(&t, "Apply"))
                        .on_hover_text("Shows the new mode for 15 seconds. It goes back unless you keep it.")
                        .on_disabled_hover_text(if same {
                            "This is the current mode. Choose a different one to apply."
                        } else {
                            "Windows doesn't offer this resolution at this refresh rate. Choose another refresh rate."
                        })
                        .clicked()
                    {
                        apply = mode.map(|m| Target { mode: m, scaling: self.reso.scaling });
                    }
                    if let Some(m) = hz.and_then(|h| dm::find(&s.modes, res, h)) {
                        widgets::note(ui, &t, format!("{} ({})", m.label(), dm::aspect(m.res())));
                    }
                });
            });
        });
        if let Some(target) = apply {
            self.start_change(&s, target);
        }

        self.mode_presets_card(ui, &t, &s, current, busy);
        self.saved_modes_card(ui, &t, &s, res, hz, busy);
        self.scaling_help(ui, &t);
    }

    fn mode_presets_card(&mut self, ui: &mut Ui, t: &Theme, s: &Screen, current: Current, busy: bool) {
        let presets = dm::presets(&s.modes, s.native);
        if presets.is_empty() {
            return;
        }
        section_header(ui, t, "Presets", Some("Built from the modes Windows lists for this display."));
        let mut go = None;
        card(ui, t, |ui| {
            widgets::group(ui, t, |ui| {
                for (i, p) in presets.iter().enumerate() {
                    if i > 0 {
                        widgets::group_rule(ui, t);
                    }
                    widgets::header_row(
                        ui,
                        |ui| {
                            ui.label(RichText::new(&p.name).color(t.text));
                        },
                        |ui| {
                            let now = p.target.mode.res() == current.mode.res()
                                && p.target.mode.hz == current.mode.hz
                                && (p.target.scaling == Scaling::Keep || current.scaling == Some(p.target.scaling));
                            if now {
                                status_badge(ui, t, "Current", Tone::Success);
                            } else if ui.add_enabled(!busy, small_button(t, "Apply", t.accent)).clicked() {
                                go = Some(p.target);
                            }
                        },
                    );
                }
            });
        });
        if let Some(target) = go {
            self.start_change(s, target);
        }
    }

    fn saved_modes_card(&mut self, ui: &mut Ui, t: &Theme, s: &Screen, res: (u32, u32), hz: Option<u32>, busy: bool) {
        section_header(ui, t, "Saved modes", Some("Your own named modes for this display."));
        let (all, unreadable) = match &self.reso.profiles {
            Some(Ok(list)) => (list.clone(), false),
            Some(Err(_)) => (Vec::new(), true),
            None => (Vec::new(), false),
        };
        // Saving needs the list as it is on disk; without it a save would
        // replace modes Warden never saw.
        let loaded = matches!(self.reso.profiles, Some(Ok(_)));
        let connected: Vec<dm::Connected> =
            self.reso.screens.iter().flatten().flat_map(|s| s.monitors.iter().cloned()).collect();
        let monitor = &s.monitors[0];
        let mine = dm::profiles_for(&all, monitor, &connected);
        let mut go = None;
        let mut remove = None;
        card(ui, t, |ui| {
            if unreadable {
                widgets::note(
                    ui,
                    t,
                    "Warden couldn't read your saved modes (another program may be using the file), so they can't \
                     be changed right now. Your file was left as it is. Open this page again to retry.",
                );
            } else if mine.is_empty() {
                widgets::muted(ui, t, "None yet. Choose a mode above, name it and save it here.");
            }
            for p in &mine {
                let listed = dm::find(&s.modes, p.target.mode.res(), p.target.mode.hz).is_some();
                widgets::list_row(
                    ui,
                    |ui| {
                        widgets::user_name(ui, RichText::new(&p.name).color(t.text), 0.6);
                        widgets::note(ui, t, p.target.describe());
                    },
                    |ui| {
                        let key = ("resolution", &p.monitor_path, &p.name);
                        if widgets::delete_with_confirm(ui, t, key, "Delete", "Yes, delete", None) {
                            remove = Some((*p).clone());
                        }
                        let b = ui
                            .add_enabled(!busy && listed, small_button(t, "Apply", t.accent))
                            .on_disabled_hover_text("Windows no longer lists this mode for the display.");
                        if b.clicked() {
                            go = Some(p.target);
                        }
                    },
                );
            }
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut self.reso.profile_name)
                        .char_limit(80)
                        .hint_text("Name, e.g. CS2 stretched")
                        .desired_width(220.0)
                        .margin(Margin::symmetric(8, 6)),
                );
                let mode = hz.and_then(|h| dm::find(&s.modes, res, h));
                let name = self.reso.profile_name.trim().to_string();
                let label = match mode {
                    Some(m) => format!("Save {}", Target { mode: m, scaling: self.reso.scaling }.describe()),
                    None => "Save".into(),
                };
                let why = if !loaded {
                    "Warden couldn't read your saved modes, so new ones can't be saved right now."
                } else if mode.is_none() {
                    "Windows doesn't offer this resolution at this refresh rate. Choose another refresh rate."
                } else {
                    "Type a name for the preset first"
                };
                if ui
                    .add_enabled(loaded && mode.is_some() && !name.is_empty(), secondary_button(t, &label))
                    .on_disabled_hover_text(why)
                    .clicked()
                {
                    if let Some(m) = mode {
                        let new = Profile {
                            name,
                            monitor_path: s.path.clone(),
                            monitor: monitor.1.clone(),
                            target: Target { mode: m, scaling: self.reso.scaling },
                        };
                        let list = dm::with_profile(all.clone(), new);
                        match dm::save_profiles(&list) {
                            Ok(()) => {
                                self.reso.profiles = Some(Ok(list));
                                self.reso.profile_name.clear();
                            }
                            Err(e) => self.toast(false, format!("Couldn't save the mode: {e}")),
                        }
                    }
                }
            });
        });
        if let Some(gone) = remove {
            let mut list = all.clone();
            list.retain(|p| *p != gone);
            match dm::save_profiles(&list) {
                Ok(()) => self.reso.profiles = Some(Ok(list)),
                Err(e) => self.toast(false, format!("Couldn't delete the mode: {e}")),
            }
        }
        if let Some(target) = go {
            self.start_change(s, target);
        }
    }

    fn scaling_help(&self, ui: &mut Ui, t: &Theme) {
        section_header(ui, t, "How scaling works", None);
        card(ui, t, |ui| {
            for line in [
                "A resolution below the panel's own has to be scaled to fill the screen. Windows sends a scaling \
                 request with the mode; whether it's followed depends on where scaling happens.",
                "AMD Software: Settings > Display. With GPU Scaling on, the Scaling mode there (Full panel, Preserve \
                 aspect ratio, Center) decides. With it off, the monitor scales and usually stretches.",
                "NVIDIA Control Panel: Display > Adjust desktop size and position. \"Perform scaling on\" GPU or \
                 Display, and the mode (Full-screen, Aspect ratio, No scaling) decide.",
                "Many monitors also have their own aspect setting in the on-screen menu, which applies when the \
                 monitor does the scaling.",
                "Games in exclusive fullscreen set their own resolution while they run. Borderless and windowed \
                 games use the desktop resolution set here.",
            ] {
                widgets::bullet(ui, t, line, t.text_muted);
            }
            widgets::note(
                ui,
                t,
                "Warden never changes AMD or NVIDIA driver settings. It only sends Windows' own scaling request when \
                 you pick one.",
            );
        });
    }

    /// A change that was never confirmed (this page and Overview).
    pub(in crate::ui) fn leftover_card(&mut self, ui: &mut Ui, t: &Theme) {
        let Some(Some(p)) = self.reso.leftover.clone() else { return };
        // Not before the first read says whether the old mode is back already.
        if self.reso.change.is_some() || (self.reso.screens.is_none() && self.reso.loading.is_some()) {
            return;
        }
        let screen = self.reso.screens.as_ref().and_then(|v| screen_of(v, &p)).cloned();
        let mut put_back = false;
        let mut dismiss = false;
        card(ui, t, |ui| {
            status_badge(ui, t, "Not confirmed", Tone::Warning);
            widgets::muted(
                ui,
                t,
                format!(
                    "{} was changed from {} to {}, and the change was never confirmed. If it still shows the new \
                     mode, you can put the old one back (with the usual countdown). A restart also brings back the \
                     saved mode.",
                    p.monitor,
                    p.previous.describe(),
                    p.new.describe()
                ),
            );
            ui.horizontal(|ui| {
                let can = screen.is_some();
                if ui
                    .add_enabled(can, secondary_button(t, &format!("Put back {}", p.previous.mode.label())))
                    .on_disabled_hover_text("That display isn't connected now.")
                    .clicked()
                {
                    put_back = true;
                }
                if ui.add(secondary_button(t, "Dismiss")).clicked() {
                    dismiss = true;
                }
            });
        });
        // Putting back writes its own marker over this one, and clears it when
        // done. If it can't even start, this one stays and is offered again.
        if dismiss {
            dm::forget_leftover();
        }
        if put_back || dismiss {
            self.reso.leftover = Some(None);
        }
        if put_back {
            if let Some(s) = screen {
                self.start_change(&s, p.previous);
            }
        }
    }

    /// The countdown, over every page: Enter keeps, Esc reverts.
    pub(in crate::ui) fn resolution_modal(&mut self, ctx: &egui::Context) {
        self.reso_poll();
        let Some((p, deadline)) = self.reso.change.as_ref().and_then(|c| c.waiting.clone()) else { return };
        let decided = self.reso.change.as_ref().is_some_and(|c| c.decide.is_none());
        let t = self.theme;
        let left = deadline.saturating_duration_since(Instant::now()).as_secs();
        let mut choice = None;
        egui::Modal::new(egui::Id::new("reso_modal")).backdrop_color(t.backdrop()).frame(t.dialog_frame(20)).show(
            ctx,
            |ui| {
                ui.set_width(420.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(RichText::new("Keep this display mode?").font(theme::semibold(17.0)).color(t.text));
                widgets::muted(ui, &t, format!("{}: {}", p.monitor, p.new.describe()));
                ui.label(
                    RichText::new(if decided {
                        "Working…".to_string()
                    } else {
                        format!("Going back to {} in {left} s.", p.previous.describe())
                    })
                    .color(t.warning),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!decided, primary_button(&t, "Keep")).clicked() {
                        choice = Some(Decision::Keep);
                    }
                    if ui
                        .add_enabled(!decided, secondary_button(&t, "Keep until restart"))
                        .on_hover_text("Not saved: a restart or sign-out brings back the old mode.")
                        .clicked()
                    {
                        choice = Some(Decision::KeepUntilRestart);
                    }
                    if ui.add_enabled(!decided, secondary_button(&t, "Revert now")).clicked() {
                        choice = Some(Decision::Revert);
                    }
                });
                widgets::note(ui, &t, "Enter keeps, Esc goes back.");
            },
        );
        // Enter also presses a focused button: that choice wins.
        if !decided && choice.is_none() {
            ctx.input(|i| {
                // A key still held from pressing Apply doesn't count: keeping
                // saves the mode, and it may not be visible yet.
                let enter = i
                    .events
                    .iter()
                    .any(|e| matches!(e, egui::Event::Key { key: Key::Enter, pressed: true, repeat: false, .. }));
                if enter {
                    choice = Some(Decision::Keep);
                } else if i.key_pressed(Key::Escape) {
                    choice = Some(Decision::Revert);
                }
            });
        }
        if let Some(d) = choice {
            self.decide(d);
        }
        ctx.request_repaint_after(Duration::from_millis(250));
    }
}

fn res_text(r: (u32, u32), s: &Screen, current: Current) -> String {
    let mut text = format!("{} ({})", display::fmt_res(r), dm::aspect(r));
    if Some(r) == s.native {
        text.push_str(" · native");
    } else if s.native.is_some_and(|(w, h)| r.0 > w || r.1 > h) {
        text.push_str(" · above native");
    }
    if r == current.mode.res() {
        text.push_str(" · now");
    }
    text
}

/// A read is running (the page header disables Refresh meanwhile).
impl ResolutionState {
    pub(super) fn reading(&self) -> bool {
        self.loading.is_some()
    }
}
