//! Headless UI smoke tests: the real `WardenApp`, drawn frame by frame with
//! no window, driven with synthetic mouse and keyboard input.
//!
//! Safety: nothing here reads or changes this PC beyond what a page draws.
//! - `READS_OFF` stops every background read (hardware, network, registry,
//!   display, startup list, ping), so pages draw only what a test injects.
//! - `spawn_action` only records the action in a test build: no apply,
//!   revert, elevation or write can run, whatever a test clicks.
//! - The data folder is a throwaway one for this thread and for the worker
//!   threads (settings saves), never %LOCALAPPDATA%\Warden.
//!
//! Widgets are found by the accessibility info egui records for them
//! (`debug.show_interactive_widgets`, debug builds only), so a click lands on
//! the button or row a person would click.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use eframe::egui::{self, Event, Modifiers, PointerButton, Pos2, Rect, Vec2, WidgetType};

use super::pages::{page_reading, Group, Page};
use super::theme::ThemeId;
use super::{Confirm, GenericConfirm, WardenApp};
use crate::display::Monitor;
use crate::display_modes::{Current, DisplayIo, Mode, Pending, Profile, Scaling, Target};
use crate::settings::{Motion, Settings};
use crate::tweaks::Status;
use crate::util;

/// The window's minimum size (main.rs `with_min_inner_size`).
const MIN_SIZE: Vec2 = egui::vec2(860.0, 580.0);

/// One UI test at a time: they share the process-wide data folder and the
/// motion / Performance Mode switches (process globals).
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A throwaway data folder for this test and every thread it starts.
struct Scratch {
    dir: PathBuf,
    _process: util::ProcessScratchDir,
    _thread: util::ScratchDir,
    _lock: MutexGuard<'static, ()>,
}

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let lock = ONE_AT_A_TIME.lock().unwrap_or_else(|p| p.into_inner());
        let thread = util::scratch_data_dir(&format!("ui-{tag}"));
        let dir = thread.0.clone();
        let process = util::process_scratch_data_dir(dir.clone());
        let s = Scratch { dir, _process: process, _thread: thread, _lock: lock };
        // Never the real folder, on this thread or a worker thread.
        let temp = std::env::temp_dir();
        assert!(util::data_dir().starts_with(&temp), "{}", util::data_dir().display());
        let worker = std::thread::spawn(util::data_dir).join().expect("worker thread");
        assert!(worker.starts_with(&temp) && worker == util::data_dir(), "{}", worker.display());
        s
    }
}

/// Settings for a test: no welcome or tour, no animation (instant, so a
/// frame shows the end state).
fn test_settings() -> Settings {
    Settings {
        onboarding_done: true,
        tour_seen: super::onboarding::TOUR_VERSION,
        whats_new_seen: super::onboarding::WHATS_NEW_VERSION.to_string(),
        motion: Motion::Reduced,
        ..Settings::default()
    }
}

struct Harness {
    ctx: egui::Context,
    app: WardenApp,
    frame: eframe::Frame,
    size: Vec2,
    events: Vec<Event>,
    /// Text drawn in the last frame, with where (clipped to what is visible).
    texts: Vec<(String, Rect)>,
    /// Text put on the clipboard since the harness started.
    copied: Vec<String>,
}

impl Harness {
    fn new(_scratch: &Scratch, settings: Settings, size: Vec2) -> Harness {
        let ctx = egui::Context::default();
        let cc = eframe::CreationContext::_new_kittest(ctx.clone());
        let mut app = WardenApp::build(&cc, settings);
        // No start-up reads run, so the splash has nothing to wait for.
        app.splash.pending.clear();
        app.splash.dismissed = true;
        ctx.style_mut(|s| s.debug.show_interactive_widgets = true);
        let mut h = Harness {
            ctx,
            app,
            frame: eframe::Frame::_new_kittest(),
            size,
            events: Vec::new(),
            texts: Vec::new(),
            copied: Vec::new(),
        };
        h.steps(2);
        h
    }

    /// One frame through the real `eframe::App::update`.
    fn step(&mut self) {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.size)),
            focused: true,
            events: std::mem::take(&mut self.events),
            ..Default::default()
        };
        let ctx = self.ctx.clone();
        let (app, frame) = (&mut self.app, &mut self.frame);
        let out = ctx.run(input, |ctx| eframe::App::update(app, ctx, frame));
        self.texts.clear();
        for clipped in &out.shapes {
            collect_text(&clipped.shape, clipped.clip_rect, &mut self.texts);
        }
        for c in &out.platform_output.commands {
            if let egui::OutputCommand::CopyText(t) = c {
                self.copied.push(t.clone());
            }
        }
        assert_reads_off(&self.app);
    }

    fn steps(&mut self, n: usize) {
        for _ in 0..n {
            self.step();
        }
    }

    fn has_text(&self, needle: &str) -> bool {
        self.texts.iter().any(|(t, _)| t.contains(needle))
    }

    fn assert_text(&self, needle: &str) {
        assert!(self.has_text(needle), "{needle:?} isn't on screen. Shown: {:?}", self.shown());
    }

    fn shown(&self) -> Vec<&str> {
        self.texts.iter().map(|(t, _)| t.as_str()).filter(|t| !matches!(*t, "click" | "hover" | "drag")).collect()
    }

    /// Visible text containing `needle`, and where it is.
    fn text_rect(&self, needle: &str) -> Option<Rect> {
        self.texts.iter().find(|(t, r)| t.contains(needle) && r.is_positive()).map(|(_, r)| *r)
    }

    /// Widgets of the last frame that egui recorded info for.
    fn widgets(&self) -> Vec<(egui::WidgetInfo, Rect)> {
        self.ctx.viewport(|vp| {
            let w = &vp.prev_pass.widgets;
            w.layers()
                .flat_map(|(_, rects)| rects.iter())
                .filter_map(|r| w.info(r.id).map(|i| (i.clone(), r.interact_rect)))
                .collect()
        })
    }

    /// The visible widget labelled `label` (optionally of one type) that `pick` accepts.
    fn find(
        &self,
        label: &str,
        typ: Option<WidgetType>,
        pick: impl Fn(Rect) -> bool,
    ) -> Option<(egui::WidgetInfo, Rect)> {
        let screen = Rect::from_min_size(Pos2::ZERO, self.size);
        self.widgets().into_iter().find(|(i, r)| {
            i.label.as_deref() == Some(label)
                && typ.is_none_or(|t| i.typ == t)
                && r.is_positive()
                && screen.contains(r.center())
                && pick(*r)
        })
    }

    fn labels(&self) -> Vec<String> {
        self.widgets().into_iter().filter_map(|(i, _)| i.label).collect()
    }

    /// Scroll the page until `found` returns something: from where it is,
    /// else from the top down (or give up).
    fn scroll_to<T>(&mut self, mut found: impl FnMut(&Harness) -> Option<T>) -> Option<T> {
        if let Some(x) = found(self) {
            return Some(x);
        }
        self.wheel(20_000.0);
        for _ in 0..60 {
            if let Some(x) = found(self) {
                return Some(x);
            }
            self.wheel(-120.0);
        }
        None
    }

    /// Mouse wheel over the page (negative: towards the end of the page).
    fn wheel(&mut self, dy: f32) {
        let over_page = Pos2::new((super::chrome::SIDEBAR_WIDTH + self.size.x) / 2.0, self.size.y / 2.0);
        self.events.push(Event::PointerMoved(over_page));
        // Steps under 8 points scroll at once; larger ones are smoothed over
        // later frames (and would keep scrolling after the test moved on).
        let n = (dy.abs() / 7.0).ceil() as usize;
        for _ in 0..n {
            self.events.push(Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, dy / n as f32),
                modifiers: Modifiers::NONE,
            });
        }
        self.steps(2);
        self.events.push(Event::PointerGone);
    }

    /// Press and release the primary button at `pos`, then draw the result.
    fn click_at(&mut self, pos: Pos2) {
        self.events.push(Event::PointerMoved(pos));
        self.events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        });
        self.step();
        self.events.push(Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        });
        self.step();
        self.events.push(Event::PointerGone);
        self.steps(2);
    }

    /// Click the widget labelled `label` in the page area (not the sidebar),
    /// scrolling to it first.
    fn click_in_page(&mut self, label: &str, typ: Option<WidgetType>) {
        let in_page = |r: Rect| r.min.x >= super::chrome::SIDEBAR_WIDTH;
        let Some((info, rect)) = self.scroll_to(|h| h.find(label, typ, in_page)) else {
            panic!("no visible {label:?} in the page. Widgets: {:?}", self.labels());
        };
        assert!(info.enabled, "{label:?} is disabled");
        self.click_at(rect.center());
    }

    /// Click a sidebar row (left part, clear of the category chevron).
    fn click_nav(&mut self, label: &str) {
        let in_sidebar = |r: Rect| r.max.x <= super::chrome::SIDEBAR_WIDTH + 1.0;
        let Some((_, rect)) = self.find(label, Some(WidgetType::SelectableLabel), in_sidebar) else {
            panic!("no sidebar row {label:?}. Widgets: {:?}", self.labels());
        };
        self.click_at(Pos2::new(rect.min.x + 24.0, rect.center().y));
    }

    fn key(&mut self, key: egui::Key) {
        for pressed in [true, false] {
            self.events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            });
        }
        self.steps(2);
    }

    fn go(&mut self, page: Page) {
        self.app.go_to(page);
        self.steps(2);
    }
}

fn collect_text(shape: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
    match shape {
        egui::Shape::Text(t) => out.push((t.galley.text().to_string(), shape.visual_bounding_rect().intersect(clip))),
        egui::Shape::Vec(v) => v.iter().for_each(|s| collect_text(s, clip, out)),
        _ => {}
    }
}

/// No background read was started (see `READS_OFF`).
fn assert_reads_off(app: &WardenApp) {
    assert!(!page_reading(app), "a read started on {:?}", app.page);
    assert!(!app.intel.loading && !app.loading_tweaks && !app.loading_dns && !app.loading_priorities);
    assert!(!app.ping.running(), "the ping monitor started");
}

