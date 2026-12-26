//! Window lifecycle: close routing (X, Alt+F4, Exit),
//! hide-to-tray, and visibility tracking for pausing page workers.
//!
//! Rules (docs/design/v0.4-features.md, section 2.I):
//! - One pure decision, `decide_close`, for every close path.
//! - Warden hides only when the user enabled "Close to tray" AND the tray
//!   icon is confirmed working (`tray_ready`) AND Warden isn't exiting. In
//!   every other case closing works exactly as in v0.3.
//! - Exit (tray menu) closes; during a change it waits like X does, with the
//!   window shown so the user sees why. Session end always closes at once.
//!
//! eframe 0.31 behaviour this relies on (verified in eframe/src/native/
//! epi_integration.rs): when the root viewport's `close_requested` flag is
//! set, the app closes unless that frame's output contains
//! `ViewportCommand::CancelClose`. Alt+F4 sets the flag directly; the
//! title-bar X sends `ViewportCommand::Close`, which sets it on the next frame.

use eframe::egui::{self, ViewportCommand};

use super::pages::Page;
use super::WardenApp;

/// How long after a refused hide closing again exits instead.
const HIDE_REFUSED_FOR: std::time::Duration = std::time::Duration::from_secs(30);

/// The window has drawn at least once (see `window_opened`).
static WINDOW_OPENED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the window ever opened, so a later failure is worded for one that
/// was in use.
pub(crate) fn window_opened() -> bool {
    WINDOW_OPENED.load(std::sync::atomic::Ordering::Relaxed)
}

/// What a close request should do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum CloseAction {
    Close,
    HideToTray,
    /// A change is running: stay open until it's done, then close. Asking
    /// again closes at once.
    WaitForChange,
}

/// Pure close decision (unit-tested).
pub(in crate::ui) fn decide_close(
    minimize_to_tray: bool,
    tray_ready: bool,
    exiting: bool,
    changing: bool,
    asked_before: bool,
) -> CloseAction {
    if minimize_to_tray && tray_ready && !exiting {
        CloseAction::HideToTray
    } else if changing && !asked_before && !exiting {
        CloseAction::WaitForChange
    } else {
        CloseAction::Close
    }
}

/// The app is closing for good: Exit was chosen, or the tray gave up on a
/// window it could not show again (`tray::gave_up`, process-wide, so a tray
/// created later can never turn that close into a hide).
pub(in crate::ui) fn closing_for_good(exiting: bool, gave_up: bool) -> bool {
    exiting || gave_up
}

/// What a frame does about a pending tray restore (pure, unit-tested).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::ui) enum RevealStep {
    /// No restore pending.
    Idle,
    /// First frame of a pending restore: draw the UI (window still cloaked).
    DrawFirst,
    /// That frame was presented: show the window now.
    ShowNow,
}

pub(in crate::ui) fn reveal_step(pending: bool, armed: bool) -> RevealStep {
    match (pending, armed) {
        (false, _) => RevealStep::Idle,
        (true, false) => RevealStep::DrawFirst,
        (true, true) => RevealStep::ShowNow,
    }
}

/// New value of the app's `hidden` (skip drawing) from the tray's
/// `draws_hidden`; None = unchanged. Not touched while exiting.
pub(in crate::ui) fn reconcile_hidden(app_hidden: bool, tray_draws_hidden: bool, exiting: bool) -> Option<bool> {
    (!exiting && app_hidden != tray_draws_hidden).then_some(tray_draws_hidden)
}

/// Drop a dead tray (icon gone) now? Not while exiting, and not while a
/// restore is pending: that reveal completes first, so no blank frame shows.
pub(in crate::ui) fn drop_dead_tray(dead: bool, pending: bool, exiting: bool) -> bool {
    dead && !pending && !exiting
}

