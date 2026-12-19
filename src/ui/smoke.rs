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
    let saved = (0..100).any(|_| {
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
    h.assert_text("Restore every tweak Warden changed");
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
    h.app.statuses.insert("power_plan", Status::NotApplied);
    h.steps(2);
    h.assert_text(line);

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
    let files: Vec<_> = std::fs::read_dir(&scratch.dir).unwrap().flatten().map(|e| e.file_name()).collect();
    assert_eq!(files, ["drift-state.json"], "only the drift state was written");

    // Back on Overview: no line any more.
    h.go(Page::Overview);
    assert!(!h.has_text(line));
    // Applied again with Warden: the Forget ends.
    h.app.statuses.insert("power_plan", Status::Applied);
    h.app.drift_end_forgets();
    let (saved, _) = crate::drift::parse(&std::fs::read(scratch.dir.join("drift-state.json")).unwrap()).unwrap();
    assert!(saved.accepted.is_empty());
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