/// The simulated hardware of one fixture PC (tests/fixtures/hardware), as
/// the hardware read would deliver it. Nothing is read from this PC.
fn simulated_intel(file: &str) -> Arc<super::intel::Intel> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests").join("fixtures").join("hardware").join(file);
    let s = crate::hw_profile::load_simulated(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
    let items = crate::drivers::assess(&s.facts, &s.info, &[], false, crate::drivers::ADVISORIES);
    Arc::new(crate::snapshot::SystemSnapshot {
        drivers: crate::drivers::DriverReport { items, problems_read: false, errors: Vec::new() },
        facts: s.facts,
        inventory: s.info,
        platform: Default::default(),
        firmware: s.firmware,
        secure_boot: Ok(s.secure_boot),
        new_findings: Vec::new(),
        hardware: Default::default(),
        read_at: std::time::Instant::now(),
    })
}

const FIXTURE_PC: &str = "core-i7-14700k-msi-z790-a.json";

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

#[test]
fn every_page_draws_at_the_smallest_window_size() {
    let scratch = Scratch::new("pages");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.assert_text("Overview");
    for page in Page::ALL {
        h.go(page);
        assert_eq!(h.app.page, page);
        h.assert_text(page.title());
    }
    // The same pages again with hardware and driver details in: the pages
    // that wait for them draw their full content.
    h.app.intel.data = Some(simulated_intel(FIXTURE_PC));
    for page in Page::ALL {
        h.go(page);
        h.assert_text(page.title());
    }
    h.go(Page::Hardware);
    h.assert_text("Components");
    // And in a large window (wide pages use the full width).
    h.size = egui::vec2(1920.0, 1080.0);
    for page in Page::ALL {
        h.go(page);
        h.assert_text(page.title());
    }
    assert!(h.app.test_actions.is_empty(), "{:?}", h.app.test_actions);
}

/// A status label wider than its column on the Tweaks page would be cut off.
/// A row with long text (a name the user typed, a game's path, a run's title
/// after a bullet) keeps its buttons in the row and clear of the text.
/// 200% scaling on a 1080p screen leaves about 960 x 516 points, so the
/// window opens smaller than usual there (main.rs `fit_window`).
#[test]
fn every_page_draws_on_a_small_screen_with_high_scaling() {
    let scratch = Scratch::new("pages-small");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(860.0, 516.0));
    h.app.intel.data = Some(simulated_intel(FIXTURE_PC));
    for page in Page::ALL {
        h.go(page);
        h.assert_text(page.title());
        // The bottom of the sidebar stays reachable.
        h.assert_text("Settings");
    }
}

/// The driver settings guide matches the PC's graphics card, and its details
/// open and close.
#[test]
fn the_driver_settings_guide_opens_for_the_graphics_card() {
    let scratch = Scratch::new("driver-guide");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(1040.0, 5000.0));
    h.go(Page::GamingSetup);
    assert!(!h.has_text("Graphics driver settings"), "nothing is guessed before the hardware is read");
    h.app.intel.data = Some(simulated_intel(FIXTURE_PC));
    h.steps(2);
    h.assert_text("Graphics driver settings");
    h.assert_text("Low Latency Mode");
    assert!(!h.has_text("independent measurement"));
    let gap = |h: &Harness| h.text_rect("V-Sync").unwrap().top() - h.text_rect("Low Latency Mode").unwrap().top();
    let closed = gap(&h);
    let row = h.text_rect("Low Latency Mode").unwrap();
    let (_, b) = h
        .find("Details", Some(WidgetType::Button), |r| (r.center().y - row.center().y).abs() < 12.0)
        .expect("a Details button on the same row");
    h.click_at(b.center());
    h.assert_text("independent measurement");
    assert!(gap(&h) > closed && gap(&h) < closed + 200.0, "the next row follows the details: {}", gap(&h));
}

#[test]
fn a_long_confirmation_scrolls_and_keeps_its_buttons() {
    let scratch = Scratch::new("long-confirm");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(860.0, 516.0));
    h.app.confirm_generic(GenericConfirm {
        title: "Remove these apps".into(),
        lines: (0..60).map(|i| format!("A line about app number {i}")).collect(),
        note: Some("The end of the list".into()),
        confirm_label: "Remove".into(),
        danger: true,
        busy_label: "Removing".into(),
        after: Default::default(),
        action: Box::new(|| (true, String::new())),
    });
    h.steps(4);
    h.assert_text("Remove these apps");
    for b in ["Remove", "Cancel"] {
        let (_, r) = h.find(b, Some(WidgetType::Button), |_| true).unwrap_or_else(|| panic!("{b} is off screen"));
        assert!(r.bottom() <= h.size.y && r.top() > 0.0, "{b}: {r:?}");
    }
    assert!(h.text_rect("The end of the list").is_none(), "the list is longer than the window");
    h.events.push(Event::PointerMoved(Pos2::new(430.0, 250.0)));
    h.steps(2);
    for _ in 0..400 {
        h.events.push(Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -7.0),
            modifiers: Modifiers::NONE,
        });
        h.step();
    }
    assert!(h.text_rect("The end of the list").is_some(), "the list scrolls to its end");
}

/// The tour covers the page: Tab and Enter must not press what's under it.
#[test]
fn the_keyboard_stays_in_the_tour() {
    let scratch = Scratch::new("tour-keys");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.start_tour();
    h.steps(6);
    let page = h.app.page;
    let mut seen = std::collections::BTreeSet::new();
    for _ in 0..25 {
        h.key(egui::Key::Tab);
        if let Some(id) = h.ctx.memory(|m| m.focused()) {
            let label = h.ctx.viewport(|vp| {
                let w = &vp.prev_pass.widgets;
                w.info(id).and_then(|i| i.label.clone())
            });
            seen.insert(label.unwrap_or_default());
        }
    }
    // "" is the shade itself and the card, which do nothing.
    let allowed = ["", "Skip tour", "Next", "Previous", "Finish"];
    assert!(seen.iter().any(|s| s == "Next"), "the tour's own buttons can be reached: {seen:?}");
    assert!(seen.iter().all(|s| allowed.contains(&s.as_str())), "{seen:?}");
    assert_eq!(h.app.page, page);
    assert!(h.app.confirm.is_none() && h.app.test_actions.is_empty());
}

/// Closing during a change waits for it once, then closes; a failed change
/// keeps the window open so its message can be read.
#[test]
fn closing_during_a_change_waits_for_it() {
    let scratch = Scratch::new("close-busy");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.busy = Some("Applying Windows Game Mode".into());
    h.app.request_close();
    h.steps(2);
    h.assert_text("Applying Windows Game Mode isn't finished");
    assert!(h.app.life.close_when_done);
    h.app.busy = None;
    h.app.close_after_change(false);
    assert!(!h.app.life.close_when_done, "a failed change cancels the waiting close");
    // Nothing running: no waiting.
    h.app.request_close();
    assert!(!h.app.life.close_when_done);
}

/// Exit in the notification area waits like X does, also with "Close to tray"
/// on, and says so.
#[test]
fn exit_from_the_tray_during_a_change_waits_for_it() {
    use super::lifecycle::CloseAction;
    use crate::tray::TrayEvent::ExitWaits;
    let scratch = Scratch::new("exit-busy");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.settings.minimize_to_tray = true;
    h.app.life.tray_ready = true;
    h.app.busy = Some("Repair system files".into());
    h.app.tray_event(ExitWaits);
    assert!(h.app.life.close_when_done && !h.app.life.exiting);
    h.steps(2);
    h.assert_text("Repair system files isn't finished");
    // Closing the window now exits instead of hiding or waiting again.
    h.app.life.tray_ready = true;
    assert_eq!(h.app.close_action(), CloseAction::Close);
    // Done: it closes by itself, not back into the tray.
    h.app.busy = None;
    h.app.close_after_change(true);
    h.app.life.tray_ready = true;
    assert_eq!(h.app.close_action(), CloseAction::Close);
    // The change ended before the app heard about the Exit: nothing to wait for.
    h.app.tray_event(ExitWaits);
    assert!(h.app.life.exiting);
}

/// When hiding to the notification area was refused, closing again exits:
/// there is always a way out. Later, hiding is tried again.
#[test]
fn closing_again_after_a_refused_hide_exits() {
    use super::lifecycle::CloseAction;
    let scratch = Scratch::new("close-refused");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.settings.minimize_to_tray = true;
    h.app.life.tray_ready = true;
    assert_eq!(h.app.close_action(), CloseAction::HideToTray);
    h.app.life.hide_refused = Some(std::time::Instant::now());
    assert_eq!(h.app.close_action(), CloseAction::Close);
    h.app.life.hide_refused = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(31));
    assert_eq!(h.app.close_action(), CloseAction::HideToTray);
    // A close that waited for a change closes when it's done, however long
    // that took.
    h.app.life.close_when_done = true;
    assert_eq!(h.app.close_action(), CloseAction::Close);
    h.app.close_after_change(true);
    assert_eq!(h.app.close_action(), CloseAction::Close);
    h.app.life.tray_ready = false;
}

/// Closing during the display countdown puts the old mode back first, and
/// waits for that only so long.
#[test]
fn closing_during_the_display_countdown_goes_back_first() {
    use crate::display_modes::{Decision, Status};
    let scratch = Scratch::new("reso-close");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let (status, decision, p) = h.app.reso_test_change();
    h.steps(2);
    h.assert_text("Keep this display mode?");
    let done = Arc::new(AtomicBool::new(false));
    let seen = Arc::clone(&done);
    let thread = std::thread::spawn(move || {
        let d = decision.recv().expect("Warden decides before it closes");
        std::thread::sleep(std::time::Duration::from_millis(300));
        seen.store(true, Ordering::SeqCst);
        let _ = status.send(Status::Reverted(p, d, Ok(())));
        d
    });
    drop(h.app);
    assert!(done.load(Ordering::SeqCst), "Warden closed before the old mode was back");
    assert_eq!(thread.join().unwrap(), Decision::Revert);

    // A thread that never answers doesn't keep Warden open.
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let (_status, _decision, _) = h.app.reso_test_change();
    let start = std::time::Instant::now();
    h.app.resolution_shutdown(std::time::Duration::from_millis(200));
    assert!(start.elapsed() < std::time::Duration::from_secs(3), "{:?}", start.elapsed());
}