/// Window-level state owned by the UI lifecycle; the tray module reads and updates it
/// only through the methods below.
#[derive(Default)]
pub(in crate::ui) struct WindowLife {
    /// Live tray icon (only while `minimize_to_tray` is on and init succeeded).
    pub tray: Option<crate::tray::Tray>,
    /// Why the tray isn't available (shown under the setting with Try again).
    pub tray_error: Option<String>,
    /// Init already attempted for the current setting value (retries are
    /// explicit: toggling the setting or Try again).
    tray_attempted: bool,
    /// Exiting (tray menu, session end): never hide or wait.
    pub exiting: bool,
    /// Close was asked while a change was running: close once it's done.
    pub close_when_done: bool,
    /// When hiding to the notification area was last refused: closing again
    /// soon after exits, so there is always a way out.
    pub hide_refused: Option<std::time::Instant>,
    /// Set by the tray module only after its icon was added successfully;
    /// cleared on any tray failure or teardown.
    pub tray_ready: bool,
    /// Hidden to the notification area.
    pub hidden: bool,
    /// Last visibility reported to the pages (None until the first frame).
    last_visible: Option<bool>,
    /// Display scale last seen, and when to check that the window still fits after it changed.
    scale: f32,
    fit_check: Option<(f64, [i32; 4])>,
    /// Native window handle as of the current frame (0 = unknown). Re-read
    /// every frame, never cached across window re-creation.
    pub hwnd: isize,
    /// Window that already carries the instance property.
    marked_hwnd: isize,
    /// A pending tray restore has had its full frame drawn (still cloaked):
    /// the next frame shows the window.
    reveal_armed: bool,
}

/// The window tagged by `mark_instance_window` (0: none).
static MARKED: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

/// Closing: a second launch must not bring this window forward (it can stay
/// for a few seconds while work ends) but wait for the end and open itself.
pub(in crate::ui) fn unmark_instance_window() {
    let hwnd = MARKED.swap(0, std::sync::atomic::Ordering::Relaxed);
    if hwnd == 0 {
        return;
    }
    let name = crate::util::wide(crate::util::INSTANCE_PROP);
    // SAFETY: our own window, still open while eframe calls on_exit; the
    // property was a plain marker value.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::RemovePropW(
            hwnd as windows_sys::Win32::Foundation::HWND,
            name.as_ptr(),
        );
    }
}

/// Tag our own window so a second launch can find it (see main.rs). The
/// property is a plain marker (value 1); Windows drops it with the window.
fn mark_instance_window(hwnd: isize) {
    MARKED.store(hwnd, std::sync::atomic::Ordering::Relaxed);
    crate::helper::client::set_owner(hwnd);
    let name = crate::util::wide(crate::util::INSTANCE_PROP);
    // SAFETY: hwnd is this frame's handle of our own window; marker value only.
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::SetPropW(
            hwnd as windows_sys::Win32::Foundation::HWND,
            name.as_ptr(),
            1 as windows_sys::Win32::Foundation::HANDLE,
        );
    }
}

/// Current native HWND of the eframe window, if Windows/winit exposes it.
fn current_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

/// The window's rectangle and the work area of the screen it is on, in pixels:
/// [left, top, right, bottom] each.
fn window_and_work_area(hwnd: isize) -> Option<([i32; 4], [i32; 4])> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect;
    let zero = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let (mut win, mut mi) =
        (zero, MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, rcMonitor: zero, rcWork: zero, dwFlags: 0 });
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: `h` is this frame's handle of our own window; both calls only
    // fill structures that outlive them, and cbSize is set.
    let ok = unsafe {
        GetWindowRect(h, &mut win) != 0 && GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi) != 0
    };
    let a = |r: RECT| [r.left, r.top, r.right, r.bottom];
    ok.then(|| (a(win), a(mi.rcWork)))
}

/// Pure: the size and position, in points, for a window that became larger
/// than its screen's work area. None when its size fits: where the user put it
/// is their choice.
fn refit(win: [i32; 4], work: [i32; 4], scale: f32) -> Option<([f32; 2], [f32; 2])> {
    let (w, h) = (win[2] - win[0], win[3] - win[1]);
    let (room_w, room_h) = (work[2] - work[0], work[3] - work[1]);
    if scale <= 0.0 || room_w <= 0 || room_h <= 0 || (w <= room_w && h <= room_h) {
        return None;
    }
    let (nw, nh) = (w.min(room_w), h.min(room_h));
    let (x, y) = (win[0].clamp(work[0], work[2] - nw), win[1].clamp(work[1], work[3] - nh));
    Some(([nw as f32 / scale, nh as f32 / scale], [x as f32 / scale, y as f32 / scale]))
}