/// A display change that was never confirmed is on Overview, and can be
/// dismissed even when its monitor is gone.
#[test]
fn an_unconfirmed_display_change_shows_on_overview_and_can_be_dismissed() {
    let scratch = Scratch::new("reso-leftover");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    assert!(!h.has_text("Not confirmed"), "nothing was left");
    let (status, _decision, p) = h.app.reso_test_change();
    let failed = Err("the display driver refused it".to_string());
    let _ = status.send(crate::display_modes::Status::Reverted(p, crate::display_modes::Decision::TimedOut, failed));
    h.steps(2);
    h.assert_text("Not confirmed");
    let (put_back, _) = h.find("Put back 1920 × 1080 @ 60 Hz", None, |_| true).expect("the old mode is offered");
    assert!(!put_back.enabled, "that monitor isn't connected");
    h.click_in_page("Dismiss", Some(WidgetType::Button));
    assert!(!h.has_text("Not confirmed"));
}

fn test_mode(width: u32, height: u32, hz: u32) -> Mode {
    Mode { width, height, hz, bpp: 32 }
}

/// Displays that all run one mode. Nothing can be changed through it.
struct Running(Mode);

impl DisplayIo for Running {
    fn modes(&self, _: &str) -> Result<Vec<Mode>, String> {
        Ok(vec![test_mode(1920, 1080, 60), test_mode(1920, 1080, 144)])
    }
    fn current(&self, _: &str) -> Result<Current, String> {
        Ok(Current { mode: self.0, scaling: None, orientation: 0, position: (0, 0) })
    }
    fn monitor_path(&self, _: &str) -> Option<String> {
        None
    }
    fn test(&mut self, _: &str, _: &Target) -> Result<(), String> {
        unreachable!()
    }
    fn apply(&mut self, _: &str, _: &Target) -> Result<(), String> {
        unreachable!()
    }
    fn persist(&mut self, _: &str, _: &Target) -> Result<(), String> {
        unreachable!()
    }
    fn restore_saved(&mut self, _: &str) -> Result<(), String> {
        unreachable!()
    }
}

fn test_monitor(device: &str, path: &str, name: &str) -> Monitor {
    Monitor {
        device_name: device.into(),
        device_path: Some(path.into()),
        friendly_name: Some(name.into()),
        ..Default::default()
    }
}

/// After a restart the old mode is back by itself: the card goes away for
/// good. While the unconfirmed mode still shows, it stays.
#[test]
fn an_unconfirmed_change_that_is_back_already_is_not_offered() {
    let scratch = Scratch::new("reso-back");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let change = |hz| Target { mode: test_mode(1920, 1080, hz), scaling: Scaling::Keep };
    let p = Pending {
        device: r"\\.\DISPLAY1".into(),
        monitor_path: Some("A".into()),
        monitor: "Test monitor".into(),
        previous: change(60),
        new: change(144),
        applied_at: 1,
    };
    let monitor = || vec![test_monitor(r"\\.\DISPLAY3", "A", "Test monitor")];
    h.app.reso_test_read(monitor(), &Running(p.new.mode), Some(p.clone()), vec![]);
    h.steps(2);
    h.assert_text("Not confirmed");
    h.app.reso_test_read(monitor(), &Running(p.previous.mode), Some(p), vec![]);
    h.steps(2);
    assert!(!h.has_text("Not confirmed"));
    h.go(Page::Resolution);
    assert!(!h.has_text("Not confirmed"));
}

/// Duplicated displays share one mode: one entry, and the page says so.
#[test]
fn duplicated_displays_are_one_entry() {
    let scratch = Scratch::new("reso-dup");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let (one, two) = (r"\\.\DISPLAY1", r"\\.\DISPLAY2");
    h.go(Page::Resolution);
    let dup = vec![test_monitor(one, "A", "AW"), test_monitor(one, "B", "LG TV")];
    h.app.reso_test_read(dup, &Running(test_mode(1920, 1080, 60)), None, vec![]);
    h.steps(2);
    h.assert_text("AW + LG TV");
    h.assert_text("a change applies to all of them");
    let extended = vec![test_monitor(one, "A", "AW"), test_monitor(two, "B", "LG TV")];
    h.app.reso_test_read(extended, &Running(test_mode(1920, 1080, 60)), None, vec![]);
    h.steps(2);
    assert!(!h.has_text("AW + LG TV") && !h.has_text("applies to all of them"));
    h.assert_text("Windows may move the others");
}

/// A monitor on another port has a new device path: its modes are still there.
#[test]
fn saved_modes_are_shown_for_a_monitor_on_another_port() {
    let scratch = Scratch::new("reso-port");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let path = |port: u32| format!(r"\\?\DISPLAY#DELA238#7&2691&0&UID{port}#{{e6f07b5f}}");
    let saved = Profile {
        name: "My CS2 mode".into(),
        monitor_path: Some(path(256)),
        monitor: "AW".into(),
        target: Target { mode: test_mode(1920, 1080, 144), scaling: Scaling::Keep },
    };
    h.go(Page::Resolution);
    let moved = vec![test_monitor(r"\\.\DISPLAY1", &path(260), "AW")];
    h.app.reso_test_read(moved, &Running(test_mode(1920, 1080, 60)), None, vec![saved]);
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("My CS2 mode")).is_some(), "{:?}", h.shown());
}

/// The pages that judge the displays read them again when opened or
/// refreshed, keep the last read meanwhile and keep their open cards.
#[test]
fn pages_that_judge_the_displays_read_them_again() {
    let scratch = Scratch::new("disp-again");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let report = crate::display::DisplayReport {
        monitors: vec![test_monitor(r"\\.\DISPLAY1", "A", "AW")],
        ..Default::default()
    };
    h.app.disp_test_report(report);
    h.steps(2);
    h.app.intel.data = Some(simulated_intel(FIXTURE_PC));
    h.go(Page::Diagnostics);
    h.click_in_page("Details", Some(WidgetType::Button));
    let open_card = |h: &Harness| h.find("Hide", Some(WidgetType::Button), |_| true);
    assert!(h.scroll_to(open_card).is_some(), "{:?}", h.shown());
    for page in [Page::GamingSetup, Page::Overview, Page::Diagnostics] {
        let before = h.app.disp_test_asked();
        h.go(page);
        let opened = h.app.disp_test_asked();
        assert!(opened > before, "{page:?} opened");
        h.app.refresh_page(page, true);
        assert!(h.app.disp_test_asked() > opened, "{page:?} refreshed");
        h.steps(2);
        assert!(h.app.display_report().is_some(), "the last read stays");
    }
    h.go(Page::Diagnostics);
    assert!(h.scroll_to(open_card).is_some(), "the card is still open");
}

/// Diagnostics and Hardware read again after a mode change.
#[test]
fn a_finished_mode_change_marks_the_hardware_read_as_old() {
    let scratch = Scratch::new("reso-stale");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let (status, _decision, p) = h.app.reso_test_change();
    h.step();
    h.app.intel_stale = false;
    let _ = status.send(crate::display_modes::Status::Kept(p, true, None));
    h.step();
    assert!(h.app.intel_stale);
}

/// The graphics preference list says what Windows has now, and reads it again
/// each time Games is opened.
#[test]
fn a_graphics_preference_changed_in_windows_is_not_called_high_performance() {
    use crate::gpu_pref::Now;
    let scratch = Scratch::new("gpu-now");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.intel.data = Some(simulated_intel("laptop-hp-omen-16-7840hs.json"));
    h.go(Page::Games);
    h.app.gpu.owned = Some(vec![(r"C:\Games\a-game-with-a-long-name.exe".into(), Now::Changed)]);
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("Changed outside Warden")).is_some(), "{:?}", h.shown());
    assert!(h.scroll_to(|h| h.find("Remove", Some(WidgetType::Button), |_| true)).is_some());
    h.go(Page::Overview);
    h.go(Page::Games);
    assert_eq!(h.app.gpu.owned, Some(vec![]), "read again (nothing set in the test's own backup)");
}

/// The result of a change that finished while the window was in the tray is
/// shown once the window is back.
#[test]
fn a_message_from_while_warden_was_hidden_shows_when_it_is_back() {
    let scratch = Scratch::new("hidden-toast");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.life.hidden = true;
    h.step();
    h.app.toast(false, "The change failed");
    h.app.toasts[0].born -= std::time::Duration::from_secs(60);
    h.steps(2);
    assert!(!h.has_text("The change failed"));
    h.app.life.hidden = false;
    h.steps(2);
    h.assert_text("The change failed");
}

/// A program chosen after leaving Games is dealt with right away.
#[test]
fn the_graphics_program_picker_ends_on_any_page() {
    let scratch = Scratch::new("gpu-pick");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.gpu_test_pick_cancelled();
    assert_eq!(h.app.page, Page::Overview);
    h.step();
    assert!(!h.app.gpu_test_picking());
}

/// The tour's Tweaks step points at the Recommended card even when a filter
/// would hide it.
#[test]
fn the_tour_clears_a_tweaks_filter_that_hides_its_card() {
    let scratch = Scratch::new("tour-filter");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(1040.0, 1400.0));
    h.go(Page::Tweaks);
    h.click_in_page("Applied", None);
    assert!(!h.has_text("Start here. Good evidence"), "the filter hides the card");
    h.go(Page::Overview);
    h.app.start_tour();
    h.steps(6);
    h.click_in_page("Next", Some(WidgetType::Button));
    h.steps(2);
    assert_eq!(h.app.page, Page::Tweaks);
    h.assert_text("Start here. Good evidence");
}

/// A custom profile holds only what Warden could read.
#[test]
fn unread_settings_are_not_saved_as_off() {
    let scratch = Scratch::new("save-profile");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(1040.0, 3000.0));
    h.go(Page::Profiles);
    h.app.optp_test_name("Mine");
    h.steps(2);
    let save = "Save current settings as a profile";
    assert!(!h.find(save, None, |_| true).expect("the button").0.enabled, "nothing was read yet");
    h.app.statuses.insert("hags", Status::Applied);
    h.app.statuses.insert("power_plan", Status::NotApplied);
    h.app.statuses.insert("game_mode", Status::Unknown);
    h.steps(2);
    h.click_in_page(save, None);
    let store = crate::profiles::ProfileStore::load();
    let saved = &store.custom.iter().find(|m| m.name == "Mine").expect("saved").settings;
    assert_eq!(saved.get("hags"), Some(&true));
    assert_eq!(saved.get("power_plan"), Some(&false));
    assert_eq!(saved.get("game_mode"), None, "not readable: left out");
}

/// Every save of `file` fails while the result is there (its temp name is taken by a folder).
fn block_saves(scratch: &Scratch, file: &str) -> PathBuf {
    let dir = scratch.dir.join(format!("{file}.tmp"));
    std::fs::create_dir(&dir).unwrap();
    dir
}

/// A profile change that couldn't be saved isn't shown as made: a switch
/// works from the file.
#[test]
fn a_profile_change_that_was_not_saved_is_not_shown() {
    let scratch = Scratch::new("unsaved-profile");
    let mut h = Harness::new(&scratch, test_settings(), egui::vec2(1040.0, 3000.0));
    crate::profiles::ProfileStore::default().save().unwrap();
    h.go(Page::Profiles);
    h.app.statuses.insert("hags", Status::Applied);
    h.app.optp_test_name("Mine");
    h.steps(2);
    let blocked = block_saves(&scratch, "profiles.json");
    h.click_in_page("Save current settings as a profile", None);
    h.steps(2);
    h.assert_text("Could not save profiles");
    assert!(h.find("Mine", None, |_| true).is_none(), "{:?}", h.labels());
    // Trying again makes one profile, not a second copy.
    std::fs::remove_dir(blocked).unwrap();
    h.click_in_page("Save current settings as a profile", None);
    let ids: Vec<String> = crate::profiles::ProfileStore::load().custom.into_iter().map(|m| m.id).collect();
    assert_eq!(ids, ["custom-mine"]);
}

/// A switch cut short is named on Profiles until the user dismisses it.
#[test]
fn an_interrupted_switch_is_said_until_dismissed() {
    use crate::profiles::{snapshot, ProfileStore};
    let scratch = Scratch::new("interrupted");
    let mut s = ProfileStore::default();
    s.begin_switch("competitive", snapshot(&Default::default(), &Default::default(), &Default::default()));
    s.save().unwrap();
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    // The running switch itself looks the same in the file: nothing is said.
    h.app.busy = Some("Switching".into());
    h.go(Page::Profiles);
    h.app.busy = None;
    h.steps(2);
    assert!(!h.has_text("was interrupted"));
    h.go(Page::Overview);
    h.go(Page::Profiles);
    h.assert_text("Switching to Competitive was interrupted");
    // A save for something else drops it from the file, not from the page.
    ProfileStore::load().save().unwrap();
    h.go(Page::Overview);
    h.go(Page::Profiles);
    h.assert_text("Switching to Competitive was interrupted");
    h.click_in_page("Dismiss", None);
    h.steps(2);
    assert!(!h.has_text("was interrupted"));
    assert_eq!(ProfileStore::load().interrupted, None, "not said again at the next start");
}

/// A settings save that failed is made again when Warden closes, not before.
#[test]
fn a_failed_settings_save_is_made_again_on_exit() {
    let scratch = Scratch::new("settings-retry");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let blocked = block_saves(&scratch, "settings.json");
    h.app.set_theme(ThemeId::ALL[1]);
    let theme = h.app.settings.theme.clone();
    assert_ne!(Settings::load().theme, theme);
    h.app.settings_dirty = Some(std::time::Instant::now() - std::time::Duration::from_secs(1));
    h.step();
    for _ in 0..500 {
        if !h.app.toasts.is_empty() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step();
    }
    assert_eq!(h.app.toasts.len(), 1, "the failure is said once");
    h.steps(5);
    assert!(h.app.settings_dirty.is_none() && h.app.settings_saves.started == 1, "no retry loop");
    std::fs::remove_dir(blocked).unwrap();
    eframe::App::on_exit(&mut h.app, None);
    assert_eq!(Settings::load().theme, theme);
    // Everything is in the file: nothing left to do.
    assert!(!h.app.settings_saves.unsaved());
}

/// Exporting the history isn't a change, and cancelling it says nothing.
#[test]
fn a_cancelled_history_export_blocks_nothing_and_says_nothing() {
    let scratch = Scratch::new("export-cancel");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::History);
    h.click_in_page("Export", Some(WidgetType::Button));
    assert!(h.app.test_actions.is_empty() && h.app.busy.is_none(), "{:?}", h.app.test_actions);
    let enabled = |h: &Harness| h.find("Export", Some(WidgetType::Button), |_| true).expect("the button").0.enabled;
    assert!(!enabled(&h), "one Save dialog at a time");
    h.app.history_exported(None);
    h.steps(2);
    assert!(enabled(&h) && h.app.toasts.is_empty());
}

#[test]
fn displays_that_cannot_be_read_say_so_instead_of_loading_forever() {
    let scratch = Scratch::new("reso-error");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Resolution);
    h.assert_text("Reading display modes");
    h.app.reso_test_error("Something broke");
    h.steps(2);
    h.assert_text("Something broke");
    assert!(!h.has_text("Reading display modes"));
}

#[test]
fn list_rows_keep_their_buttons_whatever_the_text() {
    use super::widgets::{bullet, list_row, small_button, tag, user_name};
    let scratch = Scratch::new("list-rows");
    let h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let t = h.app.theme;
    let long = ["W".repeat(5000), "a long name with spaces ".repeat(20), "C:\\Games\\x.exe".into(), String::new()];
    for text in &long {
        for with_bullet in [false, true] {
            for width in [420.0, 640.0, 1200.0] {
                let (mut row, mut buttons, mut texts) = (Rect::NOTHING, Vec::new(), Rect::NOTHING);
                let input = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 400.0))),
                    ..Default::default()
                };
                let _ = h.ctx.run(input, |ctx| {
                    egui::CentralPanel::default().frame(egui::Frame::new()).show(ctx, |ui| {
                        buttons.clear();
                        list_row(
                            ui,
                            |ui| {
                                if with_bullet {
                                    bullet(ui, &t, text, t.warning);
                                } else {
                                    user_name(ui, egui::RichText::new(text), 0.6);
                                    tag(ui, &t, "High performance");
                                }
                                texts = ui.min_rect();
                            },
                            |ui| {
                                buttons.push(ui.add(small_button(&t, "Remove", t.text)).rect);
                                buttons.push(ui.add(small_button(&t, "Rename", t.text)).rect);
                            },
                        );
                        row = ui.min_rect();
                    });
                });
                let case =
                    format!("{:?}… bullet {with_bullet} width {width}", text.chars().take(8).collect::<String>());
                assert!(row.right() <= width + 0.5, "{case}: the row is {} wide", row.right());
                for b in &buttons {
                    assert!(b.right() <= width + 0.5 && b.left() >= texts.right() - 0.5, "{case}: {b:?} {texts:?}");
                    assert!(b.top() >= -0.5 && b.width() > 20.0, "{case}: {b:?}");
                }
                assert!(texts.top() >= -0.5, "{case}: the text starts above the row: {texts:?}");
            }
        }
    }
}

/// Long report names (120 characters at most) and adapter names keep every
/// button of their row inside the window, clear of the text.
#[test]
fn saved_report_rows_keep_their_buttons_on_screen() {
    let scratch = Scratch::new("report-rows");
    let labels = ["2026-12-12 14:03".to_string(), "W".repeat(120), "After I swapped the router cable ".repeat(4)];
    for (i, label) in labels.iter().enumerate() {
        let report: crate::net_history::SavedReport = serde_json::from_value(serde_json::json!({
            "format": 1, "id": format!("nr-179791713{i}-452f28f452e28400"), "saved_at": 1_797_917_130 + i,
            "label": label,
            "config": { "primary": { "name": "Ethernet", "description": "Realtek Gaming 2.5GbE Family Controller #2" } },
        }))
        .unwrap();
        crate::net_history::save(&crate::net_history::dir(), &report).unwrap();
    }
    for size in [MIN_SIZE, Vec2::new(1040.0, 700.0)] {
        let mut h = Harness::new(&scratch, test_settings(), size);
        h.go(Page::Latency);
        h.steps(3);
        h.scroll_to(|h| h.text_rect("Rename")).expect("the saved reports are listed");
        h.steps(2);
        let widgets = h.widgets();
        let buttons: Vec<Rect> = widgets
            .iter()
            .filter(|(w, _)| matches!(w.label.as_deref(), Some("Rename" | "View" | "Delete")))
            .map(|(_, r)| *r)
            .collect();
        assert!(buttons.len() >= 3, "{size:?}: {:?}", h.shown());
        for b in &buttons {
            assert!(b.right() <= size.x && b.width() > 20.0, "{size:?}: a button is off screen: {b:?}");
        }
        for (text, r) in &h.texts {
            if text.starts_with("WWW") || text.contains("Realtek") || text.starts_with("After I") {
                assert!(buttons.iter().all(|b| !b.shrink(1.0).intersects(*r)), "{size:?}: {text:?} is under a button");
            }
        }
    }
}