impl WardenApp {
    /// Start of every frame: refresh the HWND, route Alt+F4 / system close,
    /// and report visibility changes.
    pub(in crate::ui) fn lifecycle_frame(&mut self, ctx: &egui::Context, frame: &eframe::Frame) {
        // From the second frame on: the first one is shown after this.
        if self.life.last_visible.is_some() {
            WINDOW_OPENED.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        self.life.hwnd = current_hwnd(frame);
        if self.life.hwnd != 0 && self.life.marked_hwnd != self.life.hwnd {
            mark_instance_window(self.life.hwnd);
            self.life.marked_hwnd = self.life.hwnd;
        }

        self.tray_frame();
        self.fit_after_scaling(ctx);

        if ctx.input(|i| i.viewport().close_requested()) {
            match self.close_action() {
                CloseAction::Close => {} // let eframe close
                CloseAction::WaitForChange => {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.wait_then_close();
                }
                CloseAction::HideToTray => {
                    ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                    self.hide_to_tray();
                }
            }
        }

        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        let visible = !minimized && !self.life.hidden;
        if self.life.last_visible != Some(visible) {
            // Pages start out assuming a visible window, so the first frame is
            // reported only if it is NOT visible (e.g. started minimised).
            let first = self.life.last_visible.is_none();
            self.life.last_visible = Some(visible);
            if !first || !visible {
                self.visibility_changed(visible);
            }
        }
    }

    /// The display scale changed while Warden was open (in Settings, or by
    /// moving it to another screen): Windows scales the window with it, which
    /// can make it taller than the screen. Checked once it has stopped moving.
    fn fit_after_scaling(&mut self, ctx: &egui::Context) {
        const SETTLED_S: f64 = 0.6;
        let (now, scale) = ctx.input(|i| (i.time, i.viewport().native_pixels_per_point.unwrap_or(0.0)));
        if scale <= 0.0 || self.life.hwnd == 0 {
            return;
        }
        let before = std::mem::replace(&mut self.life.scale, scale);
        if before != scale && before != 0.0 {
            self.life.fit_check = Some((now + SETTLED_S, [0; 4]));
        }
        let Some((due, last)) = self.life.fit_check else { return };
        // Checked once it is back on screen; no repaints until then.
        if self.life.hidden || ctx.input(|i| i.viewport().minimized == Some(true)) {
            return;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        let Some((win, work)) = window_and_work_area(self.life.hwnd) else { return };
        if win != last {
            self.life.fit_check = Some((now + SETTLED_S, win));
            return;
        }
        if now < due {
            return;
        }
        self.life.fit_check = None;
        if ctx.input(|i| i.viewport().maximized == Some(true)) {
            return;
        }
        // The smallest size follows the screen too, or the window couldn't shrink.
        let room = |i: usize| (work[i + 2] - work[i]) as f32 / scale;
        let least = crate::MIN_WINDOW_SIZE;
        let min = egui::vec2(least[0].min(room(0)).max(640.0), least[1].min(room(1)).max(420.0));
        // egui multiplies these by its own zoom (Ctrl and +) as well.
        let zoom = ctx.zoom_factor();
        ctx.send_viewport_cmd(ViewportCommand::MinInnerSize(min / zoom));
        if let Some((size, at)) = refit(win, work, scale) {
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(egui::Vec2::from(size) / zoom));
            ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::Pos2::from(at) / zoom));
        }
    }

    pub(in crate::ui) fn close_action(&self) -> CloseAction {
        let refused = self.life.hide_refused.is_some_and(|t| t.elapsed() < HIDE_REFUSED_FOR);
        decide_close(
            self.settings.minimize_to_tray && !refused && !self.life.close_when_done,
            self.life.tray_ready,
            closing_for_good(self.life.exiting, crate::tray::gave_up()),
            self.busy.is_some(),
            self.life.close_when_done,
        )
    }

    fn wait_then_close(&mut self) {
        self.life.close_when_done = true;
        let what = self.busy.clone().unwrap_or_default();
        self.toast(false, format!("{what} isn't finished. Warden closes when it's done. Close again to close it now."));
    }

    /// A change finished while a close was waiting for it: close now. If it
    /// failed, Warden stays open so its message can be read.
    pub(in crate::ui) fn close_after_change(&mut self, ok: bool) {
        if std::mem::take(&mut self.life.close_when_done) && ok {
            // The user asked to close: don't try to hide again instead.
            self.life.hide_refused = Some(std::time::Instant::now());
            self.ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    /// Title-bar X.
    pub(in crate::ui) fn request_close(&mut self) {
        match self.close_action() {
            CloseAction::Close => self.ctx.send_viewport_cmd(ViewportCommand::Close),
            CloseAction::WaitForChange => self.wait_then_close(),
            CloseAction::HideToTray => self.hide_to_tray(),
        }
    }

    /// Session end, and tray "Exit" when nothing has to be waited for: closes.
    pub(in crate::ui) fn exit_app(&mut self) {
        self.life.exiting = true;
        // Remove the icon now rather than relying on drop order at exit.
        self.drop_tray();
        self.ctx.send_viewport_cmd(ViewportCommand::Close);
    }

    /// Hide the window to the notification area. Only reachable when the tray
    /// is confirmed working (see `decide_close`). The tray hides with a DWM
    /// cloak and refuses (window left visible and unchanged) unless its icon
    /// is confirmed present and the cloak is confirmed applied; the refusal is
    /// shown as a toast. Warden is never hidden without a way back.
    fn hide_to_tray(&mut self) {
        if !self.life.tray_ready || self.life.hwnd == 0 {
            return;
        }
        self.flush_settings(true);
        let Some(result) = self.life.tray.as_ref().map(|t| t.hide()) else { return };
        // Ok can also mean a restore won while hiding: the tray knows.
        let hidden = self.life.tray.as_ref().is_some_and(|t| t.draws_hidden());
        match result {
            Ok(()) if hidden => {
                self.life.hide_refused = None;
                self.life.hidden = true;
                // Pause page workers now: no further frame may report the
                // change before the window is restored.
                if self.life.last_visible != Some(false) {
                    self.life.last_visible = Some(false);
                    self.visibility_changed(false);
                }
            }
            Ok(()) => {}
            Err(e) => {
                self.life.hide_refused = Some(std::time::Instant::now());
                self.toast(false, format!("{e} Close again to exit Warden."));
            }
        }
    }

    /// The tray has shown the window again.
    fn window_restored(&mut self) {
        self.life.hidden = false;
        self.ctx.request_repaint();
    }

    // -----------------------------------------------------------------------
    // Tray (contract: src/tray.rs)
    // -----------------------------------------------------------------------

    /// Per frame: create the tray if wanted, apply its events, detect failure.
    fn tray_frame(&mut self) {
        if self.settings.minimize_to_tray
            && self.life.tray.is_none()
            && !self.life.tray_attempted
            && self.life.hwnd != 0
        {
            self.init_tray();
        }
        if let Some(t) = &self.life.tray {
            // A pending restore: the first such frame draws the UI (still
            // cloaked); at the start of the next one the window is shown, so
            // the user never sees a blank frame.
            match reveal_step(t.is_hidden() && !t.draws_hidden(), self.life.reveal_armed) {
                RevealStep::Idle => self.life.reveal_armed = false,
                RevealStep::DrawFirst => {
                    self.life.reveal_armed = true;
                    self.ctx.request_repaint();
                }
                RevealStep::ShowNow => {
                    self.life.reveal_armed = false;
                    t.finish_reveal();
                }
            }
            if self.life.hidden {
                // One DWM query: if the cloak is gone (DWM restarted), the
                // tray restores the window properly.
                t.check_hidden();
            }
        }
        let (events, dead, draws_hidden, pending) = match &self.life.tray {
            Some(t) => (t.take_events(), !t.is_alive(), t.draws_hidden(), t.is_hidden() && !t.draws_hidden()),
            None => (Vec::new(), false, false, false),
        };
        for e in events {
            self.tray_event(e);
        }
        if self.life.tray.is_some() {
            // The tray decides (a failed restore leaves it hidden).
            match reconcile_hidden(self.life.hidden, draws_hidden, self.life.exiting) {
                Some(false) => self.window_restored(),
                Some(true) => self.life.hidden = true,
                None => {}
            }
        }
        if self.life.tray.is_some() && drop_dead_tray(dead, pending, self.life.exiting) {
            // The teardown shows a hidden window again (never focusing it
            // while cloaked) and reports a failure outside the window.
            self.drop_tray();
            let lost = "Warden's notification-area icon stopped working. Closing Warden will exit it as usual.";
            self.life.tray_error = Some(lost.into());
            self.toast(false, lost);
        }
        self.life.tray_ready = self.life.tray.as_ref().is_some_and(|t| t.is_alive());
        // The tray gave up on the window: close, even if its ExitRequested
        // was lost (given up during a teardown).
        if crate::tray::gave_up() && !self.life.exiting {
            self.exit_app();
        }
    }

    pub(in crate::ui) fn tray_event(&mut self, e: crate::tray::TrayEvent) {
        use crate::tray::TrayEvent;
        match e {
            TrayEvent::Restored => self.window_restored(),
            TrayEvent::ExitRequested => self.exit_app(),
            TrayEvent::ExitWaits if self.exit_waits() => self.wait_then_close(),
            // The change finished in the meantime.
            TrayEvent::ExitWaits => self.exit_app(),
        }
    }

    /// Would Exit wait for a running change? Asked again, it doesn't.
    fn exit_waits(&self) -> bool {
        self.busy.is_some() && !self.life.close_when_done
    }

    /// Tell the tray, which handles Exit itself (no frame may run while
    /// hidden). Called whenever a change can have started or ended.
    pub(in crate::ui) fn sync_tray_exit(&self) {
        if let Some(t) = &self.life.tray {
            t.set_exit_waits(self.exit_waits());
        }
    }

    /// One full init attempt (the tray undoes partial work itself on Err).
    fn init_tray(&mut self) {
        self.life.tray_attempted = true;
        match crate::tray::Tray::init(self.life.hwnd, self.ctx.clone()) {
            Ok(t) => {
                self.life.tray = Some(t);
                self.life.tray_error = None;
                self.life.hide_refused = None;
            }
            Err(e) => {
                self.life.tray = None;
                self.life.tray_error = Some(e.clone());
                self.toast(false, e);
            }
        }
        self.life.tray_ready = self.life.tray.as_ref().is_some_and(|t| t.is_alive());
    }

    /// Full teardown (icon + subclass) of the current tray, if any. A hidden
    /// window is shown by the teardown, so `hidden` can never stay stuck.
    fn drop_tray(&mut self) {
        if let Some(mut t) = self.life.tray.take() {
            let was_hidden = t.is_hidden() || self.life.hidden;
            t.shutdown();
            if was_hidden {
                self.window_restored();
            }
        }
        self.life.tray_ready = false;
    }

    /// Settings > General: "Close to tray" switch.
    pub(in crate::ui) fn set_minimize_to_tray(&mut self, on: bool) {
        self.settings.minimize_to_tray = on;
        self.settings_dirty = Some(std::time::Instant::now());
        self.drop_tray();
        self.life.tray_error = None;
        self.life.tray_attempted = false;
        if on && self.life.hwnd != 0 {
            self.init_tray();
        }
    }

    /// Settings > General: "Try again" after a tray failure. Tears down
    /// whatever is left, then runs the whole init lifecycle again.
    pub(in crate::ui) fn retry_tray(&mut self) {
        self.drop_tray();
        self.life.tray_error = None;
        if self.settings.minimize_to_tray && self.life.hwnd != 0 {
            self.init_tray();
        }
    }

    pub(in crate::ui) fn window_visible(&self) -> bool {
        self.life.last_visible != Some(false)
    }

    /// The window became visible / not visible (minimised or hidden to tray).
    /// Pages pause anything that only serves what's on screen.
    fn visibility_changed(&mut self, visible: bool) {
        if visible {
            // Messages that came meanwhile get their full time now.
            for t in &mut self.toasts {
                t.born = std::time::Instant::now();
            }
        }
        if self.page == Page::Monitoring {
            self.monitoring_visibility(visible);
        }
        self.ping_visibility(visible);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_larger_than_the_screen_is_made_to_fit() {
        // Measured on a real 1080p screen: 100% changed to 175% while open.
        let work = [0, 0, 1920, 996];
        let (size, at) = refit([100, 0, 1920, 1225], work, 1.75).unwrap();
        assert_eq!((size, at), ([1040.0, 996.0 / 1.75], [100.0 / 1.75, 0.0]));
        // It fits, partly off the screen or not: left where the user put it.
        assert_eq!(refit([1500, 500, 2540, 1200], work, 1.0), None);
        assert_eq!(refit([0, 0, 1920, 996], work, 1.0), None);
        // A screen left of and above the main one.
        let (size, at) = refit([-1900, -1000, -100, 400], [-1920, -1080, 0, 0], 1.0).unwrap();
        assert_eq!((size, at), ([1800.0, 1080.0], [-1900.0, -1080.0]));
        // Nonsense from Windows changes nothing.
        assert_eq!(refit([0, 0, 10, 10], [0, 0, 0, 0], 1.0), None);
        assert_eq!(refit([0, 0, 5000, 5000], work, 0.0), None);
    }

    #[test]
    fn close_decision() {
        use CloseAction::*;
        // Tray off: always close (v0.3 behaviour).
        assert_eq!(decide_close(false, false, false, false, false), Close);
        assert_eq!(decide_close(false, true, false, false, false), Close);
        // Tray on but not working (init failed): close, never hide.
        assert_eq!(decide_close(true, false, false, false, false), Close);
        // Tray on and working: hide.
        assert_eq!(decide_close(true, true, false, false, false), HideToTray);
        // Exit always closes.
        assert_eq!(decide_close(true, true, true, false, false), Close);
        assert_eq!(decide_close(false, false, true, false, false), Close);
        // After a give-up every close is a real close, even with a working
        // (newer) tray and minimize-to-tray on.
        assert_eq!(decide_close(true, true, closing_for_good(false, true), false, false), Close);
        assert_eq!(decide_close(true, true, closing_for_good(false, false), false, false), HideToTray);
        assert!(closing_for_good(true, false));
        // A change is running: wait for it once; asking again closes.
        assert_eq!(decide_close(false, false, false, true, false), WaitForChange);
        assert_eq!(decide_close(false, false, false, true, true), Close);
        assert_eq!(decide_close(false, false, true, true, false), Close, "an exit under way never waits");
        assert_eq!(decide_close(true, true, false, true, false), HideToTray, "the change goes on in the tray");
    }

    /// Frame-by-frame model of the restore handshake between the tray
    /// (`pending`, `draws_hidden`) and the app (`hidden`, `armed`), using the
    /// real decision functions.
    #[test]
    fn two_step_restore_draws_before_showing() {
        // Hidden: tray draws_hidden, app hidden.
        let (mut app_hidden, mut armed) = (true, false);
        let mut shown = false;
        let mut drawn_frames_before_show = 0;
        // A restore request arrives: tray pending (draws_hidden false).
        let mut pending = true;
        for _frame in 0..3 {
            match reveal_step(pending, armed) {
                RevealStep::Idle => armed = false,
                RevealStep::DrawFirst => armed = true,
                RevealStep::ShowNow => {
                    armed = false;
                    pending = false;
                    shown = true;
                }
            }
            let tray_draws_hidden = !shown && !pending;
            if let Some(h) = reconcile_hidden(app_hidden, tray_draws_hidden, false) {
                app_hidden = h;
            }
            if !app_hidden && !shown {
                drawn_frames_before_show += 1;
            }
        }
        assert!(shown);
        assert!(!app_hidden);
        assert_eq!(drawn_frames_before_show, 1, "exactly one full frame drawn while still cloaked");
    }

    #[test]
    fn reveal_and_reconcile_decisions() {
        use RevealStep::*;
        assert_eq!(reveal_step(false, false), Idle);
        assert_eq!(reveal_step(false, true), Idle, "a finished/cancelled restore disarms");
        assert_eq!(reveal_step(true, false), DrawFirst);
        assert_eq!(reveal_step(true, true), ShowNow);
        // Reconcile: tray hid / restore failed -> app hidden; restored -> drawing.
        assert_eq!(reconcile_hidden(false, true, false), Some(true));
        assert_eq!(reconcile_hidden(true, false, false), Some(false));
        assert_eq!(reconcile_hidden(true, true, false), None);
        assert_eq!(reconcile_hidden(false, false, false), None);
        assert_eq!(reconcile_hidden(false, true, true), None, "not while exiting");
        // A dead tray is dropped only when no restore is pending and not exiting.
        assert!(drop_dead_tray(true, false, false));
        assert!(!drop_dead_tray(true, true, false));
        assert!(!drop_dead_tray(true, false, true));
        assert!(!drop_dead_tray(false, false, false));
    }
}