/// The 1% lows vary, which only the verdict sees: it asks for 5 runs on each
/// side, and the test then takes more before runs after the change.
#[test]
fn a_test_takes_more_before_runs_when_the_verdict_asks_for_them() {
    use crate::bench::compare::{self, tests::run, GroupSpec};
    use crate::bench::model::{InvalidCounts, MeasurementKind::PresentInterval, SessionMeta, SourceFormat};
    use crate::bench::{store, trial};
    let scratch = Scratch::new("trial-more-before");
    let meta = |i: usize, at: u64, captured: u64| -> SessionMeta {
        serde_json::from_value(serde_json::json!({
            "version": 1, "id": format!("{i:08}-0000-4000-8000-000000000000"),
            "title": format!("CS2 workshop benchmark map run {i} {}", "with a long title ".repeat(4)),
            "application": "cs2.exe", "format": "PresentMon2", "file_name": "", "file_size": 0, "file_sha256": "",
            "imported_at": at, "captured_at": captured,
            "series": [{ "kind": "PresentInterval", "frames": 6000, "invalid": InvalidCounts::default(), "unavailable": 0, "duration_s": 60.0 }],
        }))
        .unwrap()
    };
    let mut lib: Vec<SessionMeta> =
        [1_100, 1_200, 1_300, 2_100, 2_200, 2_300, 2_400].iter().enumerate().map(|(i, at)| meta(i, *at, *at)).collect();
    lib.push(meta(7, 2_500, 1_900)); // recorded before the change, imported after it
    let ids: Vec<_> = lib.iter().map(|m| m.id).collect();
    let mut t = trial::Trial::new("Game Mode off", "", 1_000).unwrap();
    (t.before, t.after, t.change_at) = (ids[..3].to_vec(), ids[3..6].to_vec(), Some(2_000));
    let bench = store::bench_dir(&scratch.dir);
    trial::save(&bench, &trial::Trials { list: vec![t.clone()], ..Default::default() }).unwrap();

    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.bench_set_sessions(lib);
    h.go(Page::Benchmarks);
    assert!(h.scroll_to(|h| h.text_rect("Enough runs on both sides.")).is_some(), "{:?}", h.shown());
    assert!(!h.labels().iter().any(|l| l == "Add as before"));

    // 100 FPS on average in every run; the slowest frames differ from run to run.
    let runs: Vec<compare::RunInput> = [20.0, 30.0, 40.0, 20.0, 30.0, 40.0]
        .iter()
        .zip([1_100, 1_200, 1_300, 2_100, 2_200, 2_300])
        .map(|(slow, at)| {
            let mut r = run("r", "cs2.exe", SourceFormat::PresentMon2, &[(PresentInterval, 10.0, 2_000)]);
            let frames: Vec<f64> =
                (0..2_000).map(|i| if i % 100 == 0 { *slow } else { (1_000.0 - slow) / 99.0 }).collect();
            r.series[0].metrics = crate::bench::metrics::analyze(&frames, Some(PresentInterval)).map(|a| a.metrics);
            r.captured_at = Some(at);
            r
        })
        .collect();
    let groups = [("Before", 0..3), ("After", 3..6)].map(|(l, r)| GroupSpec { label: l.into(), runs: r.collect() });
    h.app.trial_compared(&t, compare::compare(&runs, &groups, 0, &[]).unwrap());
    h.steps(2);
    let in_page = |r: Rect| r.min.x >= super::chrome::SIDEBAR_WIDTH;
    let (_, before) = h.scroll_to(|h| h.find("Add as before", None, in_page)).expect("more before runs can be added");
    let (_, after) = h.find("Add as after", None, in_page).expect("and after runs");
    assert!(!before.intersects(after));
    for b in [before, after] {
        assert!(b.right() <= MIN_SIZE.x && b.width() > 20.0, "off screen: {b:?}");
        for (text, r) in h.texts.iter().filter(|(t, _)| t.starts_with("CS2 workshop")) {
            assert!(!b.shrink(1.0).intersects(*r), "{text:?} is under a button");
        }
    }
    assert!(h.scroll_to(|h| h.text_rect("Not offered as after: 1 run recorded before")).is_some());
    h.click_in_page("Add as before", None);
    let saved = &trial::load(&bench).list[0];
    assert_eq!((saved.before.len(), saved.after.len()), (4, 3), "the run went to the before side");
    // Still asked for: the next runs can be added too.
    assert!(h.scroll_to(|h| h.find("Add as before", None, in_page)).is_some(), "{:?}", h.shown());
    assert!(h.scroll_to(|h| h.text_rect("Before: 4 of 5 runs")).is_some(), "{:?}", h.shown());
}

/// A finished test keeps its verdict: with a run deleted, the comparison that
/// would replace it can't be started.
#[test]
fn a_finished_test_with_a_deleted_run_keeps_its_verdict() {
    use crate::bench::{store, trial};
    let scratch = Scratch::new("trial-kept");
    let gone = crate::ident::Uuid::new_v4().unwrap();
    let mut t = trial::Trial::new("Game Mode off", "", 1_000).unwrap();
    (t.before, t.after, t.change_at, t.finished_at) = (vec![gone], vec![], Some(2_000), Some(3_000));
    t.result = Some(trial::SavedResult { outcome: "No clear difference".into(), headline: "Kept headline.".into() });
    let id = t.id;
    let bench = store::bench_dir(&scratch.dir);
    trial::save(&bench, &trial::Trials { list: vec![t], ..Default::default() }).unwrap();
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Benchmarks);
    h.app.trial_open(id);
    h.steps(2);
    let in_page = |r: Rect| r.min.x >= super::chrome::SIDEBAR_WIDTH;
    assert!(h.scroll_to(|h| h.text_rect("(run not read)")).is_some(), "{:?}", h.shown());
    h.app.bench_set_sessions(vec![]);
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("(deleted run)")).is_some(), "{:?}", h.shown());
    let (info, _) = h.scroll_to(|h| h.find("Show the comparison", None, in_page)).expect("the button is there");
    assert!(!info.enabled);
}

/// Run anyway on a busy line reaches the bufferbloat test, which then says so.
#[test]
fn run_anyway_tells_the_bufferbloat_test_the_line_was_busy() {
    let scratch = Scratch::new("run-anyway");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Connection);
    h.app.diag.test_precheck(50.0);
    h.steps(2);
    assert_eq!(h.app.diag.test_pending_busy(), None, "a busy line waits for the user");
    h.click_in_page("Run anyway", Some(WidgetType::Button));
    assert_eq!(h.app.diag.test_pending_busy(), Some(true));
    // A quiet line goes straight to the confirmation.
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Connection);
    h.app.diag.test_precheck(0.0);
    h.steps(2);
    assert_eq!(h.app.diag.test_pending_busy(), Some(false));
}

/// A pre-check left behind never starts its test later.
#[test]
fn a_precheck_left_behind_starts_nothing() {
    let scratch = Scratch::new("stale-precheck");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    // Left the page before it finished.
    h.go(Page::Connection);
    h.app.diag.test_precheck(0.0);
    h.go(Page::Overview);
    h.go(Page::Connection);
    assert_eq!(h.app.diag.test_pending_busy(), None, "the test was about to start");
    // The window was hidden when it finished.
    h.app.diag.test_precheck(0.0);
    h.app.diag.test_precheck_age(std::time::Duration::from_secs(60));
    h.steps(2);
    assert_eq!(h.app.diag.test_pending_busy(), None);
    // A busy warning being read stays, however long that takes.
    h.app.diag.test_precheck(50.0);
    h.app.diag.test_precheck_age(std::time::Duration::from_secs(60));
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("Your connection is busy")).is_some(), "{:?}", h.shown());
}

/// The connection check and the bufferbloat test never run at once: one
/// fills the line the other measures.
#[test]
fn the_two_connection_tests_wait_for_each_other() {
    let scratch = Scratch::new("one-test");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Connection);
    let enabled = |h: &mut Harness, label: &str| {
        let b = h.scroll_to(|h| h.find(label, Some(WidgetType::Button), |r| r.min.x >= super::chrome::SIDEBAR_WIDTH));
        b.unwrap_or_else(|| panic!("no {label:?}: {:?}", h.labels())).0.enabled
    };
    assert!(enabled(&mut h, "Run") && enabled(&mut h, "Run test"));
    h.app.diag.test_running(true, false);
    h.steps(2);
    assert!(!enabled(&mut h, "Run test"));
    h.app.diag.test_running(false, true);
    h.steps(2);
    h.wheel(20_000.0);
    assert!(!enabled(&mut h, "Run"));
}

/// The longest connection check results keep their button on screen, and an
/// interrupted check isn't put down to the endpoint's name.
#[test]
fn connection_check_results_fit_the_smallest_window() {
    let scratch = Scratch::new("conn-results");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Connection);
    let mut p = crate::net_check::fixture(120, Some(20.0), 40.0, 0);
    p.home_router = Some(false);
    p.isp_hop = Some((2, "185.100.100.100".into()));
    p.isp_samples = vec![Some(30.0); 60];
    p.public_samples = (0..120).map(|i| (i % 10 != 0).then_some(40.0)).collect();
    h.app.diag.test_conn(p);
    h.steps(2);
    let button = h.find("Run again", Some(WidgetType::Button), |_| true).expect("the button").1;
    assert!(button.right() <= MIN_SIZE.x && button.width() > 20.0, "{button:?}");
    let row = h.scroll_to(|h| h.text_rect("The first router outside the local network (")).expect("the row");
    assert!(row.right() <= MIN_SIZE.x, "{row:?}");
    h.app.diag.test_conn(crate::net_check::CheckProgress {
        finished: true,
        error: Some(crate::net_check::INTERRUPTED.into()),
        ..Default::default()
    });
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("The check was interrupted")).is_some());
    assert!(!h.has_text("Check the endpoint name"), "{:?}", h.shown());
}

/// Generating a report reads the adapters again instead of using what the
/// Adapters page read earlier.
#[test]
fn a_report_reads_the_adapters_again() {
    let scratch = Scratch::new("report-adapters");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let adapter = |name: &str| crate::net_adapters::AdapterInfo {
        name: name.into(),
        description: name.into(),
        status: "Up".into(),
        is_primary: true,
        ..Default::default()
    };
    h.app.diag.test_adapters(vec![adapter("Wi-Fi")]);
    h.go(Page::Latency);
    // Nothing measured yet: no loss figure either.
    assert!(h.scroll_to(|h| h.text_rect("LOSS")).is_some(), "{:?}", h.shown());
    assert!(!h.texts.iter().any(|(t, _)| t == "0%"), "{:?}", h.shown());
    h.click_in_page("Generate report", Some(WidgetType::Button));
    assert!(h.app.diag.test_report().is_none(), "it waits for the read");
    assert!(h.scroll_to(|h| h.text_rect("Reading network adapters")).is_some(), "{:?}", h.shown());
    for label in ["Generate report", "Keep in history", "Export Markdown…"] {
        let r = h.find(label, Some(WidgetType::Button), |_| true).unwrap_or_else(|| panic!("{label}")).1;
        assert!(r.right() <= MIN_SIZE.x && r.width() > 20.0, "{label}: {r:?}");
    }
    h.app.diag.test_adapters(vec![adapter("Ethernet")]);
    h.steps(2);
    let report = h.app.diag.test_report().expect("built after the read");
    assert!(!report.contains("uses Wi-Fi") && report.contains("Checked: network adapters"), "{report}");
}

#[test]
fn every_status_label_fits_its_column() {
    use crate::tweaks::Status::*;
    let scratch = Scratch::new("status-labels");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Tweaks);
    let statuses = [Applied, Partial, NotApplied, Unknown, WindowsDefault, Unsupported];
    let mut labels: Vec<&str> = statuses.iter().map(|s| super::widgets::status_label(*s, false).0).collect();
    labels.extend([super::widgets::status_label(Applied, true).0, "Restart needed"]);
    for label in labels {
        let font = egui::FontId::proportional(super::widgets::CAPTION_SIZE);
        let width = h.ctx.fonts(|f| f.layout_no_wrap(label.into(), font, egui::Color32::WHITE).size().x);
        // 12: the status dot and its gap.
        assert!(width + 12.0 <= super::pages::performance::STATUS_COL, "{label:?} is {width} wide");
    }
}

#[test]
fn every_page_is_reachable_from_the_sidebar() {
    let scratch = Scratch::new("sidebar");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    // Start away from Overview so its own row is a real navigation too.
    h.go(Page::Settings);
    for g in Group::ALL {
        h.click_nav(g.title());
        assert_eq!(h.app.page, g.landing(), "{}", g.title());
        assert!(g.pages().len() == 1 || h.app.group_expanded(g), "{} didn't open", g.title());
        h.assert_text(g.landing().title());
        for &page in &g.pages()[1..] {
            h.click_nav(page.nav_label());
            assert_eq!(h.app.page, page, "{}", page.nav_label());
            h.assert_text(page.title());
        }
    }
    for page in Page::GLOBAL {
        h.click_nav(page.title());
        assert_eq!(h.app.page, page);
        h.assert_text(page.subtitle());
    }
    // Opening a category closes the others, so the sidebar stays short.
    h.click_nav(Group::System.title());
    assert_eq!(h.app.settings.nav_expanded, vec![Group::System.id().to_string()]);
}

#[test]
fn the_tweak_catalogue_switches_between_its_categories() {
    let scratch = Scratch::new("categories");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Tweaks);
    h.assert_text("Recommended");
    h.click_in_page("Network", None);
    assert_eq!(h.app.tweak_category, crate::tweaks::Category::Network);
    let nic = crate::tweaks::display_name("nic_im_off").expect("catalogue");
    assert!(h.scroll_to(|h| h.text_rect(&nic[..12])).is_some(), "{nic} isn't listed");
    h.go(Page::Overview);
    h.go(Page::Tweaks);
    h.click_in_page("Performance", None);
    assert_eq!(h.app.tweak_category, crate::tweaks::Category::Performance);
}

// ---------------------------------------------------------------------------
// Themes and settings persistence
// ---------------------------------------------------------------------------

#[test]
fn every_theme_applies_and_the_choice_survives_a_restart() {
    let scratch = Scratch::new("themes");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Settings);
    h.assert_text("Appearance");
    // Every theme, ending on one that isn't the default.
    let mut order: Vec<ThemeId> = ThemeId::ALL.iter().copied().filter(|t| *t != ThemeId::default()).collect();
    order.insert(order.len() - 1, ThemeId::default());
    for id in order.iter().copied() {
        h.click_in_page(id.name(), Some(WidgetType::RadioButton));
        assert_eq!(h.app.theme.id, id, "{}", id.name());
        assert_eq!(h.app.settings.theme, id.as_str());
        let light = h.ctx.style().visuals.panel_fill.r() > 128;
        assert_eq!(light, h.app.theme.is_light, "{}: egui's colours follow the theme", id.name());
        let selected =
            h.scroll_to(|h| h.find(id.name(), Some(WidgetType::RadioButton), |_| true)).map(|(i, _)| i.selected);
        assert_eq!(selected, Some(Some(true)), "{} is shown as chosen", id.name());
    }
    let last = *order.last().expect("themes");

    // Saved automatically, shortly after the change (no exit needed).
    let path = Settings::path();
    assert!(path.starts_with(&scratch.dir));
    let saved = (0..500).any(|_| {
        h.step();
        std::thread::sleep(std::time::Duration::from_millis(20));
        Settings::load().theme == last.as_str()
    });
    assert!(saved, "the theme wasn't saved: {:?}", std::fs::read_to_string(&path));
    drop(h);

    // A fresh start reads it back and draws with it.
    let mut h = Harness::new(&scratch, Settings::load(), MIN_SIZE);
    assert_eq!(h.app.theme.id, last);
    h.go(Page::Settings);
    let selected =
        h.scroll_to(|h| h.find(last.name(), Some(WidgetType::RadioButton), |_| true)).map(|(i, _)| i.selected);
    assert_eq!(selected, Some(Some(true)));
}

#[test]
fn performance_mode_and_glass_persist_through_exit() {
    let scratch = Scratch::new("perfmode");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Settings);
    assert!(h.app.settings.glass && !h.app.settings.performance_mode);
    h.click_in_page("Glass effects", Some(WidgetType::Checkbox));
    assert!(!h.app.settings.glass && !h.app.theme.glass);
    h.click_in_page("Performance Mode", Some(WidgetType::Checkbox));
    assert!(h.app.settings.performance_mode && h.app.theme.lite);
    // Closing saves at once (the exit path).
    eframe::App::on_exit(&mut h.app, None);
    drop(h);
    let back = Settings::load();
    assert!(!back.glass && back.performance_mode, "{back:?}");
    let mut h = Harness::new(&scratch, back, MIN_SIZE);
    assert!(h.app.theme.lite);
    // Back to the defaults for the tests after this one (a process global).
    h.go(Page::Settings);
    h.click_in_page("Performance Mode", Some(WidgetType::Checkbox));
    assert!(!h.app.settings.performance_mode);
}

// ---------------------------------------------------------------------------
// Confirmations: opening and cancelling changes nothing
// ---------------------------------------------------------------------------

#[test]
fn an_opt_in_tweak_asks_first_and_cancel_changes_nothing() {
    let scratch = Scratch::new("optin");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let id = "nic_im_off";
    let tw = h.app.tweaks.iter().find(|t| t.id == id).cloned().expect("catalogue");
    assert!(tw.tier.needs_opt_in() && tw.category == crate::tweaks::Category::Network);
    h.app.statuses.insert(id, Status::NotApplied);
    h.go(Page::Tweaks);
    h.click_in_page("Network", None);

    // Its switch, off: clicking it asks to turn the setting on.
    let found = h.scroll_to(|h| h.find(tw.name, Some(WidgetType::Checkbox), |_| true));
    let (info, switch) = found.unwrap_or_else(|| panic!("no switch for {}. Widgets: {:?}", tw.name, h.labels()));
    assert!(info.enabled && info.selected == Some(false), "{info:?}");
    h.click_at(switch.center());
    assert!(matches!(h.app.confirm, Some(Confirm::OptIn(i, false)) if i == id), "the opt-in didn't open");
    h.assert_text("Turn on a Performance Experimental setting");

    // "Turn on" stays disabled until the trade-offs are acknowledged.
    let (turn_on, rect) = h.find("Turn on", Some(WidgetType::Button), |_| true).expect("Turn on");
    assert!(!turn_on.enabled);
    h.click_at(rect.center());
    assert!(h.app.confirm.is_some() && h.app.test_actions.is_empty());

    h.click_in_page("Cancel", Some(WidgetType::Button));
    assert!(h.app.confirm.is_none(), "Cancel didn't close it");
    assert!(h.app.test_actions.is_empty() && h.app.busy.is_none() && h.app.pending_tweak.is_none());
    assert_eq!(h.app.statuses.get(id), Some(&Status::NotApplied));
    assert!(!h.has_text("Turn on a Performance Experimental setting"));
}

#[test]
fn a_confirmation_runs_nothing_until_confirmed() {
    let scratch = Scratch::new("confirm");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let ran = Arc::new(AtomicBool::new(false));
    let open = |h: &mut Harness, ran: &Arc<AtomicBool>| {
        let ran = Arc::clone(ran);
        h.app.confirm_generic(GenericConfirm {
            title: "Smoke test change".into(),
            lines: vec!["Changes nothing: a test stand-in.".into()],
            note: Some("A note under the list.".into()),
            confirm_label: "Do it".into(),
            danger: true,
            busy_label: "Doing the smoke test change".into(),
            after: Default::default(),
            action: Box::new(move || {
                ran.store(true, Ordering::SeqCst);
                (true, "ran".into())
            }),
        });
        h.steps(2);
        h.assert_text("Smoke test change");
        h.assert_text("Changes nothing: a test stand-in.");
    };

    // Cancel closes it.
    open(&mut h, &ran);
    h.click_in_page("Cancel", Some(WidgetType::Button));
    assert!(h.app.confirm.is_none() && !h.has_text("Smoke test change"));
    // So does Escape.
    open(&mut h, &ran);
    h.key(egui::Key::Escape);
    assert!(h.app.confirm.is_none());
    assert!(h.app.test_actions.is_empty());

    // Confirming hands it to the action runner, which in a test only
    // records it: the action itself never runs.
    open(&mut h, &ran);
    h.click_in_page("Do it", Some(WidgetType::Button));
    assert!(h.app.confirm.is_none());
    assert_eq!(h.app.test_actions, vec!["Doing the smoke test change".to_string()]);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(!ran.load(Ordering::SeqCst), "a test must never run an action");
}

#[test]
fn revert_everything_opens_its_confirmation_and_cancels() {
    let scratch = Scratch::new("revertall");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::History);
    h.app.confirm = Some(Confirm::RevertAll);
    h.steps(2);
    h.assert_text("Restore every setting and service Warden changed");
    h.assert_text("Display modes you kept stay");
    h.click_in_page("Cancel", Some(WidgetType::Button));
    assert!(h.app.confirm.is_none() && h.app.test_actions.is_empty());
}

// ---------------------------------------------------------------------------
// Diagnostics, drift re-apply and the system report
// ---------------------------------------------------------------------------

/// A start-up check that found one change no longer in place. Power plan:
/// its preview is its description, so the dialog doesn't depend on this PC.
fn drift_report() -> crate::drift::Report {
    crate::drift::Report {
        items: vec![crate::drift::Drifted {
            id: "power_plan".into(),
            partial: false,
            cause: crate::drift::Cause::Outside,
            since: 1_765_000_000,
        }],
        holding: 2,
        ..Default::default()
    }
}

#[test]
fn diagnostics_shows_findings_and_reapply_previews_then_cancels() {
    let scratch = Scratch::new("diagnostics");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.intel.data = Some(simulated_intel(FIXTURE_PC));
    h.app.drift = Some(drift_report());
    h.app.tweak_backups.insert("power_plan");
    h.app.statuses.insert("power_plan", Status::NotApplied);
    h.go(Page::Diagnostics);
    h.assert_text("Summary");
    assert!(!h.has_text("Nothing checked yet"), "findings were injected");
    let title = "Settings changed since Warden applied them";
    assert!(h.scroll_to(|h| h.text_rect(title)).is_some(), "the drift finding isn't listed");

    h.click_in_page("Re-apply…", Some(WidgetType::Button));
    let Some(Confirm::Generic(g)) = &h.app.confirm else { panic!("no preview opened") };
    assert_eq!(g.title, "Re-apply 1 setting");
    assert_eq!(g.confirm_label, "Re-apply");
    let name = crate::tweaks::display_name("power_plan").expect("catalogue");
    assert!(g.lines.iter().any(|l| l.starts_with(name)), "{:?}", g.lines);
    h.assert_text("Re-apply 1 setting");

    h.click_in_page("Cancel", Some(WidgetType::Button));
    assert!(h.app.confirm.is_none() && h.app.test_actions.is_empty() && h.app.busy.is_none());
    // The finding is still there: nothing was re-applied.
    assert_eq!(h.app.drift_now().map(|r| r.items.len()), Some(1));
}

#[test]
fn overview_links_drift_to_diagnostics_and_forget_only_changes_the_state_file() {
    let scratch = Scratch::new("drift-forget");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Overview);
    let line = "1 change you applied with Warden";
    assert!(!h.has_text(line), "no drift read yet: no line");
    h.app.drift = Some(drift_report());
    h.app.tweak_backups.insert("power_plan");
    h.app.statuses.insert("power_plan", Status::NotApplied);
    h.steps(2);
    h.assert_text(line);
    // All of it can be read next to its button, in the smallest window too.
    let text = h.text_rect(line).unwrap();
    let (_, button) = h.find("Review", Some(WidgetType::Button), |_| true).unwrap();
    assert!(text.right() <= button.left(), "{text:?} runs under {button:?}");
    // Undone since the check: nothing to report any more.
    h.app.tweak_backups.remove("power_plan");
    h.steps(2);
    assert!(!h.has_text(line), "Warden no longer holds it");
    h.app.tweak_backups.insert("power_plan");
    h.steps(2);

    h.click_in_page("Review", Some(WidgetType::Button));
    assert_eq!(h.app.page, Page::Diagnostics);
    // The finding is open: Forget is under its details.
    h.click_in_page("Forget", Some(WidgetType::Button));
    assert_eq!(h.app.drift_now().map(|r| r.items.len()), Some(1), "asks once more first");
    h.steps(40);
    h.click_in_page("Stop reporting it", Some(WidgetType::Button));

    let r = h.app.drift_now().unwrap();
    assert!(r.items.is_empty() && r.accepted == ["power_plan"], "{r:?}");
    assert!(h.app.confirm.is_none() && h.app.test_actions.is_empty() && h.app.busy.is_none(), "nothing applied");
    assert!(h.app.toasts.last().is_some_and(|t| t.ok && t.text.contains("Nothing on your PC changed")));
    let (saved, _) = crate::drift::parse(&std::fs::read(scratch.dir.join("drift-state.json")).unwrap()).unwrap();
    assert!(saved.accepted.contains_key("power_plan"));
    // Settings aside: another test's save can land in this folder.
    let files: Vec<_> = std::fs::read_dir(&scratch.dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| !n.to_string_lossy().starts_with("settings.json"))
        .collect();
    assert_eq!(files, ["drift-state.json"], "only the drift state was written");

    // Back on Overview: no line any more.
    h.go(Page::Overview);
    assert!(!h.has_text(line));
    // Applied again with Warden: the Forget ends, and so does what was said
    // about the last time it was lost.
    let path = scratch.dir.join("drift-state.json");
    let read = || crate::drift::parse(&std::fs::read(&path).unwrap()).unwrap().0;
    let mut saved = read();
    let seen = crate::drift::Seen { since: 1, cause: crate::drift::Cause::Unknown };
    saved.drifted.insert("power_plan".into(), seen.clone());
    saved.save(&path).unwrap();
    let r = h.app.drift.as_mut().unwrap();
    let (id, since) = ("power_plan".to_string(), 1);
    r.items.push(crate::drift::Drifted { id, partial: false, cause: seen.cause, since });
    h.app.statuses.insert("power_plan", Status::Applied);
    let holding = h.app.drift_now().unwrap().holding;
    h.app.drift_end_forgets();
    assert_eq!(h.app.drift_now().unwrap().holding, holding, "still counted as in place");
    let saved = read();
    assert!(saved.accepted.is_empty() && saved.drifted.is_empty());
    assert!(h.app.drift.as_ref().unwrap().items.is_empty());
}

/// Expected off, found on, then switched off with Warden: the row follows
/// without another "Run checklist", and nothing is read again and again.
#[test]
fn an_expectation_follows_a_change_made_in_warden() {
    use crate::audit::ConfigState;
    use crate::readiness::{SessionFacts, Verdict};
    let facts = |recording| SessionFacts {
        game_mode: ConfigState::Enabled,
        background_recording: recording,
        power_plans: Ok(vec![]),
    };
    let scratch = Scratch::new("expect-after-apply");
    let mut settings = test_settings();
    settings.expectations.background_recording = Some(false);
    let mut h = Harness::new(&scratch, settings, MIN_SIZE);
    h.go(Page::Overview);
    assert!(!h.app.ready.wants_facts(), "never read before it is asked for");
    let row = |h: &Harness| h.app.readiness_report().1.checks.into_iter().find(|c| c.id == "game_dvr").unwrap();
    h.scroll_to(|h| h.find("Run checklist", Some(WidgetType::Button), |_| true)).expect("button");
    h.click_in_page("Run checklist", Some(WidgetType::Button));
    h.app.ready.finish_facts(facts(ConfigState::Enabled));
    h.steps(2);
    assert_eq!(row(&h).verdict, Verdict::NeedsAttention);
    assert!(!h.app.ready.wants_facts());

    let applied = || super::Msg::ActionDone {
        ok: true,
        text: "Applied".into(),
        after: super::After { tweaks: true, ..Default::default() },
    };
    h.app.tx.send(applied()).unwrap();
    h.steps(2);
    assert!(h.app.ready.wants_facts(), "read again after the change");
    // Another change while that read runs: its answer may be old, so it is
    // dropped and read once more.
    h.app.tx.send(applied()).unwrap();
    h.steps(2);
    h.app.ready.finish_facts(facts(ConfigState::Enabled));
    h.steps(2);
    h.app.ready.finish_facts(facts(ConfigState::Disabled));
    h.steps(2);
    assert_eq!(row(&h).verdict, Verdict::Optimized);
    h.steps(5);
    assert!(!h.app.ready.wants_facts(), "no read in a loop");
    // Back on Overview: read once.
    h.go(Page::Tweaks);
    h.go(Page::Overview);
    assert!(h.app.ready.wants_facts());
}

/// "Edit expectations" before anything was read: one read, and its answer is
/// used. Asking on every frame threw it away and read again without end.
#[test]
fn the_expectations_editor_reads_the_pc_once() {
    use crate::audit::ConfigState;
    let scratch = Scratch::new("expect-editor");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Overview);
    h.scroll_to(|h| h.find("Edit expectations", Some(WidgetType::Button), |_| true)).expect("button");
    h.click_in_page("Edit expectations", Some(WidgetType::Button));
    h.steps(4);
    h.app.ready.finish_facts(crate::readiness::SessionFacts {
        game_mode: ConfigState::Enabled,
        background_recording: ConfigState::Disabled,
        power_plans: Ok(vec![]),
    });
    h.steps(4);
    assert!(!h.app.ready.wants_facts(), "no second read");
    assert!(h.app.readiness_facts().is_some());
}

/// Live ping is off until it's started: the row says so and Overview's score
/// doesn't wait for it.
#[test]
fn overview_says_live_ping_is_off_and_scores_without_it() {
    let scratch = Scratch::new("ping-off");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.app.ping.set_user_stopped(true); // as the start does while the setting is off
    h.go(Page::Overview);
    let row = |h: &Harness| h.app.readiness_report().1.checks.into_iter().find(|c| c.id == "network_stability");
    assert_eq!(row(&h).unwrap().detail, crate::readiness::NETWORK_PING_OFF);
    let text = h.scroll_to(|h| h.text_rect(crate::readiness::NETWORK_PING_OFF)).expect("the row isn't shown");
    assert!(text.right() <= MIN_SIZE.x, "{text:?}");
    // Started: the row is a check again.
    h.app.ping.set_user_stopped(false);
    assert_eq!(row(&h).unwrap().detail, crate::readiness::NETWORK_NOT_MEASURED);
}

#[test]
fn copy_system_report_puts_the_report_on_the_clipboard() {
    let scratch = Scratch::new("report");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Hardware);
    // Disabled until the hardware has been read.
    let (info, _) = h.find("Copy system report", Some(WidgetType::Button), |_| true).expect("button");
    assert!(!info.enabled);

    let intel = simulated_intel(FIXTURE_PC);
    let cpu = intel.inventory.cpu.clone().expect("fixture CPU");
    h.app.intel.data = Some(intel);
    h.steps(2);
    h.click_in_page("Copy system report", Some(WidgetType::Button));
    let report = h.copied.last().expect("nothing was copied");
    assert!(report.starts_with(&format!("Warden {} system report", super::APP_VERSION)), "{report}");
    assert!(report.contains(cpu.trim()), "{report}");
    h.assert_text("System report copied");
    assert!(h.app.test_actions.is_empty());
}

/// The update check runs when its button is pressed and at no other time,
/// and the page shows each result.
#[test]
fn updates_are_checked_only_when_asked() {
    use super::pages::Update;
    use crate::app_update::Found;
    let scratch = Scratch::new("updates");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Settings);
    h.steps(5);
    assert!(h.app.test_actions.is_empty());
    h.scroll_to(|h| h.text_rect("Asks GitHub for the newest version")).expect("the row is on the page");
    h.click_in_page("Check for updates", Some(WidgetType::Button));
    assert_eq!(h.app.test_actions, ["Checking for updates"]);
    h.scroll_to(|h| h.text_rect("Checking…")).expect("says it is checking");
    let (info, _) = h.find("Check for updates", Some(WidgetType::Button), |_| true).expect("button");
    assert!(!info.enabled, "one at a time");
    for (result, shown) in [
        (Ok(Found::UpToDate), "You have the newest version"),
        (Ok(Found::Newer("9.9.9".into())), "Warden 9.9.9 is out"),
        (Err("the server answered 403".to_string()), "Couldn't check: the server answered 403."),
    ] {
        *h.app.update_check.lock().unwrap() = Update::Done(result);
        h.steps(3);
        h.scroll_to(|h| h.text_rect(shown)).unwrap_or_else(|| panic!("{shown}"));
    }
    assert_eq!(h.app.test_actions.len(), 1);
}

/// A damaged profiles.json doesn't block switching: a copy is kept, the page
/// says what happened, and only a save replaces the file.
#[test]
fn a_damaged_profiles_file_is_kept_and_replaced() {
    let scratch = Scratch::new("bad-profiles");
    let path = scratch.dir.join("profiles.json");
    std::fs::write(&path, "{ not json").unwrap();
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Profiles);
    h.scroll_to(|h| h.text_rect("profiles.json was damaged")).expect("the page says so");
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json", "only a save replaces it");
    let copies = || {
        std::fs::read_dir(&scratch.dir)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("profiles.corrupt-"))
            .count()
    };
    assert_eq!(copies(), 1);
    assert!(crate::profiles::ProfileStore::load().save().is_ok());
    assert!(!crate::profiles::ProfileStore::load().restarted);
    assert_eq!(copies(), 1);
}

/// The DNS results at the smallest window: "best" only with a clear lead, Use
/// only for Warden's own choices, and the question names what it changes.
#[test]
fn dns_results_and_the_question_before_a_switch() {
    use crate::net_dns::{DnsAdapter, DnsResult};
    let scratch = Scratch::new("dns-results");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    let result = |name: &str, ip: &str, score: f64| DnsResult {
        name: name.into(),
        primary: ip.into(),
        v4: vec![ip.into()],
        v6: Vec::new(),
        cached_ms: Some(score),
        uncached_ms: Some(score),
        jitter_ms: 0.5,
        loss_pct: 0.0,
        score,
        is_current: name.starts_with("Current"),
    };
    let adapter = |name: &str, tunnel: bool, servers: &[&str]| DnsAdapter {
        if_index: 7,
        guid: String::new(),
        name: name.into(),
        tunnel,
        routed: true,
        routers: vec!["192.168.1.1".into()],
        servers: servers.iter().map(|s| s.to_string()).collect(),
    };
    let set = |h: &mut Harness, quad9: f64| {
        let mut b = h.app.bench.lock().unwrap();
        b.finished = true;
        b.results = vec![
            result("Current: 192.168.1.1", "192.168.1.1", 60.0),
            result("Cloudflare", "1.1.1.1", 20.0),
            result("Quad9", "9.9.9.9", quad9),
        ];
    };
    // Ethernet has Cloudflare, Wi-Fi still has the router: Use stays on for both choices.
    h.app.set_dns_adapters(vec![
        adapter("Ethernet", false, &["1.1.1.1"]),
        adapter("Wi-Fi", false, &["192.168.1.53"]),
        adapter("NordLynx", true, &["10.5.0.1"]),
    ]);
    let uses = |h: &Harness| {
        h.widgets().into_iter().filter(|(i, _)| i.label.as_deref() == Some("Use")).map(|(i, _)| i.enabled).collect()
    };
    set(&mut h, 22.0);
    h.go(Page::Latency);
    assert!(h.scroll_to(|h| h.text_rect("The first 2 are about equal")).is_some(), "{:?}", h.shown());
    assert!(!h.has_text("best"), "{:?}", h.shown());
    let on: Vec<bool> = uses(&h);
    assert_eq!(on, [true, true], "one for each of Warden's choices, none for the router");
    assert!(h.has_text("192.168.1.1") && !h.has_text("Current: 192.168.1.1"), "{:?}", h.shown());
    set(&mut h, 50.0);
    h.steps(2);
    assert!(h.scroll_to(|h| h.text_rect("best")).is_some(), "{:?}", h.shown());
    assert!(!h.has_text("about equal"));

    h.click_in_page("Use", Some(WidgetType::Button));
    h.steps(2);
    for text in [
        "Set DNS on Ethernet, Wi-Fi to Cloudflare:",
        "What it provides may stop working",
        "keep their own DNS (NordLynx)",
    ] {
        h.assert_text(text);
    }
    let (_, button) = h.find("Use this DNS", None, |_| true).expect("the question's button is on screen");
    assert!(button.bottom() <= MIN_SIZE.y && button.right() <= MIN_SIZE.x, "{button:?}");
    h.key(egui::Key::Escape);
    // Cloudflare on every adapter but the VPN: nothing to switch to.
    h.app.set_dns_adapters(vec![adapter("Ethernet", false, &["1.1.1.1"]), adapter("NordLynx", true, &["10.5.0.1"])]);
    h.steps(2);
    let on: Vec<bool> = uses(&h);
    assert_eq!(on, [false, true]);
    assert!(h.app.test_actions.is_empty(), "{:?}", h.app.test_actions);
}

/// A repair that failed, and one that waits for a restart: the page keeps the
/// check's result and says both, all inside the smallest window.
#[test]
fn windows_page_keeps_known_damage_and_says_what_is_left() {
    use crate::repair::{FilesRecord, FilesResult, Saved, StoreHealth, StoreRecord};
    let scratch = Scratch::new("repair-page");
    let save = |s: &Saved| {
        std::fs::write(scratch.dir.join("windows-checks.json"), serde_json::to_vec(s).unwrap()).unwrap();
    };
    let mut saved = Saved {
        store: Some(StoreRecord {
            at: crate::util::now(),
            state: Some(StoreHealth::Repairable),
            error: Some("Error: 0x800f0906".into()),
            ..Default::default()
        }),
        files: None,
    };
    save(&saved);
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Windows);
    let shown = |h: &mut Harness, text: &str| {
        let r = h.scroll_to(|h| h.text_rect(text)).unwrap_or_else(|| panic!("{text:?} isn't shown"));
        assert!(r.right() <= MIN_SIZE.x, "{text:?} is cut off: {r:?}");
    };
    shown(&mut h, "Damaged, can be repaired");
    shown(&mut h, "The repair didn't finish: Error: 0x800f0906");
    shown(&mut h, "Run Quick component store check, and start the repair within 5 minutes.");
    assert!(!h.has_text("Check failed") && !h.has_text("Restart Windows to finish"));

    saved.store = Some(StoreRecord {
        at: crate::util::now(),
        state: Some(StoreHealth::Healthy),
        restart: true,
        ..Default::default()
    });
    let files = |result, error: Option<&str>| {
        Some(FilesRecord { at: 1, result: Some(result), error: error.map(String::from), ..Default::default() })
    };
    saved.files = files(FilesResult::Violations, Some("access denied"));
    save(&saved);
    h.steps(2);
    shown(&mut h, "Restart Windows to finish the repair");
    shown(&mut h, "The repair didn't finish: access denied");
    shown(&mut h, "Run System file check, then Quick component store check");

    saved.files = files(FilesResult::NotRepaired, None);
    save(&saved);
    h.steps(2);
    shown(&mut h, "Run the full component store scan next");
    assert!(h.find("Repair system files…", Some(WidgetType::Button), |_| true).is_none());
}

/// Unreadable records aren't "no games": their priorities may still be set.
#[test]
fn games_page_says_when_the_records_cant_be_read() {
    let scratch = Scratch::new("games-unread");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Games);
    h.scroll_to(|h| h.text_rect("No games yet")).expect("nothing set");
    h.app.tx.send(super::Msg::Priorities(Err("Warden's protected backup is damaged.".into()))).unwrap();
    h.steps(2);
    let r = h.scroll_to(|h| h.text_rect("Warden's protected backup is damaged.")).expect("the reason");
    assert!(r.right() <= MIN_SIZE.x, "{r:?}");
    assert!(h.has_text("may still be in effect") && !h.has_text("No games yet"));
    h.app.tx.send(super::Msg::Priorities(Ok(Vec::new()))).unwrap();
    h.steps(2);
    assert!(h.has_text("No games yet"));
}

/// Turning Realtek's audio entry off says what may stop; turning it on doesn't.
#[test]
fn turning_off_realtek_audio_warns_first() {
    let scratch = Scratch::new("startup-realtek");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Startup);
    for (enabled, button) in [(true, "Disable"), (false, "Enable")] {
        h.app.startup_test_entry("RtkAudUService", r"C:\Windows\System32\RtkAudUService64.exe", enabled);
        h.steps(2);
        let note = h.scroll_to(|h| h.text_rect("It can't recognise every one")).expect("the page says so");
        assert!(note.right() <= MIN_SIZE.x, "{note:?}");
        h.click_in_page(button, Some(WidgetType::Button));
        h.steps(2);
        assert!(matches!(h.app.confirm, Some(Confirm::Generic(_))), "{button} asks first");
        assert_eq!(h.has_text("may stop working"), enabled);
        h.click_in_page("Cancel", Some(WidgetType::Button));
    }
    assert!(h.app.test_actions.is_empty());
}

/// An antivirus entry can't be turned off here, but one that is off already
/// can be turned on again.
#[test]
fn an_antivirus_that_is_off_can_be_turned_on_again() {
    let scratch = Scratch::new("startup-antivirus");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    h.go(Page::Startup);
    for (enabled, button) in [(true, "Disable"), (false, "Enable")] {
        h.app.startup_test_entry("TotalAV", r"C:\Program Files (x86)\TotalAV\TotalAV.exe", enabled);
        h.steps(2);
        assert!(h.scroll_to(|h| h.text_rect("Protected")).is_some());
        let (info, _) = h.scroll_to(|h| h.find(button, Some(WidgetType::Button), |_| true)).unwrap();
        assert_eq!(info.enabled, !enabled, "{button}");
    }
    h.click_in_page("Enable", Some(WidgetType::Button));
    h.steps(2);
    assert!(h.app.confirm.is_some(), "asks first");
}

/// A Debloat change that no longer holds leaves the notice once it is
/// restored: the status read covers it, and Debloat's actions start one.
#[test]
fn a_restored_debloat_change_ends_the_drift_notice() {
    let scratch = Scratch::new("drift-debloat");
    let mut h = Harness::new(&scratch, test_settings(), MIN_SIZE);
    assert!(h.app.status_ids().contains(&"svc_maps"));
    for restore in [true, false] {
        h.app.debloat_test_confirm("svc_maps", restore);
        let Some(Confirm::Generic(g)) = h.app.confirm.take() else { panic!("no confirmation") };
        assert!(g.after.tweaks, "{}", g.title);
    }
    let mut r = drift_report();
    r.items[0].id = "svc_maps".into();
    h.app.drift = Some(r);
    let read = |h: &mut Harness, backup: bool| {
        let gen = h.app.tweak_gen;
        h.app
            .tx
            .send(super::Msg::Statuses { gen, list: vec![("svc_maps", Status::NotApplied, backup, None)] })
            .unwrap();
        h.steps(2);
        h.app.drift_now().unwrap().items.len()
    };
    assert_eq!(read(&mut h, true), 1, "still Warden's change");
    assert_eq!(read(&mut h, false), 0, "restored");
}
