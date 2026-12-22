//! Notification-area (system tray) icon for "Close to tray" (v0.4).
//!
//! Design and safety rules: docs/design/v0.4-features.md section 2.I.
//!
//! - Native Win32 only (Shell_NotifyIconW + SetWindowSubclass on Warden's own
//!   window, same thread as eframe). No extra process and no polling. Only
//!   three extras, each short-lived or event-driven:
//!     * one one-shot timer (`REVEAL_TIMER`, 250 ms) while a restore is
//!       pending, as the fallback for the two-step reveal;
//!     * one invisible helper window ("STATIC" popup, never shown) that owns
//!       the tray menu while Warden is hidden, destroyed with the tray;
//!     * a short-lived thread per message box when a failure must be shown
//!       outside a possibly invisible window (rate-limited, see
//!       `Shared::report_failure`). The give-up notice is instead shown by
//!       `main` after the event loop (`show_exit_notice`), so the process
//!       stays alive until it is read.
//! - `Tray::init` runs the WHOLE lifecycle (IsWindow check on the handle passed
//!   in, fresh shared state, subclass, message filter for the three messages,
//!   NIM_ADD + NIM_SETVERSION). On any failure everything already done is
//!   undone in reverse order and an Err with a user-facing explanation is
//!   returned. Fixed subclass id + fixed icon id: never duplicates.
//! - IMPORTANT eframe fact (verified in eframe 0.31.1 / winit 0.30 source):
//!   frames only run on WM_PAINT (winit `request_redraw` = RedrawWindow
//!   RDW_INTERNALPAINT), which a hidden window does not reliably receive. So
//!   while Warden is hidden, `App::update` may not run. The subclass procedure
//!   must therefore act on Windows directly:
//!     * Restore (double-click, "Open Warden", `util::RESTORE_MSG` from a second
//!       launch): queue `TrayEvent::Restored` so the app draws one frame while
//!       still cloaked, then uncloak + show + SetForegroundWindow at the start
//!       of the next frame (or from the fallback timer).
//!     * Exit: remove the icon, queue `TrayEvent::ExitRequested`, and make the
//!       app close even if no frame can run while hidden (see `Backend::close_now`).
//!       While a change is running, the first Exit shows the window and queues
//!       `TrayEvent::ExitWaits` instead (see `Tray::set_exit_waits`).
//!     * WM_ENDSESSION: closes at once, also during a change.
//! - TaskbarCreated: NIM_DELETE then NIM_ADD (no duplicates).
//! - WM_NCDESTROY: NIM_DELETE, RemoveWindowSubclass, mark destroyed. After
//!   that the HWND is never used again (Drop only frees memory).
//! - `Drop` == `shutdown()`: idempotent, removes the icon and subclass exactly
//!   once if the window still exists (a hidden window is shown first).
//!
//! Hiding (`Tray::hide`) uses a DWM cloak, not SW_HIDE. Measured (release):
//! a SW_HIDE'd eframe window gets no WM_PAINT, eframe's redraw bookkeeping
//! then keeps the event loop in Poll and one core spins (~60 s CPU per 60 s);
//! a cloaked window keeps WS_VISIBLE, so paints still drain and it idles
//! (tens of ms CPU per 60 s). While hidden the window also has
//! WS_EX_TOOLWINDOW (no taskbar button, not in Alt+Tab) and the `HIDDEN_PROP`
//! property; the app draws nothing while hidden.
//! - Hide is refused (window untouched, Err for a toast) unless the icon is
//!   confirmed present right now, the property is set, and
//!   DwmSetWindowAttribute(DWMWA_CLOAK) succeeds AND the DWMWA_CLOAKED
//!   read-back has the APP bit. Warden is never hidden without a working
//!   icon to bring it back.
//! - Hide order: property -> cloak -> SW_HIDE -> tool-window style ->
//!   SW_SHOWNA. A restore arriving in the middle wins.
//! - Restore (whenever hidden OR our cloak is on): SW_HIDE -> uncloak,
//!   confirmed by read-back (one retry) -> clear tool-window style -> remove
//!   property -> SW_SHOW (+SW_RESTORE if minimised) -> SetForegroundWindow.
//!   The window is not visible while it changes from cloaked to uncloaked, so
//!   it is never focused while cloaked and never shown as a tool window. If
//!   uncloaking fails the window is never focused and keeps its hidden state
//!   (tool window, no taskbar / Alt+Tab entry): with a working icon it stays
//!   restorable and the user is told outside the window (balloon first, a
//!   message box on the second failure in a row); without an icon Warden
//!   says so once (message box) and closes through the normal exit path.
//! - While hidden the tray menu belongs to an invisible helper window, and
//!   the foreground goes back where it was unless "Open Warden" is chosen.
//! - Each frame while hidden checks the cloak (`Tray::check_hidden`): if DWM
//!   dropped it, the window is restored properly.
//! - Nothing about hiding is persisted: cloak, style and property belong to
//!   the window and end with it (the property is also removed on exit and
//!   WM_NCDESTROY). A new launch always starts visible.
//!
//! Implementation notes:
//! - Every Win32 call goes through the small `Backend` trait so the unit tests
//!   can run the whole lifecycle against a fake that fails on demand.
//! - The state shared with the subclass lives in one heap block (`Shared`,
//!   interior mutability only, same thread). It is freed only after the
//!   subclass that points at it is gone; if Windows ever refused to remove the
//!   subclass from a live window, the block is leaked rather than freed.
//! - Only one tray owns the window at a time (per UI thread). A new `init`
//!   while an older tray is still installed first tears the older one down, so
//!   "Try again" always ends with exactly one subclass and one icon.

use std::cell::{Cell, RefCell};

use eframe::egui;

/// What happened in the tray since the last `take_events` (app bookkeeping;
/// the Windows-side action has already been done by the tray).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayEvent {
    /// The window was shown again (tray double-click, menu "Open Warden", or a
    /// second launch).
    Restored,
    /// "Exit" from the tray menu or Windows session end: the app must close.
    ExitRequested,
    /// "Exit" from the tray menu while a change is running: the window is
    /// shown, and the app says that it closes once the change is done.
    ExitWaits,
}

/// Fixed subclass id ("WDTR"): a second `SetWindowSubclass` replaces, never adds.
const SUBCLASS_ID: usize = 0x5744_5452;
/// Fixed icon id (icon is identified by window + id, no GUID).
const ICON_ID: u32 = 1;
/// Tray callback message.
const CALLBACK_MSG: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 1;
/// Menu command ids (WM_COMMAND, low word).
const CMD_OPEN: usize = 0x5701;
const CMD_EXIT: usize = 0x5702;
/// Version-4 callback notifications (low word of lParam).
const NIN_SELECT: u32 = 0x0400;
const NIN_KEYSELECT: u32 = NIN_SELECT | 0x1;

const WM_COMMAND: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_COMMAND;
const WM_CONTEXTMENU: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_CONTEXTMENU;
const WM_ENDSESSION: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_ENDSESSION;
const WM_LBUTTONDBLCLK: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_LBUTTONDBLCLK;
const WM_NCDESTROY: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;

/// `ERROR_INVALID_WINDOW_HANDLE`, reported when the handle check fails.
const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;

/// User-facing explanation for any init failure.
fn failure_message(code: u32) -> String {
    let detail = if code == 0 { String::new() } else { format!(" (Windows error {code})") };
    format!("Warden couldn't add its icon to the notification area{detail}. Closing Warden will exit it as usual.")
}

/// Window property set while Warden is hidden to the tray, or might still be
/// cloaked. A second launch (main.rs) posts `util::RESTORE_MSG` when the
/// window has it, because a cloaked window still reports `IsWindowVisible`.
/// Set before cloaking, removed once the window is confirmed uncloaked, on
/// exit and on WM_NCDESTROY; it never outlives the window.
pub const HIDDEN_PROP: &str = "Warden.HiddenToTray";

/// `DWM_CLOAKED_APP`: cloaked by the app itself. `DWMWA_CLOAKED` also reports
/// `DWM_CLOAKED_SHELL` (0x2, e.g. the window is on another virtual desktop)
/// and `DWM_CLOAKED_INHERITED` (0x4), which say nothing about our cloak.
const DWM_CLOAKED_APP: u32 = 0x1;

/// Does a `DWMWA_CLOAKED` value include our own (app) cloak?
pub fn app_cloaked(value: u32) -> bool {
    value & DWM_CLOAKED_APP != 0
}

/// Second launch (main.rs): ask the running instance to show itself
/// (`util::RESTORE_MSG`) instead of focusing its window directly?
/// `visible` = IsWindowVisible, `hidden_to_tray` = the window has
/// `HIDDEN_PROP`, `cloaked` = `app_cloaked(DWMWA_CLOAKED)`. A cloaked window
/// still counts as visible, and focusing it directly would leave it cloaked
/// and focused (invisible). Only the instance can undo its hiding in order.
pub fn second_launch_asks_instance(visible: bool, hidden_to_tray: bool, cloaked: bool) -> bool {
    !visible || hidden_to_tray || cloaked
}

const HIDE_NO_ICON: &str =
    "Warden can't hide to the notification area because its icon isn't there right now. The window stays open.";
const HIDE_TRAY_GONE: &str =
    "Warden's notification-area icon stopped working, so it can't hide there. The window stays open.";
const HIDE_EXITING: &str = "Warden is closing.";

fn hide_failed_message(code: u32) -> String {
    let detail = if code == 0 { String::new() } else { format!(" (error 0x{code:08X})") };
    format!("Hiding to the notification area isn't available on this PC{detail}. The window stays open.")
}

fn restore_failed_message(code: u32) -> String {
    let detail = if code == 0 { String::new() } else { format!(" (error 0x{code:08X})") };
    format!(
        "Windows didn't show Warden's window again{detail}. Double-click the Warden icon to try again, or choose Exit from its menu."
    )
}

fn gave_up_message(code: u32) -> String {
    let detail = if code == 0 { String::new() } else { format!(" (error 0x{code:08X})") };
    format!("Warden couldn't show its window{detail} and has closed. Start it again.")
}

/// One message kept for after the event loop (see `show_exit_notice`): a
/// box shown on a detached thread would be killed when the process exits.
struct NoticeSlot(std::sync::Mutex<Option<String>>);

impl NoticeSlot {
    const fn new() -> NoticeSlot {
        NoticeSlot(std::sync::Mutex::new(None))
    }
    /// Keep the first notice only (one failure, one message).
    fn put(&self, text: &str) {
        if let Ok(mut slot) = self.0.lock() {
            if slot.is_none() {
                *slot = Some(text.to_string());
            }
        }
    }
    fn take(&self) -> Option<String> {
        self.0.lock().ok().and_then(|mut slot| slot.take())
    }
}

static EXIT_NOTICE: NoticeSlot = NoticeSlot::new();
/// Warden gave up on an unrecoverable window (see `Shared::give_up`): every
/// close from now on is a real close, whatever tray exists by then.
static GAVE_UP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Warden is closing because its window could not be shown again; the app's
/// close decision must close, never hide.
pub fn gave_up() -> bool {
    GAVE_UP.load(std::sync::atomic::Ordering::Relaxed)
}

/// Called by `main` after the event loop has ended: show the queued notice
/// (if any) synchronously, so the process stays alive until the user has
/// read it. No owner window (Warden's is gone).
pub fn show_exit_notice() {
    let Some(text) = EXIT_NOTICE.take() else { return };
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND};
    let text = crate::util::wide(&text);
    let title = crate::util::wide("Warden");
    // SAFETY: NUL-terminated strings that outlive the call; no owner.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), MB_OK | MB_ICONWARNING | MB_SETFOREGROUND)
    };
}

/// Who owns the tray menu and whether it takes the foreground (pure; used by
/// the Win32 backend and the test fake).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct MenuOwnerPlan {
    use_helper: bool,
    take_foreground: bool,
}

/// While hidden the menu belongs to the invisible helper so the cloaked
/// window never becomes active; if the helper is missing the main window
/// owns it but does NOT take the foreground. Visible: the classic pattern on
/// Warden's own window.
fn menu_owner_plan(hidden: bool, helper_ok: bool) -> MenuOwnerPlan {
    match (hidden, helper_ok) {
        (true, true) => MenuOwnerPlan { use_helper: true, take_foreground: true },
        (true, false) => MenuOwnerPlan { use_helper: false, take_foreground: false },
        (false, _) => MenuOwnerPlan { use_helper: false, take_foreground: true },
    }
}

/// After the menu closes: which window to give the foreground back to (pure).
/// Only while hidden and when Open was not chosen; never to the menu owner
/// or Warden's own (cloaked) window; only to a window that still exists.
fn foreground_after_menu(
    hidden: bool,
    cmd: usize,
    previous: isize,
    previous_alive: bool,
    owner: isize,
    main: isize,
) -> Option<isize> {
    (hidden && cmd != CMD_OPEN && previous != 0 && previous_alive && previous != owner && previous != main)
        .then_some(previous)
}

/// Registered message ids one tray listens for.
#[derive(Clone, Copy, Debug)]
struct MessageIds {
    taskbar_created: u32,
    restore: u32,
}

/// Every Win32 call the tray makes (fake in tests). Errors carry the Windows
/// error code (0 if Windows gave none).
trait Backend {
    fn is_window(&self, hwnd: isize) -> bool;
    /// `SetWindowSubclass(hwnd, proc, SUBCLASS_ID, data)`.
    fn set_subclass(&self, hwnd: isize, data: usize) -> Result<(), u32>;
    /// `RemoveWindowSubclass(hwnd, proc, SUBCLASS_ID)`.
    fn remove_subclass(&self, hwnd: isize) -> bool;
    /// `ChangeWindowMessageFilterEx(hwnd, msg, MSGFLT_ALLOW)`.
    fn allow_message(&self, hwnd: isize, msg: u32) -> Result<(), u32>;
    /// `Shell_NotifyIconW(NIM_ADD)`.
    fn add_icon(&self, hwnd: isize) -> Result<(), u32>;
    /// `Shell_NotifyIconW(NIM_SETVERSION, NOTIFYICON_VERSION_4)`.
    fn set_icon_version(&self, hwnd: isize) -> Result<(), u32>;
    /// `Shell_NotifyIconW(NIM_DELETE)`; false if there was no icon.
    fn delete_icon(&self, hwnd: isize) -> bool;
    /// `IsWindowVisible` (true while cloaked: WS_VISIBLE stays set).
    fn is_visible(&self, hwnd: isize) -> bool;
    /// Read-only check that the shell still holds our icon
    /// (`Shell_NotifyIconGetRect`; fails when Explorer is gone).
    fn icon_present(&self, hwnd: isize) -> bool;
    /// `DwmSetWindowAttribute(DWMWA_CLOAK, on)`; Err = HRESULT.
    fn set_cloak(&self, hwnd: isize, on: bool) -> Result<(), u32>;
    /// Does `DWMWA_CLOAKED` have the APP bit (`app_cloaked`)? None if the
    /// query failed.
    fn is_cloaked(&self, hwnd: isize) -> Option<bool>;
    /// While hidden: WS_EX_TOOLWINDOW (no taskbar button, not in Alt+Tab).
    /// Off: the style is cleared again.
    fn set_hidden_styles(&self, hwnd: isize, on: bool);
    /// `SetPropW` / `RemovePropW` of `HIDDEN_PROP` (main.rs reads it).
    fn set_hidden_prop(&self, hwnd: isize, on: bool) -> bool;
    /// `ShowWindow(SW_HIDE)`.
    fn hide_window(&self, hwnd: isize);
    /// `ShowWindow(SW_SHOWNA)`: visible without activation.
    fn show_no_activate(&self, hwnd: isize);
    /// `ShowWindow(SW_SHOW)` (+ SW_RESTORE if minimised), then
    /// `SetForegroundWindow`.
    fn show_window(&self, hwnd: isize);
    /// Right-click menu ("Open Warden", "Exit") at screen position (x, y);
    /// returns the chosen command (0 = dismissed). While `hidden` the menu
    /// is anchored to a separate invisible helper window and, unless Open
    /// was chosen, the foreground goes back to the window that had it: the
    /// cloaked window never receives focus.
    fn show_menu(&self, hwnd: isize, x: i32, y: i32, hidden: bool) -> usize;
    /// Tell the user about a problem the (possibly invisible) window can't
    /// show: a notification-area balloon if `icon` (a message box if the
    /// balloon fails), else a message box with no owner on its own thread.
    /// Never panics.
    fn report(&self, hwnd: isize, text: &str, icon: bool);
    /// `PostMessageW(WM_CLOSE)`: close through the app's normal path.
    fn post_close(&self, hwnd: isize);
    /// Warden gives up (see `Shared::give_up`): mark it process-wide
    /// (`gave_up`) and keep `text` for `show_exit_notice`, shown by `main`
    /// once the event loop has ended.
    fn give_up_notice(&self, text: &str);
    /// `SetTimer` / `KillTimer` of `REVEAL_TIMER` (fallback for a deferred
    /// reveal, see `Shared::request_reveal`).
    fn set_reveal_timer(&self, hwnd: isize, on: bool);
    /// Make the app close now, even if no frame can run (window hidden).
    fn close_now(&self, hwnd: isize);
}

/// Timer id (on Warden's window) and delay of the reveal fallback.
const REVEAL_TIMER: usize = 0x5744_5254;
const REVEAL_FALLBACK_MS: u32 = 250;
const WM_TIMER: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_TIMER;

/// State shared between `Tray` and the subclass procedure (UI thread only).
struct Shared {
    hwnd: isize,
    ids: MessageIds,
    backend: Box<dyn Backend>,
    ctx: egui::Context,
    subclassed: Cell<bool>,
    icon: Cell<bool>,
    /// WM_NCDESTROY seen (or superseded by a newer tray): never touch `hwnd` again.
    destroyed: Cell<bool>,
    /// A subclass may still point at this block: it is never freed.
    pinned: Cell<bool>,
    /// The icon's menu is open: `handle` is still using this block, so
    /// closing the tray meanwhile never frees it.
    in_menu: Cell<bool>,
    /// Exit already started (menu Exit or session end).
    exiting: Cell<bool>,
    /// A change is running: the next menu Exit waits for it.
    exit_waits: Cell<bool>,
    /// The window is hidden to the tray (cloaked, tool window, property set).
    hidden: Cell<bool>,
    /// `HIDDEN_PROP` is set on the window.
    prop: Cell<bool>,
    /// Bumped by every reveal: a hide in progress notices it and stops.
    reveals: Cell<u32>,
    /// Failed restores in a row (reset by a successful show); see
    /// `report_failure`.
    failures: Cell<u32>,
    /// A restore was asked for: the app draws one full frame (still cloaked),
    /// then `finish_reveal` shows the window (or the fallback timer does).
    pending: Cell<bool>,
    events: RefCell<Vec<TrayEvent>>,
}

#[cfg(test)]
thread_local! {
    static LIVE_STATES: Cell<usize> = const { Cell::new(0) };
}

impl Shared {
    fn new(hwnd: isize, ids: MessageIds, backend: Box<dyn Backend>, ctx: egui::Context) -> Shared {
        #[cfg(test)]
        LIVE_STATES.with(|n| n.set(n.get() + 1));
        Shared {
            hwnd,
            ids,
            backend,
            ctx,
            subclassed: Cell::new(false),
            icon: Cell::new(false),
            destroyed: Cell::new(false),
            pinned: Cell::new(false),
            in_menu: Cell::new(false),
            exiting: Cell::new(false),
            exit_waits: Cell::new(false),
            hidden: Cell::new(false),
            prop: Cell::new(false),
            reveals: Cell::new(0),
            failures: Cell::new(0),
            pending: Cell::new(false),
            events: RefCell::new(Vec::new()),
        }
    }

    fn push(&self, e: TrayEvent) {
        self.events.borrow_mut().push(e);
        self.ctx.request_repaint();
    }

    fn set_prop(&self, on: bool) -> bool {
        // Removal always goes to Windows (cheap, and covers a property we
        // lost track of); setting is skipped if already set.
        if on && self.prop.get() {
            return true;
        }
        let ok = self.backend.set_hidden_prop(self.hwnd, on);
        if ok || !on {
            self.prop.set(on);
        }
        ok
    }

    /// The tray can bring a hidden window back right now.
    fn recoverable(&self) -> bool {
        self.icon.get() && self.subclassed.get() && !self.destroyed.get() && !self.exiting.get()
    }

    /// Our cloak is confirmed on (a failed query counts as "not confirmed").
    fn cloaked(&self) -> bool {
        self.backend.is_cloaked(self.hwnd) == Some(true)
    }

    /// Uncloak; one retry. Success = a successful read-back without our
    /// cloak (even if the call itself reported an error: the cloak is gone,
    /// so treating it as a failure would leave a visible "hidden" window),
    /// or a successful call whose read-back failed (DWM gone means nothing
    /// is cloaked). Err = error code.
    fn uncloak(&self) -> Result<(), u32> {
        let attempt = || {
            let call = self.backend.set_cloak(self.hwnd, false);
            let ok = matches!((&call, self.backend.is_cloaked(self.hwnd)), (_, Some(false)) | (Ok(()), None));
            (ok, call)
        };
        let (ok, first) = attempt();
        if ok {
            return Ok(());
        }
        let (ok, second) = attempt();
        if ok {
            return Ok(());
        }
        Err(match (first, second) {
            (_, Err(c)) | (Err(c), _) => c,
            _ => 0,
        })
    }

    /// The window is cloaked: complete the hidden state (never focused, no
    /// taskbar button, property set, WS_VISIBLE so paints still drain).
    fn settle_hidden(&self) {
        self.hidden.set(true);
        self.set_prop(true);
        self.backend.hide_window(self.hwnd);
        self.backend.set_hidden_styles(self.hwnd, true);
        self.backend.show_no_activate(self.hwnd);
    }

    /// Tell the user that a restore (or a hide rollback) failed while the
    /// icon still works. Rate-limited: the first failure in a row gives one
    /// balloon, the second one message box (a suppressed Windows
    /// notification must not leave the user without feedback), later ones
    /// nothing. A successful show resets the count.
    fn report_failure(&self, code: u32) {
        let n = self.failures.get().saturating_add(1);
        self.failures.set(n);
        match n {
            1 => self.backend.report(self.hwnd, &restore_failed_message(code), true),
            2 => self.backend.report(self.hwnd, &restore_failed_message(code), false),
            _ => {}
        }
    }

    /// Uncloaking failed and there is no icon to recover from: the window
    /// can't be shown and can't be reached, so Warden closes through the
    /// app's normal exit path (settings flushed, icon and property removed)
    /// and says so once: the notice is shown by `main` after the event loop
    /// (`show_exit_notice`). `gave_up()` makes every later close a real
    /// close. The window stays in the hidden state meanwhile (tool window: no
    /// taskbar or Alt+Tab entry while it may be cloaked; WS_VISIBLE so the
    /// closing frame runs).
    fn give_up(&self, code: u32) {
        if self.exiting.replace(true) {
            return;
        }
        self.settle_hidden();
        if self.pending.replace(false) {
            self.backend.set_reveal_timer(self.hwnd, false);
        }
        if self.icon.replace(false) {
            self.backend.delete_icon(self.hwnd);
        }
        // Shown by main after the event loop (a detached box would die with
        // the process).
        self.backend.give_up_notice(&gave_up_message(code));
        self.push(TrayEvent::ExitRequested);
        // WM_CLOSE works from any context (subclass or frame, even while
        // this tray is being torn down): with the tray gone or exiting the
        // app closes instead of hiding.
        self.backend.post_close(self.hwnd);
        // Closing is queued: the property can go now (the subclass that
        // would remove it on WM_NCDESTROY may be gone by then; a second
        // launch also reads the cloak itself).
        self.set_prop(false);
    }

    /// Hide to the tray with a DWM cloak (see module docs for why not
    /// SW_HIDE). Refused, with the window left as it was, unless the icon is
    /// confirmed present, the property is set, the cloak call succeeds and
    /// the read-back confirms our (APP) cloak.
    ///
    /// Order: property (a second launch from here on asks the instance
    /// instead of focusing) -> cloak (nothing visible changes after this;
    /// cloaking first is what avoids any hide flash) -> SW_HIDE (drops focus;
    /// the taskbar re-reads styles only on show) -> tool-window style ->
    /// SW_SHOWNA (WS_VISIBLE again so WM_PAINT still arrives, cloaked and not
    /// activated). Between the cloak and SW_HIDE the window may still hold
    /// focus, but only between back-to-back calls on this thread with no
    /// message processing in between. If a reveal runs in the middle (a
    /// re-entrant restore), hiding stops and the reveal wins.
    ///
    /// Ok = the window is now hidden or a reveal won (see `Tray::is_hidden`).
    fn hide(&self) -> Result<(), String> {
        if self.hidden.get() {
            return Ok(());
        }
        if self.exiting.get() {
            return Err(HIDE_EXITING.into());
        }
        if self.destroyed.get() || !self.subclassed.get() {
            return Err(HIDE_TRAY_GONE.into());
        }
        if !self.icon.get() || !self.backend.icon_present(self.hwnd) {
            return Err(HIDE_NO_ICON.into());
        }
        let start = self.reveals.get();
        let revealed = || self.reveals.get() != start;
        if !self.set_prop(true) {
            return Err(hide_failed_message(0));
        }
        let cloak = self.backend.set_cloak(self.hwnd, true);
        if revealed() {
            return Ok(());
        }
        let failure = match cloak {
            Err(code) => Some(code),
            Ok(()) if !self.cloaked() => Some(0),
            Ok(()) => None,
        };
        if let Some(code) = failure {
            if !self.cloaked() {
                // Nothing changed on screen: just take the property back.
                self.set_prop(false);
                return Err(hide_failed_message(code));
            }
            // Cloaked after all (error reported anyway): not visible and
            // not focused while we try to undo it.
            self.backend.hide_window(self.hwnd);
            return match self.uncloak() {
                Ok(()) => {
                    self.set_prop(false);
                    self.backend.show_window(self.hwnd);
                    Err(hide_failed_message(code))
                }
                Err(c) => {
                    // Stuck cloaked: stay recoverable from the icon (never
                    // focused while cloaked) and tell the user outside the
                    // window.
                    self.settle_hidden();
                    self.report_failure(c);
                    Ok(())
                }
            };
        }
        self.hidden.set(true);
        self.backend.hide_window(self.hwnd);
        if revealed() {
            return Ok(());
        }
        self.backend.set_hidden_styles(self.hwnd, true);
        if revealed() {
            return Ok(());
        }
        self.backend.show_no_activate(self.hwnd);
        Ok(())
    }

    /// Show the window, undoing the hide. Runs whenever the window is hidden
    /// OR our cloak is still on (whatever `hidden` says), so a window left
    /// visible-but-cloaked is always recovered. `activate` = bring to the
    /// front (false when the window came back on its own, see `check_hidden`).
    ///
    /// Order: SW_HIDE (not visible) -> uncloak, confirmed by read-back (one
    /// retry) -> clear tool-window style -> remove property -> SW_SHOW (+
    /// SW_RESTORE if minimised) -> SetForegroundWindow. Never focused while
    /// cloaked, never on screen as a tool window.
    ///
    /// If uncloaking fails the window is never focused and keeps its hidden
    /// state (tool window, property): with a working icon it stays
    /// restorable and the user is told (`report_failure`); without one
    /// Warden closes cleanly (`give_up`).
    fn reveal(&self, activate: bool) {
        if self.pending.replace(false) {
            self.backend.set_reveal_timer(self.hwnd, false);
        }
        if !self.hidden.get() && !self.cloaked() {
            if activate {
                self.backend.show_window(self.hwnd);
            }
            return;
        }
        self.reveals.set(self.reveals.get().wrapping_add(1));
        self.backend.hide_window(self.hwnd);
        match self.uncloak() {
            Ok(()) => {
                self.hidden.set(false);
                self.failures.set(0);
                self.backend.set_hidden_styles(self.hwnd, false);
                self.set_prop(false);
                if activate {
                    self.backend.show_window(self.hwnd);
                } else {
                    self.backend.show_no_activate(self.hwnd);
                }
            }
            Err(code) if self.recoverable() => {
                self.settle_hidden();
                self.report_failure(code);
            }
            Err(code) => self.give_up(code),
        }
    }

    /// Show the window (undoing any hide) right now and tell the app if it
    /// is shown.
    fn restore(&self, activate: bool) {
        self.reveal(activate);
        if !self.hidden.get() {
            self.push(TrayEvent::Restored);
        }
    }

    /// A user restore (icon, menu, second launch), and the restore after a
    /// failed icon re-add. While hidden the app draws nothing (the last
    /// presented frame is empty), so showing at once would flash a blank
    /// window: instead the app is told to draw (`Restored`), and the window
    /// is shown by `finish_reveal` at the start of the next frame, once a
    /// full frame has been presented while still cloaked. A timer makes sure
    /// the reveal happens even if no frame runs.
    fn request_reveal(&self) {
        if !self.hidden.get() {
            self.restore(true);
            return;
        }
        if !self.pending.replace(true) {
            self.backend.set_reveal_timer(self.hwnd, true);
        }
        self.push(TrayEvent::Restored);
    }

    /// Second half of `request_reveal` (next frame, or the fallback timer).
    fn finish_reveal(&self) {
        if self.pending.get() && !self.destroyed.get() && !self.exiting.get() {
            self.reveal(true);
            if self.hidden.get() {
                // Could not be shown (reported to the user): the app goes
                // back to hidden mode via `Tray::draws_hidden`.
                self.ctx.request_repaint();
            }
        }
    }

    /// Per frame while hidden: if a successful read shows our cloak is gone
    /// (e.g. DWM restarted), the window is already on screen as a tool
    /// window with paused workers, so restore it properly, without
    /// activating it (the user didn't ask for it). It is already visible, so
    /// the two-step reveal can't avoid the brief empty frame here.
    fn check_hidden(&self) {
        if self.hidden.get()
            && !self.pending.get()
            && !self.destroyed.get()
            && !self.exiting.get()
            && self.backend.is_cloaked(self.hwnd) == Some(false)
        {
            self.restore(false);
        }
    }

    fn exit(&self) {
        if self.exiting.replace(true) {
            return;
        }
        if self.icon.replace(false) {
            self.backend.delete_icon(self.hwnd);
        }
        // The property stays until WM_NCDESTROY (right after close_now): a
        // still-cloaked window never goes without it.
        self.hidden.set(false);
        if self.pending.replace(false) {
            self.backend.set_reveal_timer(self.hwnd, false);
        }
        self.push(TrayEvent::ExitRequested);
        self.backend.close_now(self.hwnd);
    }

    fn command(&self, cmd: usize) {
        match cmd {
            CMD_OPEN if !self.exiting.get() => self.request_reveal(),
            // Only once: choosing Exit again exits at once, even if the app
            // never draws another frame.
            CMD_EXIT if !self.exiting.get() && self.exit_waits.replace(false) => {
                self.push(TrayEvent::ExitWaits);
                self.request_reveal();
            }
            CMD_EXIT => self.exit(),
            _ => {}
        }
    }

    /// Explorer restarted: delete (ignored if absent), then add again.
    fn re_add_icon(&self) {
        if !self.subclassed.get() || self.exiting.get() {
            return;
        }
        self.backend.delete_icon(self.hwnd);
        self.icon.set(false);
        let ok = self.backend.add_icon(self.hwnd).is_ok() && {
            self.icon.set(true);
            self.backend.set_icon_version(self.hwnd).is_ok()
        };
        if !ok {
            if self.icon.replace(false) {
                self.backend.delete_icon(self.hwnd);
            }
            // No icon: never leave the window unreachable (two-step if it
            // is hidden, so no blank frame shows).
            if self.hidden.get() || !self.backend.is_visible(self.hwnd) || self.cloaked() {
                self.request_reveal();
            } else {
                self.ctx.request_repaint();
            }
        }
    }

    /// Remove icon and subclass if the window still exists, then stop using
    /// the handle. A hidden (or still cloaked) window is shown first (or, if
    /// that fails, Warden closes: see `give_up`). If Windows refused to
    /// remove the subclass from a live window, the block is `pinned` (never
    /// freed).
    fn teardown(&self) {
        if self.destroyed.get() {
            return;
        }
        // Never leave a hidden window behind without its tray icon.
        if !self.exiting.get() && self.backend.is_window(self.hwnd) && (self.hidden.get() || self.cloaked()) {
            // Without the icon from here on: a failed uncloak must not stay
            // hidden (see `reveal`).
            let icon = self.icon.replace(false);
            self.reveal(true);
            // Put the flag back so the icon is removed below (also after a
            // give_up, which saw no icon and closes Warden).
            self.icon.set(icon);
            if !self.hidden.get() {
                self.push(TrayEvent::Restored);
            }
        }
        self.destroyed.set(true);
        if self.icon.replace(false) {
            self.backend.delete_icon(self.hwnd);
        }
        if self.subclassed.replace(false)
            && !self.backend.remove_subclass(self.hwnd)
            && self.backend.is_window(self.hwnd)
        {
            self.pinned.set(true);
        }
    }

    /// Subclass logic. `None` = pass the message on (DefSubclassProc).
    fn handle(&self, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        if self.destroyed.get() {
            return None;
        }
        match msg {
            CALLBACK_MSG => {
                // Version 4: LOWORD(lParam) = event, HIWORD(lParam) = icon id,
                // wParam = anchor point (x, y) in screen coordinates.
                let event = (lparam as u32) & 0xFFFF;
                let id = ((lparam as u32) >> 16) & 0xFFFF;
                if id == ICON_ID && !self.exiting.get() {
                    match event {
                        WM_LBUTTONDBLCLK | NIN_KEYSELECT => self.request_reveal(),
                        WM_CONTEXTMENU => {
                            let x = (wparam & 0xFFFF) as u16 as i16 as i32;
                            let y = ((wparam >> 16) & 0xFFFF) as u16 as i16 as i32;
                            self.in_menu.set(true);
                            let cmd = self.backend.show_menu(self.hwnd, x, y, self.hidden.get());
                            self.in_menu.set(false);
                            // The tray may have been closed while the menu was open.
                            if !self.destroyed.get() {
                                self.command(cmd);
                            }
                        }
                        _ => {}
                    }
                }
                Some(0)
            }
            WM_COMMAND if lparam == 0 && (wparam >> 16) & 0xFFFF == 0 => match wparam & 0xFFFF {
                cmd @ (CMD_OPEN | CMD_EXIT) => {
                    self.command(cmd);
                    Some(0)
                }
                _ => None,
            },
            // The session is ending: exit (the window is gone afterwards, so the
            // message is not passed on).
            WM_ENDSESSION if wparam != 0 => {
                self.exit();
                Some(0)
            }
            WM_NCDESTROY => {
                // The handle is still valid here; afterwards it never is. The
                // cloak and styles die with the window; the property must be
                // removed by us.
                if self.icon.replace(false) {
                    self.backend.delete_icon(self.hwnd);
                }
                self.hidden.set(false);
                self.set_prop(false);
                if self.subclassed.replace(false) {
                    self.backend.remove_subclass(self.hwnd);
                }
                self.destroyed.set(true);
                None
            }
            m if m != 0 && m == self.ids.restore => {
                if !self.exiting.get() {
                    self.request_reveal();
                }
                Some(0)
            }
            WM_TIMER if wparam == REVEAL_TIMER => {
                self.finish_reveal();
                Some(0)
            }
            m if m != 0 && m == self.ids.taskbar_created => {
                self.re_add_icon();
                None
            }
            _ => None,
        }
    }
}

#[cfg(test)]
impl Drop for Shared {
    fn drop(&mut self) {
        LIVE_STATES.with(|n| n.set(n.get() - 1));
    }
}

thread_local! {
    /// The tray currently installed on this thread's window (null if none).
    static ACTIVE: Cell<*const Shared> = const { Cell::new(std::ptr::null()) };
}

/// A live tray icon bound to Warden's window.
pub struct Tray {
    /// Heap block shared with the subclass; null once freed.
    shared: *mut Shared,
}

impl Tray {
    /// Full initialisation lifecycle (see module docs). `hwnd` is the current
    /// frame's window handle. On Err nothing is left behind and the message is
    /// shown to the user as is.
    pub fn init(hwnd: isize, ctx: egui::Context) -> Result<Tray, String> {
        let ids = MessageIds {
            taskbar_created: register_message("TaskbarCreated"),
            restore: crate::util::restore_message_id(),
        };
        Tray::init_with(Box::new(Win32::default()), hwnd, ids, ctx)
    }

    fn init_with(backend: Box<dyn Backend>, hwnd: isize, ids: MessageIds, ctx: egui::Context) -> Result<Tray, String> {
        // A tray that is still installed (Try again while working): take it
        // down first so the fixed ids end up owned by exactly one tray.
        let previous = ACTIVE.with(|a| a.replace(std::ptr::null()));
        if !previous.is_null() {
            // SAFETY: ACTIVE only ever holds a block that is still allocated
            // (cleared before any block is freed), on this thread.
            // Superseded: afterwards its Tray only frees (or keeps) the memory.
            unsafe { &*previous }.teardown();
        }

        // 1. The current handle, checked now (never one from an earlier attempt).
        if hwnd == 0 || !backend.is_window(hwnd) {
            return Err(failure_message(ERROR_INVALID_WINDOW_HANDLE));
        }
        // 2. Fresh shared state.
        let tray = Tray { shared: Box::into_raw(Box::new(Shared::new(hwnd, ids, backend, ctx))) };
        // SAFETY: just allocated; freed only by `Tray::free` (via Drop on Err).
        let s = unsafe { &*tray.shared };
        // 3. Subclass.
        s.backend.set_subclass(hwnd, tray.shared as usize).map_err(failure_message)?;
        s.subclassed.set(true);
        ACTIVE.with(|a| a.set(tray.shared));
        // 4. Let exactly our three messages through UIPI (elevated Warden).
        for msg in [ids.taskbar_created, ids.restore, CALLBACK_MSG] {
            if msg != 0 {
                s.backend.allow_message(hwnd, msg).map_err(failure_message)?;
            }
        }
        // 5. Icon, then version 4 callbacks.
        s.backend.add_icon(hwnd).map_err(failure_message)?;
        s.icon.set(true);
        s.backend.set_icon_version(hwnd).map_err(failure_message)?;
        Ok(tray)
        // Any `?` above drops `tray`, which undoes steps 5..3 and frees the state.
    }

    fn state(&self) -> Option<&Shared> {
        // SAFETY: non-null `shared` is a live block owned by this Tray.
        unsafe { self.shared.as_ref() }
    }

    /// Drain queued events (called by the UI lifecycle every frame).
    pub fn take_events(&self) -> Vec<TrayEvent> {
        match self.state() {
            Some(s) => std::mem::take(&mut *s.events.borrow_mut()),
            None => Vec::new(),
        }
    }

    /// Should the next Exit from the menu wait for a running change?
    pub fn set_exit_waits(&self, waits: bool) {
        if let Some(s) = self.state() {
            s.exit_waits.set(waits);
        }
    }

    /// False once the icon or subclass is gone (window destroyed, icon could
    /// not be re-added after an Explorer restart, ...). The app then treats
    /// the tray as failed and closes normally from then on.
    pub fn is_alive(&self) -> bool {
        self.state().is_some_and(|s| !s.destroyed.get() && s.subclassed.get() && s.icon.get())
    }

    /// Hide the window to the tray (DWM cloak, see `Shared::hide`). On Err the
    /// window was left visible and unchanged; the message is for the user.
    pub fn hide(&self) -> Result<(), String> {
        match self.state() {
            Some(s) => s.hide(),
            None => Err(HIDE_NO_ICON.into()),
        }
    }

    /// The window is currently hidden to the tray (cloaked).
    pub fn is_hidden(&self) -> bool {
        self.state().is_some_and(|s| s.hidden.get())
    }

    /// The app should skip drawing: hidden and no restore pending (during a
    /// pending restore the app draws the frame that will be shown).
    pub fn draws_hidden(&self) -> bool {
        self.state().is_some_and(|s| s.hidden.get() && !s.pending.get())
    }

    /// Start of every frame: complete a pending restore (the previous frame
    /// was drawn and presented while still cloaked, so nothing blank shows).
    pub fn finish_reveal(&self) {
        if let Some(s) = self.state() {
            s.finish_reveal();
        }
    }

    /// Cheap per-frame check while hidden (one DWM query): if our cloak has
    /// gone (DWM restarted), restore the window properly.
    pub fn check_hidden(&self) {
        if let Some(s) = self.state() {
            s.check_hidden();
        }
    }

    /// Remove the icon and subclass (if the window still exists). Idempotent.
    /// A hidden window is shown first.
    pub fn shutdown(&mut self) {
        let Some(s) = self.state() else { return };
        s.teardown();
        let may_free = !s.pinned.get() && !s.in_menu.get();
        ACTIVE.with(|a| {
            if std::ptr::eq(a.get(), self.shared) {
                a.set(std::ptr::null());
            }
        });
        if may_free {
            // SAFETY: allocated by Box::into_raw in init; the subclass that
            // referenced it has been removed (or the window is gone).
            drop(unsafe { Box::from_raw(self.shared) });
        }
        // Else deliberately leaked: a subclass or its open menu might still reach it.
        self.shared = std::ptr::null_mut();
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn register_message(name: &str) -> u32 {
    let w = crate::util::wide(name);
    // SAFETY: valid NUL-terminated string.
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::RegisterWindowMessageW(w.as_ptr()) }
}

// ---------------------------------------------------------------------------
// Real Win32 backend
// ---------------------------------------------------------------------------

/// Subclass procedure installed on Warden's window.
unsafe extern "system" fn subclass_proc(
    hwnd: windows_sys::Win32::Foundation::HWND,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    data: usize,
) -> isize {
    // SAFETY: `data` is the Shared block registered with this subclass; it is
    // freed only after the subclass is removed (see `Shared::teardown`).
    let shared = &*(data as *const Shared);
    match shared.handle(msg, wparam, lparam) {
        Some(r) => r,
        None => windows_sys::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wparam, lparam),
    }
}

#[derive(Default)]
struct Win32 {
    /// Icon handle we loaded (destroyed on drop); null if none or shared.
    icon: Cell<isize>,
    icon_owned: Cell<bool>,
    /// WS_EX_APPWINDOW was set before hiding (put back on show).
    had_appwindow: Cell<bool>,
    /// Invisible window that owns the tray menu while Warden is hidden
    /// (created on first use, destroyed with the backend).
    menu_owner: Cell<isize>,
}

impl Win32 {
    fn h(hwnd: isize) -> windows_sys::Win32::Foundation::HWND {
        hwnd as windows_sys::Win32::Foundation::HWND
    }

    fn last_error() -> u32 {
        // SAFETY: trivial query.
        unsafe { windows_sys::Win32::Foundation::GetLastError() }
    }

    fn base_data(hwnd: isize) -> windows_sys::Win32::UI::Shell::NOTIFYICONDATAW {
        // SAFETY: NOTIFYICONDATAW is plain data; all-zero is a valid value.
        let mut d: windows_sys::Win32::UI::Shell::NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        d.cbSize = std::mem::size_of::<windows_sys::Win32::UI::Shell::NOTIFYICONDATAW>() as u32;
        d.hWnd = Self::h(hwnd);
        d.uID = ICON_ID;
        d
    }

    /// Exe icon (resource 1) at small-icon size; Windows' default app icon if
    /// the build has no embedded icon.
    fn load_icon(&self) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetSystemMetrics, LoadIconW, LoadImageW, IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTCOLOR, SM_CXSMICON,
            SM_CYSMICON,
        };
        if self.icon.get() != 0 {
            return self.icon.get() as _;
        }
        // SAFETY: resource lookups in our own module; MAKEINTRESOURCE(1).
        unsafe {
            let module = GetModuleHandleW(std::ptr::null());
            let h = LoadImageW(
                module,
                1 as windows_sys::core::PCWSTR,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            );
            if !h.is_null() {
                self.icon.set(h as isize);
                self.icon_owned.set(true);
            } else {
                // Shared system icon: never destroyed.
                self.icon.set(LoadIconW(std::ptr::null_mut(), IDI_APPLICATION) as isize);
            }
        }
        self.icon.get() as _
    }
}

impl Win32 {
    /// The menu-owner helper: a plain never-shown "STATIC" popup (system
    /// class, no registration), tool window so it never gets a taskbar
    /// button. Null if it could not be created.
    fn menu_owner(&self) -> windows_sys::Win32::Foundation::HWND {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, IsWindow, WS_EX_TOOLWINDOW, WS_POPUP};
        let h = self.menu_owner.get();
        // SAFETY: IsWindow accepts any value.
        if h != 0 && unsafe { IsWindow(h as _) } != 0 {
            return h as _;
        }
        let class = crate::util::wide("STATIC");
        // SAFETY: system window class; no parent; created on (and owned by)
        // the UI thread, destroyed in Drop on the same thread.
        let w = unsafe {
            CreateWindowExW(
                WS_EX_TOOLWINDOW,
                class.as_ptr(),
                std::ptr::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        self.menu_owner.set(w as isize);
        w
    }
}

impl Drop for Win32 {
    fn drop(&mut self) {
        if self.menu_owner.get() != 0 {
            // SAFETY: our own helper window, same thread.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.menu_owner.get() as _) };
        }
        if self.icon_owned.get() && self.icon.get() != 0 {
            // SAFETY: icon loaded by LoadImageW without LR_SHARED.
            unsafe { windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(self.icon.get() as _) };
        }
    }
}

impl Backend for Win32 {
    fn is_window(&self, hwnd: isize) -> bool {
        // SAFETY: IsWindow accepts any value.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindow(Self::h(hwnd)) != 0 }
    }

    fn set_subclass(&self, hwnd: isize, data: usize) -> Result<(), u32> {
        // SAFETY: our own window, same thread; `data` outlives the subclass.
        let ok = unsafe {
            windows_sys::Win32::UI::Shell::SetWindowSubclass(Self::h(hwnd), Some(subclass_proc), SUBCLASS_ID, data)
        };
        if ok != 0 {
            Ok(())
        } else {
            Err(Self::last_error())
        }
    }

    fn remove_subclass(&self, hwnd: isize) -> bool {
        // SAFETY: same proc + id as installed.
        unsafe {
            windows_sys::Win32::UI::Shell::RemoveWindowSubclass(Self::h(hwnd), Some(subclass_proc), SUBCLASS_ID) != 0
        }
    }

    fn allow_message(&self, hwnd: isize, msg: u32) -> Result<(), u32> {
        use windows_sys::Win32::UI::WindowsAndMessaging::{ChangeWindowMessageFilterEx, MSGFLT_ALLOW};
        // SAFETY: our own window; no change-filter struct requested.
        let ok = unsafe { ChangeWindowMessageFilterEx(Self::h(hwnd), msg, MSGFLT_ALLOW, std::ptr::null_mut()) };
        if ok != 0 {
            Ok(())
        } else {
            Err(Self::last_error())
        }
    }

    fn add_icon(&self, hwnd: isize) -> Result<(), u32> {
        use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD};
        let mut d = Self::base_data(hwnd);
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = CALLBACK_MSG;
        d.hIcon = self.load_icon();
        for (dst, src) in d.szTip.iter_mut().zip("Warden".encode_utf16()) {
            *dst = src;
        }
        // While Explorer is still starting, an add can time out: try again
        // before giving up. A timed-out add may have worked, so it is removed
        // first (a second add of the same icon fails).
        let mut error = 0;
        for wait_ms in [0, 300, 700] {
            if wait_ms > 0 {
                std::thread::sleep(std::time::Duration::from_millis(wait_ms));
                self.delete_icon(hwnd);
            }
            // SAFETY: fully initialised struct on our stack.
            if unsafe { Shell_NotifyIconW(NIM_ADD, &d) } != 0 {
                return Ok(());
            }
            error = Self::last_error();
        }
        Err(error)
    }

    fn set_icon_version(&self, hwnd: isize) -> Result<(), u32> {
        use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIM_SETVERSION, NOTIFYICON_VERSION_4};
        let mut d = Self::base_data(hwnd);
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        // SAFETY: fully initialised struct on our stack.
        if unsafe { Shell_NotifyIconW(NIM_SETVERSION, &d) } != 0 {
            Ok(())
        } else {
            Err(Self::last_error())
        }
    }

    fn delete_icon(&self, hwnd: isize) -> bool {
        use windows_sys::Win32::UI::Shell::{Shell_NotifyIconW, NIM_DELETE};
        let d = Self::base_data(hwnd);
        // SAFETY: fully initialised struct on our stack.
        unsafe { Shell_NotifyIconW(NIM_DELETE, &d) != 0 }
    }

    fn is_visible(&self, hwnd: isize) -> bool {
        // SAFETY: our own window.
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsWindowVisible(Self::h(hwnd)) != 0 }
    }

    fn icon_present(&self, hwnd: isize) -> bool {
        use windows_sys::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
        // Read-only query: fails (E_FAIL) when the shell has no such icon
        // (Explorer gone, or restarted without our icon). Verified to succeed
        // for an icon in the Windows 11 overflow area.
        // SAFETY: plain data; all-zero is valid (GUID unused: icon by hwnd+id).
        let mut id: NOTIFYICONIDENTIFIER = unsafe { std::mem::zeroed() };
        id.cbSize = std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32;
        id.hWnd = Self::h(hwnd);
        id.uID = ICON_ID;
        let mut r = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 };
        // SAFETY: valid identifier and out-pointer on our stack.
        unsafe { Shell_NotifyIconGetRect(&id, &mut r) >= 0 }
    }

    fn set_cloak(&self, hwnd: isize, on: bool) -> Result<(), u32> {
        use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
        let v: i32 = on as i32;
        // SAFETY: our own window; 4-byte BOOL as documented for DWMWA_CLOAK.
        let hr = unsafe {
            DwmSetWindowAttribute(Self::h(hwnd), DWMWA_CLOAK as u32, &v as *const i32 as *const std::ffi::c_void, 4)
        };
        if hr >= 0 {
            Ok(())
        } else {
            Err(hr as u32)
        }
    }

    fn is_cloaked(&self, hwnd: isize) -> Option<bool> {
        use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
        let mut v: u32 = 0;
        // SAFETY: our own window; DWMWA_CLOAKED fills a 4-byte value.
        let hr = unsafe {
            DwmGetWindowAttribute(Self::h(hwnd), DWMWA_CLOAKED as u32, &mut v as *mut u32 as *mut std::ffi::c_void, 4)
        };
        if hr >= 0 {
            Some(app_cloaked(v))
        } else {
            None
        }
    }

    fn post_close(&self, hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        // SAFETY: our own window; a plain posted message.
        unsafe { PostMessageW(Self::h(hwnd), WM_CLOSE, 0, 0) };
    }

    fn give_up_notice(&self, text: &str) {
        GAVE_UP.store(true, std::sync::atomic::Ordering::Relaxed);
        EXIT_NOTICE.put(text);
    }

    fn report(&self, hwnd: isize, text: &str, icon: bool) {
        use windows_sys::Win32::UI::Shell::{
            Shell_NotifyIconW, NIF_INFO, NIF_SHOWTIP, NIF_TIP, NIIF_WARNING, NIM_MODIFY,
        };
        if icon {
            let mut d = Self::base_data(hwnd);
            // Keep the v4 tooltip (NIF_SHOWTIP + the current tip).
            d.uFlags = NIF_INFO | NIF_TIP | NIF_SHOWTIP;
            for (dst, src) in d.szTip.iter_mut().zip("Warden".encode_utf16()) {
                *dst = src;
            }
            for (dst, src) in d.szInfoTitle.iter_mut().zip("Warden".encode_utf16()) {
                *dst = src;
            }
            let max = d.szInfo.len() - 1;
            for (dst, src) in d.szInfo.iter_mut().take(max).zip(text.encode_utf16()) {
                *dst = src;
            }
            d.dwInfoFlags = NIIF_WARNING;
            // SAFETY: fully initialised struct on our stack.
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &d) } != 0 {
                return;
            }
        }
        // No icon (or the balloon failed): a message box without an owner, on
        // its own thread so the UI thread keeps running. A failed spawn is
        // ignored (never panic: this can run from a Drop).
        let text = text.to_string();
        let _ = std::thread::Builder::new().name("warden-notice".into()).spawn(move || {
            crate::util::message_box(&text, windows_sys::Win32::UI::WindowsAndMessaging::MB_ICONWARNING)
        });
    }

    fn set_hidden_styles(&self, hwnd: isize, on: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
        };
        let hidden = WS_EX_TOOLWINDOW as isize;
        // SAFETY: our own window, UI thread.
        unsafe {
            let ex = GetWindowLongPtrW(Self::h(hwnd), GWL_EXSTYLE);
            let app = WS_EX_APPWINDOW as isize;
            let new = if on {
                self.had_appwindow.set(ex & app != 0);
                (ex | hidden) & !app
            } else if self.had_appwindow.replace(false) {
                (ex & !hidden) | app
            } else {
                ex & !hidden
            };
            if new != ex {
                SetWindowLongPtrW(Self::h(hwnd), GWL_EXSTYLE, new);
            }
        }
    }

    fn set_hidden_prop(&self, hwnd: isize, on: bool) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{RemovePropW, SetPropW};
        let name = crate::util::wide(HIDDEN_PROP);
        // SAFETY: our own window; the value is a non-null marker, not a handle.
        unsafe {
            if on {
                SetPropW(Self::h(hwnd), name.as_ptr(), 1 as _) != 0
            } else {
                RemovePropW(Self::h(hwnd), name.as_ptr());
                true
            }
        }
    }

    fn hide_window(&self, hwnd: isize) {
        // SAFETY: our own window.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                Self::h(hwnd),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_HIDE,
            );
        }
    }

    fn show_no_activate(&self, hwnd: isize) {
        // SAFETY: our own window.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
                Self::h(hwnd),
                windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNA,
            );
        }
    }

    fn show_window(&self, hwnd: isize) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE, SW_SHOW,
        };
        // SAFETY: our own window, UI thread.
        unsafe {
            ShowWindow(Self::h(hwnd), SW_SHOW);
            if IsIconic(Self::h(hwnd)) != 0 {
                ShowWindow(Self::h(hwnd), SW_RESTORE);
            }
            SetForegroundWindow(Self::h(hwnd));
        }
    }

    fn show_menu(&self, hwnd: isize, x: i32, y: i32, hidden: bool) -> usize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            AppendMenuW, CreatePopupMenu, DestroyMenu, GetForegroundWindow, GetSystemMetrics, IsWindow, PostMessageW,
            SetForegroundWindow, SetMenuDefaultItem, TrackPopupMenuEx, MF_SEPARATOR, MF_STRING, SM_MENUDROPALIGNMENT,
            TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_RIGHTBUTTON, WM_NULL,
        };
        let open = crate::util::wide("Open Warden");
        let exit = crate::util::wide("Exit");
        // SAFETY: menu created and destroyed here; strings outlive the calls;
        // our own windows. Microsoft's documented tray-menu pattern:
        // SetForegroundWindow on the menu owner before, WM_NULL after.
        unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return 0;
            }
            AppendMenuW(menu, MF_STRING, CMD_OPEN, open.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, CMD_EXIT, exit.as_ptr());
            SetMenuDefaultItem(menu, CMD_OPEN as u32, 0);
            let align = if GetSystemMetrics(SM_MENUDROPALIGNMENT) != 0 { TPM_RIGHTALIGN } else { TPM_LEFTALIGN };
            // While hidden the cloaked window must never become active: the
            // menu belongs to the invisible helper instead. If the helper
            // can't be created the main window owns the menu but is not
            // brought to the foreground (the menu may then need a click
            // elsewhere or Esc to close, but focus stays where it was).
            let previous = GetForegroundWindow();
            let helper = if hidden { self.menu_owner() } else { std::ptr::null_mut() };
            let plan = menu_owner_plan(hidden, !helper.is_null());
            let owner = if plan.use_helper { helper } else { Self::h(hwnd) };
            if plan.take_foreground {
                SetForegroundWindow(owner);
            }
            let cmd = TrackPopupMenuEx(
                menu,
                align | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY,
                x,
                y,
                owner,
                std::ptr::null(),
            );
            PostMessageW(owner, WM_NULL, 0, 0);
            DestroyMenu(menu);
            let cmd = cmd.max(0) as usize;
            // Dismissed (or Exit) while hidden: give the foreground back to
            // the window that had it (we hold the foreground right now, so
            // this is allowed).
            let alive = !previous.is_null() && IsWindow(previous) != 0;
            if let Some(back) = foreground_after_menu(hidden, cmd, previous as isize, alive, owner as isize, hwnd) {
                SetForegroundWindow(back as _);
            }
            cmd
        }
    }

    fn set_reveal_timer(&self, hwnd: isize, on: bool) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{KillTimer, SetTimer};
        // SAFETY: our own window; no callback (WM_TIMER reaches the subclass).
        unsafe {
            if on {
                SetTimer(Self::h(hwnd), REVEAL_TIMER, REVEAL_FALLBACK_MS, None);
            } else {
                KillTimer(Self::h(hwnd), REVEAL_TIMER);
            }
        }
    }

    /// Destroy the window from the subclass. Verified on Windows (debug build,
    /// eframe 0.31.1 glow): a hidden window gets no frame, so WM_CLOSE /
    /// ViewportCommand::Close would never be processed. DestroyWindow sends
    /// WM_DESTROY -> winit `WindowEvent::Destroyed` -> eframe returns Exit for
    /// the root viewport -> event loop exits -> `save_and_destroy` (App::on_exit,
    /// then the app is dropped) -> exit code 0. Our WM_NCDESTROY handling removes
    /// the icon/subclass on the way. winit's later window drop only posts to the
    /// dead handle (harmless). Same path whether the window is hidden or visible.
    fn close_now(&self, hwnd: isize) {
        // SAFETY: our own window, created by this (UI) thread.
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(Self::h(hwnd));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};
    use std::rc::Rc;

    const TASKBAR: u32 = 0xC0F1;
    const RESTORE: u32 = 0xC0F2;
    const IDS: MessageIds = MessageIds { taskbar_created: TASKBAR, restore: RESTORE };
    /// The invisible menu-owner window of the Win32 backend.
    const MENU_HELPER: isize = -7;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Step {
        IsWindow,
        Subclass,
        Filter,
        Add,
        Version,
    }
    const STEPS: [Step; 5] = [Step::IsWindow, Step::Subclass, Step::Filter, Step::Add, Step::Version];

    /// A tiny model of the parts of Windows the tray touches.
    #[derive(Default)]
    struct World {
        windows: HashSet<isize>,
        visible: HashSet<isize>,
        /// hwnd -> subclass reference data (fixed id: one entry per window).
        subclass: HashMap<isize, usize>,
        subclass_installs: usize,
        icons: HashSet<isize>,
        allowed: Vec<u32>,
        fail: Option<Step>,
        fail_readd: bool,
        fail_remove: bool,
        /// Destroyed windows; any later call with one of them is counted.
        dead: HashSet<isize>,
        touched_dead: usize,
        log: Vec<&'static str>,
        // --- hide-to-tray model ---
        cloaked: HashSet<isize>,
        tool: HashSet<isize>,
        prop: HashSet<isize>,
        focused: Option<isize>,
        /// The shell lost our icon (Explorer gone): NIM_MODIFY fails.
        icon_gone: bool,
        /// DwmSetWindowAttribute(DWMWA_CLOAK) fails with this HRESULT.
        fail_cloak: Option<u32>,
        /// The cloak call "succeeds" but DWMWA_CLOAKED reads back 0.
        cloak_not_applied: bool,
        /// Un-cloaking fails this many more times.
        fail_uncloak: usize,
        fail_prop: bool,
        /// What the fake menu returns (0 = dismissed).
        menu_choice: usize,
        /// DWMWA_CLOAK returns an error but the window did get cloaked.
        cloak_err_but_applied: bool,
        /// The reveal fallback timer is running.
        timer: bool,
        /// DwmGetWindowAttribute(DWMWA_CLOAKED) fails.
        cloak_query_fails: bool,
        /// Uncloaking reports an error although the cloak did go away.
        uncloak_err_but_applied: bool,
        /// WM_CLOSE posted (normal app close path).
        close_posted: usize,
        /// The menu helper window can't be created.
        no_menu_helper: bool,
        /// Windows inside DestroyWindow (WM_NCDESTROY being delivered).
        destroying: HashSet<isize>,
        /// Deliver a restore message from inside this backend call (once).
        reenter_on: Option<&'static str>,
        /// Problems reported outside the window: (text, via the icon).
        reports: Vec<(String, bool)>,
        /// States that must never exist (see `Fake::check`).
        violations: Vec<String>,
    }

    type W = Rc<RefCell<World>>;

    struct Fake(W);

    impl Fake {
        fn call(&self, name: &'static str, hwnd: isize) -> std::cell::RefMut<'_, World> {
            let mut w = self.0.borrow_mut();
            if w.dead.contains(&hwnd) {
                w.touched_dead += 1;
            }
            w.log.push(name);
            w
        }

        /// A re-entrant restore arriving in the middle of `name`.
        fn maybe_reenter(&self, name: &'static str, hwnd: isize) {
            let hit = {
                let mut w = self.0.borrow_mut();
                if w.reenter_on == Some(name) {
                    w.reenter_on = None;
                    true
                } else {
                    false
                }
            };
            if hit {
                dispatch(&self.0, hwnd, RESTORE, 0, 0);
            }
        }

        /// Invariants after every call: never focused while cloaked, never
        /// on screen as a tool window, never cloaked without the property
        /// (a second launch must always ask the instance).
        fn check(&self, hwnd: isize) {
            let mut w = self.0.borrow_mut();
            let on_screen = w.visible.contains(&hwnd) && !w.cloaked.contains(&hwnd);
            if w.cloaked.contains(&hwnd) && w.visible.contains(&hwnd) && !w.tool.contains(&hwnd) {
                let l = w.log.clone();
                w.violations.push(format!("cloaked with a taskbar / Alt+Tab entry after {l:?}"));
            }
            let closing = w.destroying.contains(&hwnd) || w.close_posted > 0;
            if w.cloaked.contains(&hwnd) && !w.prop.contains(&hwnd) && !closing {
                let l = w.log.clone();
                w.violations.push(format!("cloaked without the property after {l:?}"));
            }
            if w.focused == Some(hwnd) && w.cloaked.contains(&hwnd) {
                let l = w.log.clone();
                w.violations.push(format!("focused while cloaked after {l:?}"));
            }
            if on_screen && w.tool.contains(&hwnd) {
                let l = w.log.clone();
                w.violations.push(format!("on screen as a tool window after {l:?}"));
            }
        }
    }

    impl Backend for Fake {
        fn is_window(&self, hwnd: isize) -> bool {
            let w = self.call("is_window", hwnd);
            w.fail != Some(Step::IsWindow) && w.windows.contains(&hwnd)
        }
        fn set_subclass(&self, hwnd: isize, data: usize) -> Result<(), u32> {
            let mut w = self.call("set_subclass", hwnd);
            if w.fail == Some(Step::Subclass) {
                return Err(0);
            }
            w.subclass.insert(hwnd, data);
            w.subclass_installs += 1;
            Ok(())
        }
        fn remove_subclass(&self, hwnd: isize) -> bool {
            let mut w = self.call("remove_subclass", hwnd);
            !w.fail_remove && w.subclass.remove(&hwnd).is_some()
        }
        fn allow_message(&self, hwnd: isize, msg: u32) -> Result<(), u32> {
            let mut w = self.call("allow_message", hwnd);
            if w.fail == Some(Step::Filter) {
                return Err(5);
            }
            w.allowed.push(msg);
            Ok(())
        }
        fn add_icon(&self, hwnd: isize) -> Result<(), u32> {
            let mut w = self.call("add_icon", hwnd);
            if w.fail == Some(Step::Add) || w.fail_readd {
                return Err(1460);
            }
            // Windows refuses a second NIM_ADD for the same (window, id).
            if !w.icons.insert(hwnd) {
                return Err(0);
            }
            Ok(())
        }
        fn set_icon_version(&self, hwnd: isize) -> Result<(), u32> {
            let w = self.call("set_icon_version", hwnd);
            if w.fail == Some(Step::Version) {
                return Err(87);
            }
            Ok(())
        }
        fn delete_icon(&self, hwnd: isize) -> bool {
            self.call("delete_icon", hwnd).icons.remove(&hwnd)
        }
        fn is_visible(&self, hwnd: isize) -> bool {
            self.call("is_visible", hwnd).visible.contains(&hwnd)
        }
        fn icon_present(&self, hwnd: isize) -> bool {
            let w = self.call("icon_present", hwnd);
            !w.icon_gone && w.icons.contains(&hwnd)
        }
        fn set_cloak(&self, hwnd: isize, on: bool) -> Result<(), u32> {
            let r = {
                let mut w = self.call(if on { "cloak" } else { "uncloak" }, hwnd);
                if on {
                    if let Some(hr) = w.fail_cloak {
                        Err(hr)
                    } else {
                        if !w.cloak_not_applied {
                            w.cloaked.insert(hwnd);
                        }
                        if !w.prop.contains(&hwnd) {
                            w.violations.push("cloaked before the property was set".into());
                        }
                        let r = if w.cloak_err_but_applied { Err(0x8000_4005) } else { Ok(()) };
                        drop(w);
                        // Focus is not checked here: hide's very next call
                        // that changes anything (SW_HIDE, same thread, no
                        // message pumping in between) drops it; every later
                        // state is checked.
                        self.maybe_reenter("cloak", hwnd);
                        return r;
                    }
                } else if w.uncloak_err_but_applied {
                    // The call reports an error, yet the cloak is gone.
                    w.cloaked.remove(&hwnd);
                    Err(0x8000_4005)
                } else if w.fail_uncloak > 0 {
                    w.fail_uncloak -= 1;
                    Err(0x8000_4005)
                } else {
                    w.cloaked.remove(&hwnd);
                    Ok(())
                }
            };
            self.check(hwnd);
            r
        }
        fn is_cloaked(&self, hwnd: isize) -> Option<bool> {
            let w = self.call("is_cloaked", hwnd);
            (!w.cloak_query_fails).then(|| w.cloaked.contains(&hwnd))
        }
        fn post_close(&self, hwnd: isize) {
            self.call("post_close", hwnd).close_posted += 1;
        }
        fn give_up_notice(&self, text: &str) {
            // Recorded as a message-box report (shown by main after exit).
            self.0.borrow_mut().log.push("give_up_notice");
            self.0.borrow_mut().reports.push((text.to_string(), false));
        }
        fn set_hidden_styles(&self, hwnd: isize, on: bool) {
            {
                let mut w = self.call(if on { "tool_on" } else { "tool_off" }, hwnd);
                if on {
                    w.tool.insert(hwnd);
                } else {
                    w.tool.remove(&hwnd);
                }
            }
            self.check(hwnd);
            self.maybe_reenter(if on { "tool_on" } else { "tool_off" }, hwnd);
        }
        fn set_hidden_prop(&self, hwnd: isize, on: bool) -> bool {
            {
                let mut w = self.call(if on { "prop_on" } else { "prop_off" }, hwnd);
                if on {
                    if w.fail_prop {
                        return false;
                    }
                    w.prop.insert(hwnd);
                } else {
                    w.prop.remove(&hwnd);
                }
            }
            self.check(hwnd);
            true
        }
        fn hide_window(&self, hwnd: isize) {
            {
                let mut w = self.call("sw_hide", hwnd);
                w.visible.remove(&hwnd);
                if w.focused == Some(hwnd) {
                    w.focused = None;
                }
            }
            self.check(hwnd);
            self.maybe_reenter("sw_hide", hwnd);
        }
        fn show_no_activate(&self, hwnd: isize) {
            self.call("sw_showna", hwnd).visible.insert(hwnd);
            self.check(hwnd);
        }
        fn show_window(&self, hwnd: isize) {
            {
                let mut w = self.call("show_window", hwnd);
                w.visible.insert(hwnd);
                w.focused = Some(hwnd);
            }
            self.check(hwnd);
        }
        fn show_menu(&self, hwnd: isize, _x: i32, _y: i32, hidden: bool) -> usize {
            let choice = {
                let mut w = self.call("show_menu", hwnd);
                let previous = w.focused;
                // The real decisions (shared with the Win32 backend).
                let plan = menu_owner_plan(hidden, !w.no_menu_helper);
                let owner = if plan.use_helper { MENU_HELPER } else { hwnd };
                if plan.take_foreground {
                    w.focused = Some(owner);
                }
                let choice = w.menu_choice;
                let prev = previous.unwrap_or(0);
                if let Some(back) = foreground_after_menu(hidden, choice, prev, prev != 0, owner, hwnd) {
                    w.focused = Some(back);
                }
                choice
            };
            self.check(hwnd);
            choice
        }
        fn report(&self, hwnd: isize, text: &str, icon: bool) {
            self.call("report", hwnd).reports.push((text.to_string(), icon));
        }
        fn set_reveal_timer(&self, hwnd: isize, on: bool) {
            let mut w = self.call(if on { "timer_on" } else { "timer_off" }, hwnd);
            w.timer = on;
        }
        fn close_now(&self, hwnd: isize) {
            self.call("close_now", hwnd);
            // DestroyWindow: WM_NCDESTROY reaches the subclass synchronously.
            destroy(&self.0, hwnd);
        }
    }

    fn world(hwnds: &[isize]) -> W {
        let w = World {
            windows: hwnds.iter().copied().collect(),
            visible: hwnds.iter().copied().collect(),
            ..Default::default()
        };
        Rc::new(RefCell::new(w))
    }

    fn init(w: &W, hwnd: isize) -> Result<Tray, String> {
        Tray::init_with(Box::new(Fake(w.clone())), hwnd, IDS, egui::Context::default())
    }

    /// Deliver a message the way Windows would: through the installed subclass.
    fn dispatch(w: &W, hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> Option<isize> {
        let data = w.borrow().subclass.get(&hwnd).copied()?;
        // SAFETY (test): the subclass data is a live Shared block (freed only
        // after its subclass entry is removed).
        unsafe { (*(data as *const Shared)).handle(msg, wparam, lparam) }
    }

    fn destroy(w: &W, hwnd: isize) {
        // Being destroyed: the cloak ends with the window anyway, so the
        // property may go first.
        w.borrow_mut().destroying.insert(hwnd);
        dispatch(w, hwnd, WM_NCDESTROY, 0, 0);
        let mut w = w.borrow_mut();
        if w.prop.remove(&hwnd) {
            w.violations.push("hidden property outlived the window".into());
        }
        // Cloak and styles are per-window: they end with it.
        w.cloaked.remove(&hwnd);
        w.tool.remove(&hwnd);
        if w.focused == Some(hwnd) {
            w.focused = None;
        }
        w.windows.remove(&hwnd);
        w.visible.remove(&hwnd);
        w.dead.insert(hwnd);
    }

    fn live_states() -> usize {
        LIVE_STATES.with(|n| n.get())
    }

    fn assert_clean(w: &W) {
        let w = w.borrow();
        assert!(w.subclass.is_empty(), "subclass left behind");
        assert!(w.icons.is_empty(), "icon left behind");
        assert_eq!(live_states(), 0, "state not freed");
        assert!(ACTIVE.with(|a| a.get().is_null()), "still marked active");
        assert!(w.prop.is_empty(), "hidden property left behind");
        assert!(w.violations.is_empty(), "{:?}", w.violations);
    }

    /// The window is on screen and usable (not hidden in any way).
    fn assert_shown(w: &W, hwnd: isize) {
        let w = w.borrow();
        assert!(w.visible.contains(&hwnd), "visible");
        assert!(!w.cloaked.contains(&hwnd), "not cloaked");
        assert!(!w.tool.contains(&hwnd), "taskbar button back");
        assert!(!w.prop.contains(&hwnd), "property removed");
        assert!(w.violations.is_empty(), "{:?}", w.violations);
    }

    /// The window is hidden to the tray.
    fn assert_hidden(w: &W, hwnd: isize) {
        let w = w.borrow();
        assert!(w.visible.contains(&hwnd), "keeps WS_VISIBLE (paints keep draining)");
        assert!(w.cloaked.contains(&hwnd), "cloaked");
        assert!(w.tool.contains(&hwnd), "no taskbar button");
        assert!(w.prop.contains(&hwnd), "property set for a second launch");
        assert_ne!(w.focused, Some(hwnd), "not focused");
        assert!(w.violations.is_empty(), "{:?}", w.violations);
    }

    /// The window was left exactly as a visible, normal window.
    fn assert_untouched_visible(w: &W, hwnd: isize) {
        assert_shown(w, hwnd);
    }

    /// The app's next frame after a user restore (it drew one full frame
    /// while still cloaked): complete the reveal.
    fn settle(w: &W, t: &Tray) {
        if w.borrow().timer {
            t.finish_reveal();
        }
        assert!(!w.borrow().timer, "fallback timer stopped");
    }

    fn pos(w: &W, name: &str) -> usize {
        let w = w.borrow();
        w.log.iter().position(|x| *x == name).unwrap_or_else(|| panic!("{name} not called: {:?}", w.log))
    }

    fn callback(event: u32) -> isize {
        ((ICON_ID << 16) | event) as isize
    }

    #[test]
    fn init_success_installs_one_subclass_one_icon_three_messages() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        assert!(t.is_alive());
        {
            let w = w.borrow();
            assert_eq!(w.subclass.len(), 1);
            assert_eq!(w.icons.len(), 1);
            let mut allowed = w.allowed.clone();
            allowed.sort();
            let mut want = vec![TASKBAR, RESTORE, CALLBACK_MSG];
            want.sort();
            assert_eq!(allowed, want, "exactly the three messages");
            let i = |n| w.log.iter().position(|x| *x == n).unwrap();
            assert!(i("is_window") < i("set_subclass"));
            assert!(i("set_subclass") < i("allow_message"));
            assert!(i("allow_message") < i("add_icon"));
            assert!(i("add_icon") < i("set_icon_version"));
        }
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn failure_at_each_step_leaves_nothing_and_retry_succeeds() {
        for step in STEPS {
            let w = world(&[10]);
            w.borrow_mut().fail = Some(step);
            let err = init(&w, 10).err().unwrap_or_else(|| panic!("{step:?} should fail"));
            assert!(err.contains("notification area"), "{err}");
            assert!(err.contains("Closing Warden will exit it as usual"), "{err}");
            assert_clean(&w);

            // Try again = the whole lifecycle from a clean slate.
            w.borrow_mut().fail = None;
            let t = init(&w, 10).unwrap();
            assert!(t.is_alive(), "{step:?}");
            assert_eq!(w.borrow().subclass.len(), 1, "{step:?}");
            assert_eq!(w.borrow().icons.len(), 1, "{step:?}");
            assert_eq!(live_states(), 1);
            drop(t);
            assert_clean(&w);
        }
    }

    #[test]
    fn error_message_names_the_windows_error() {
        let w = world(&[10]);
        w.borrow_mut().fail = Some(Step::Add);
        let err = init(&w, 10).err().unwrap();
        assert_eq!(
            err,
            "Warden couldn't add its icon to the notification area (Windows error 1460). \
             Closing Warden will exit it as usual."
        );
        assert!(init(&world(&[]), 0).is_err(), "no handle: refused");
    }

    #[test]
    fn retry_while_working_ends_with_exactly_one_of_each() {
        let w = world(&[10]);
        // Lead's path: drop, then init again.
        let t = init(&w, 10).unwrap();
        drop(t);
        let t1 = init(&w, 10).unwrap();
        assert_eq!((w.borrow().subclass.len(), w.borrow().icons.len()), (1, 1));
        // Init again while t1 is still installed: t1 is taken down first.
        let t2 = init(&w, 10).unwrap();
        assert!(!t1.is_alive());
        assert!(t2.is_alive());
        assert_eq!((w.borrow().subclass.len(), w.borrow().icons.len()), (1, 1));
        assert_eq!(w.borrow().subclass[&10], t2.shared as usize, "subclass points at the new state");
        // Dropping the superseded tray must not remove the new one's icon/subclass.
        drop(t1);
        assert!(t2.is_alive());
        assert_eq!((w.borrow().subclass.len(), w.borrow().icons.len()), (1, 1));
        drop(t2);
        assert_clean(&w);
    }

    #[test]
    fn retry_after_window_recreated_uses_new_handle() {
        let w = world(&[10, 20]);
        let t = init(&w, 10).unwrap();
        destroy(&w, 10);
        assert!(!t.is_alive());
        drop(t);
        let t = init(&w, 20).unwrap();
        assert!(w.borrow().subclass.contains_key(&20));
        assert!(w.borrow().icons.contains(&20));
        assert_eq!(w.borrow().touched_dead, 0);
        drop(t);
        assert_clean(&w);
        // The stale handle is refused.
        assert!(init(&w, 10).is_err());
        assert_eq!(live_states(), 0);
    }

    #[test]
    fn ncdestroy_then_drop_never_touches_the_old_handle() {
        let w = world(&[10]);
        let mut t = init(&w, 10).unwrap();
        destroy(&w, 10);
        {
            let w = w.borrow();
            assert!(w.icons.is_empty(), "icon removed on WM_NCDESTROY");
            assert!(w.subclass.is_empty(), "subclass removed on WM_NCDESTROY");
        }
        assert!(!t.is_alive());
        let calls = w.borrow().log.len();
        t.shutdown();
        drop(t);
        assert_eq!(w.borrow().log.len(), calls, "no Win32 call after destruction");
        assert_eq!(w.borrow().touched_dead, 0);
        assert_clean(&w);
    }

    #[test]
    fn drop_while_alive_removes_icon_and_subclass_once() {
        let w = world(&[10]);
        let mut t = init(&w, 10).unwrap();
        t.shutdown();
        t.shutdown();
        drop(t);
        let w2 = w.borrow();
        assert_eq!(w2.log.iter().filter(|x| **x == "delete_icon").count(), 1);
        assert_eq!(w2.log.iter().filter(|x| **x == "remove_subclass").count(), 1);
        drop(w2);
        assert_clean(&w);
    }

    #[test]
    fn explorer_restart_deletes_then_adds() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        for _ in 0..2 {
            w.borrow_mut().log.clear();
            assert_eq!(dispatch(&w, 10, TASKBAR, 0, 0), None, "broadcast is passed on");
            let log = w.borrow().log.clone();
            let adds: Vec<usize> = log.iter().enumerate().filter(|(_, x)| **x == "add_icon").map(|(i, _)| i).collect();
            let del = log.iter().position(|x| *x == "delete_icon").unwrap();
            assert_eq!(adds.len(), 1, "{log:?}");
            assert!(del < adds[0], "delete before add: {log:?}");
            assert_eq!(w.borrow().icons.len(), 1);
            assert!(t.is_alive());
        }
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn explorer_restart_failure_while_hidden_shows_window() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().visible.clear(); // hidden to the tray
        w.borrow_mut().fail_readd = true;
        dispatch(&w, 10, TASKBAR, 0, 0);
        assert!(!t.is_alive(), "no icon: the app must close normally from now on");
        assert!(w.borrow().visible.contains(&10), "never left unreachable");
        assert_eq!(t.take_events(), vec![TrayEvent::Restored]);
        assert!(w.borrow().icons.is_empty());
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn restore_paths_show_the_window() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        let hide = |w: &W| w.borrow_mut().visible.clear();
        hide(&w);
        assert_eq!(dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK)), Some(0));
        assert!(w.borrow().visible.contains(&10));
        hide(&w);
        assert_eq!(dispatch(&w, 10, RESTORE, 0, 0), Some(0), "second launch");
        assert!(w.borrow().visible.contains(&10));
        hide(&w);
        assert_eq!(dispatch(&w, 10, WM_COMMAND, CMD_OPEN, 0), Some(0), "menu Open Warden");
        assert!(w.borrow().visible.contains(&10));
        assert_eq!(t.take_events(), vec![TrayEvent::Restored; 3]);
        assert!(t.take_events().is_empty(), "drained");
        // Right-click opens the menu (no show).
        hide(&w);
        let at = (200usize << 16) | 100;
        assert_eq!(dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU)), Some(0));
        assert!(w.borrow().log.contains(&"show_menu"));
        assert!(!w.borrow().visible.contains(&10));
        // Unrelated messages are passed on untouched.
        assert_eq!(dispatch(&w, 10, 0x0005 /* WM_SIZE */, 0, 0), None);
        assert_eq!(dispatch(&w, 10, WM_COMMAND, 0x1234, 0), None);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn refused_subclass_removal_keeps_the_state_alive() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().fail_remove = true;
        drop(t);
        // Windows still routes messages to the block: it must not be freed.
        assert_eq!(live_states(), 1);
        assert!(w.borrow().icons.is_empty());
        // ...and it no longer acts on anything.
        assert_eq!(dispatch(&w, 10, RESTORE, 0, 0), None);
    }

    #[test]
    fn exit_removes_icon_and_closes_the_window() {
        for (msg, wparam) in [(WM_COMMAND, CMD_EXIT), (WM_ENDSESSION, 1)] {
            let w = world(&[10]);
            let t = init(&w, 10).unwrap();
            w.borrow_mut().visible.clear(); // works while hidden
            assert_eq!(dispatch(&w, 10, msg, wparam, 0), Some(0));
            {
                let w = w.borrow();
                assert!(w.icons.is_empty());
                assert!(w.subclass.is_empty(), "WM_NCDESTROY removed the subclass");
                assert_eq!(w.log.iter().filter(|x| **x == "delete_icon").count(), 1, "icon removed once");
                assert_eq!(w.log.iter().filter(|x| **x == "close_now").count(), 1);
            }
            assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested]);
            assert!(!t.is_alive());
            drop(t);
            assert_eq!(w.borrow().touched_dead, 0);
            assert_clean(&w);
        }
        // WM_ENDSESSION with wParam = FALSE (session not ending) is ignored.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        assert_eq!(dispatch(&w, 10, WM_ENDSESSION, 0, 0), None);
        assert!(t.is_alive());
        drop(t);
        assert_clean(&w);
    }

    /// Exit during a change shows the window and waits; choosing it again, or
    /// the session ending, closes at once.
    #[test]
    fn exit_during_a_change_shows_the_window_first() {
        for (again, wparam) in [(WM_COMMAND, CMD_EXIT), (WM_ENDSESSION, 1)] {
            for hidden in [true, false] {
                let w = world(&[10]);
                let t = init(&w, 10).unwrap();
                if hidden {
                    t.hide().unwrap();
                }
                t.set_exit_waits(true);
                assert_eq!(dispatch(&w, 10, WM_COMMAND, CMD_EXIT, 0), Some(0));
                settle(&w, &t);
                assert_shown(&w, 10);
                assert_eq!(w.borrow().focused, Some(10), "brought to the front");
                assert!(t.is_alive(), "still there while it waits");
                assert_eq!(t.take_events(), vec![TrayEvent::ExitWaits, TrayEvent::Restored]);
                // No frame ran since, so the app has told the tray nothing new.
                assert_eq!(dispatch(&w, 10, again, wparam, 0), Some(0));
                assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested]);
                assert!(w.borrow().dead.contains(&10));
                drop(t);
                assert_clean(&w);
            }
        }
        // The session ends during a change: no waiting.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.set_exit_waits(true);
        assert_eq!(dispatch(&w, 10, WM_ENDSESSION, 1, 0), Some(0));
        assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested]);
        drop(t);
        assert_clean(&w);
    }

    // ---- hide to tray (DWM cloak) ------------------------------------------

    #[test]
    fn hide_cloaks_first_then_hides_the_taskbar_button() {
        let w = world(&[10]);
        w.borrow_mut().focused = Some(10);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().log.clear();
        assert_eq!(t.hide(), Ok(()));
        assert!(t.is_hidden());
        assert_hidden(&w, 10);
        // Icon confirmed -> cloak -> read-back -> property -> SW_HIDE -> tool
        // window -> SW_SHOWNA. Nothing visible changes after the cloak.
        let order = ["icon_present", "prop_on", "cloak", "is_cloaked", "sw_hide", "tool_on", "sw_showna"];
        for pair in order.windows(2) {
            assert!(pos(&w, pair[0]) < pos(&w, pair[1]), "{pair:?}: {:?}", w.borrow().log);
        }
        assert!(!w.borrow().log.contains(&"show_window"), "never activated while hidden");
        // Hiding again is a no-op.
        w.borrow_mut().log.clear();
        assert_eq!(t.hide(), Ok(()));
        assert!(w.borrow().log.is_empty());
        assert!(t.take_events().is_empty(), "hiding queues nothing");
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn every_restore_path_uncloaks_before_showing() {
        type Path = fn(&W, &Tray);
        let paths: [(&str, Path); 6] = [
            ("double-click", |w, _| assert_eq!(dispatch(w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK)), Some(0))),
            ("keyboard select", |w, _| assert_eq!(dispatch(w, 10, CALLBACK_MSG, 0, callback(NIN_KEYSELECT)), Some(0))),
            ("menu Open Warden", |w, _| {
                w.borrow_mut().menu_choice = CMD_OPEN;
                assert_eq!(dispatch(w, 10, CALLBACK_MSG, 0, callback(WM_CONTEXTMENU)), Some(0));
            }),
            ("WM_COMMAND Open", |w, _| assert_eq!(dispatch(w, 10, WM_COMMAND, CMD_OPEN, 0), Some(0))),
            ("second launch", |w, _| assert_eq!(dispatch(w, 10, RESTORE, 0, 0), Some(0))),
            ("cloak lost (per-frame check)", |w, t| {
                w.borrow_mut().cloaked.remove(&10);
                t.check_hidden();
            }),
        ];
        for (name, restore) in paths {
            let w = world(&[10]);
            let t = init(&w, 10).unwrap();
            t.hide().unwrap();
            w.borrow_mut().log.clear();
            restore(&w, &t);
            settle(&w, &t);
            assert!(!t.is_hidden(), "{name}");
            assert_shown(&w, 10);
            let user = !name.contains("per-frame");
            if user {
                assert_eq!(w.borrow().focused, Some(10), "{name}: brought to the front");
            } else {
                assert_eq!(w.borrow().focused, None, "{name}: shown without activation");
            }
            let last = if user { "show_window" } else { "sw_showna" };
            let order = ["sw_hide", "uncloak", "tool_off", "prop_off", last];
            for pair in order.windows(2) {
                assert!(pos(&w, pair[0]) < pos(&w, pair[1]), "{name} {pair:?}: {:?}", w.borrow().log);
            }
            assert!(w.borrow().reports.is_empty(), "{name}");
            // Hide/restore can repeat.
            t.hide().unwrap();
            assert_hidden(&w, 10);
            restore(&w, &t);
            settle(&w, &t);
            assert_shown(&w, 10);
            assert_eq!(t.take_events(), vec![TrayEvent::Restored; 2], "{name}");
            drop(t);
            assert_clean(&w);
        }
    }

    #[test]
    fn hide_is_refused_without_a_working_icon() {
        // Explorer gone / icon lost: the shell no longer has it.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().icon_gone = true;
        w.borrow_mut().log.clear();
        let err = t.hide().unwrap_err();
        assert!(err.contains("icon isn't there"), "{err}");
        assert!(err.contains("window stays open"), "{err}");
        assert!(!t.is_hidden());
        assert!(!w.borrow().log.contains(&"cloak"), "window not touched: {:?}", w.borrow().log);
        assert_untouched_visible(&w, 10);
        drop(t);
        assert_clean(&w);

        // Icon could not be re-added after an Explorer restart.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().fail_readd = true;
        dispatch(&w, 10, TASKBAR, 0, 0);
        assert!(!t.is_alive());
        assert!(t.hide().is_err());
        assert_untouched_visible(&w, 10);
        drop(t);
        assert_clean(&w);

        // Window destroyed: refused without touching the dead handle.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        destroy(&w, 10);
        assert!(t.hide().is_err());
        assert_eq!(w.borrow().touched_dead, 0);
        drop(t);
        assert_clean(&w);

        // Shut-down tray.
        let w = world(&[10]);
        let mut t = init(&w, 10).unwrap();
        t.shutdown();
        assert!(t.hide().is_err());
        assert_untouched_visible(&w, 10);
        assert_clean(&w);
    }

    #[test]
    fn hide_is_refused_when_the_cloak_does_not_take() {
        // (a) DwmSetWindowAttribute fails (DWM off, old Windows, ...).
        // (b) The call succeeds but DWMWA_CLOAKED reads back 0.
        // (c) The marker property cannot be set (second launch couldn't tell).
        for case in ["call fails", "read-back", "property"] {
            let w = world(&[10]);
            w.borrow_mut().focused = Some(10);
            let t = init(&w, 10).unwrap();
            match case {
                "call fails" => w.borrow_mut().fail_cloak = Some(0x8007_0005),
                "read-back" => w.borrow_mut().cloak_not_applied = true,
                _ => w.borrow_mut().fail_prop = true,
            }
            let err = t.hide().unwrap_err();
            assert!(err.contains("isn't available"), "{case}: {err}");
            assert!(err.contains("window stays open"), "{case}: {err}");
            if case == "call fails" {
                assert!(err.contains("0x80070005"), "{err}");
            }
            assert!(!t.is_hidden(), "{case}");
            assert_untouched_visible(&w, 10);
            assert_eq!(w.borrow().focused, Some(10), "{case}: focus untouched");
            let log = w.borrow().log.clone();
            assert!(!log.contains(&"sw_hide") && !log.contains(&"tool_on"), "{case}: {log:?}");
            assert!(t.is_alive(), "{case}: the tray itself still works");
            assert!(t.take_events().is_empty());
            drop(t);
            assert_clean(&w);
        }
    }

    #[test]
    fn uncloak_failure_never_leaves_a_focused_invisible_window() {
        // One failure: retried (while not visible), then fine, nothing to report.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_uncloak = 1;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert_shown(&w, 10);
        assert!(w.borrow().reports.is_empty());
        drop(t);
        assert_clean(&w);

        // Persistent failure with a working icon: stays hidden (never
        // focused while cloaked), told via the icon's balloon, and a later
        // restore succeeds.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_uncloak = 2;
        dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK));
        assert_eq!(t.take_events(), vec![TrayEvent::Restored], "app draws one frame");
        settle(&w, &t);
        assert!(t.is_hidden());
        assert!(t.draws_hidden(), "app back to hidden mode");
        assert_hidden(&w, 10);
        {
            let w = w.borrow();
            assert_eq!(w.reports.len(), 1);
            assert!(w.reports[0].1, "reported through the icon (balloon)");
            assert!(w.reports[0].0.contains("0x80004005"), "{:?}", w.reports);
            assert!(w.reports[0].0.contains("Double-click the Warden icon"), "{:?}", w.reports);
        }
        dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK));
        settle(&w, &t);
        assert_shown(&w, 10);
        assert_eq!(w.borrow().focused, Some(10));
        assert_eq!(t.take_events(), vec![TrayEvent::Restored]);
        drop(t);
        assert_clean(&w);

        // Persistent failure without an icon (tray torn down while hidden):
        // Warden can't be shown or reached, so it says so once and closes
        // through the normal path; the window keeps its hidden state (tool
        // window: no taskbar / Alt+Tab entry) until it is gone.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_uncloak = 2;
        drop(t);
        {
            let w = w.borrow();
            assert!(w.tool.contains(&10), "no taskbar / Alt+Tab entry while cloaked");
            assert_ne!(w.focused, Some(10), "never focused while cloaked");
            assert!(w.icons.is_empty(), "icon removed");
            assert!(!w.prop.contains(&10), "property removed");
            assert_eq!(w.close_posted, 1, "closes through the app's normal path");
            assert_eq!(w.reports.len(), 1, "told exactly once");
            assert!(!w.reports[0].1, "message box: no icon to show a balloon");
            assert!(w.reports[0].0.contains("has closed. Start it again."), "{:?}", w.reports);
            assert!(w.violations.is_empty(), "{:?}", w.violations);
        }
        // The window ends with the close.
        w.borrow_mut().cloaked.clear();
        assert_clean(&w);
    }

    #[test]
    fn hide_rollback_that_cannot_uncloak_stays_hidden_and_recoverable() {
        let w = world(&[10]);
        w.borrow_mut().focused = Some(10);
        let t = init(&w, 10).unwrap();
        // The cloak call reports an error but the window did get cloaked, and
        // the rollback can't remove it.
        w.borrow_mut().cloak_err_but_applied = true;
        w.borrow_mut().fail_uncloak = 2;
        assert_eq!(t.hide(), Ok(()));
        assert!(t.is_hidden());
        assert_hidden(&w, 10);
        assert_eq!(w.borrow().reports.len(), 1);
        w.borrow_mut().cloak_err_but_applied = false;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert_shown(&w, 10);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn visible_but_cloaked_window_is_always_recovered() {
        // Our cloak is on although the tray doesn't think it's hidden (e.g. a
        // failed reveal earlier): every restore path uncloaks it.
        for path in ["restore message", "double-click", "Explorer restart without icon"] {
            let w = world(&[10]);
            let t = init(&w, 10).unwrap();
            {
                let mut w = w.borrow_mut();
                w.cloaked.insert(10);
                w.prop.insert(10);
            }
            match path {
                "restore message" => drop(dispatch(&w, 10, RESTORE, 0, 0)),
                "double-click" => drop(dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK))),
                _ => {
                    w.borrow_mut().fail_readd = true;
                    dispatch(&w, 10, TASKBAR, 0, 0);
                }
            }
            assert_shown(&w, 10);
            assert_eq!(w.borrow().focused, Some(10), "{path}");
            drop(t);
            assert_clean(&w);
        }
        // Teardown also recovers it.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        w.borrow_mut().cloaked.insert(10);
        w.borrow_mut().prop.insert(10);
        drop(t);
        assert_shown(&w, 10);
        assert_clean(&w);
    }

    #[test]
    fn tray_menu_while_hidden_never_focuses_the_cloaked_window() {
        const OTHER_APP: isize = 99;
        // Dismissed (Esc / click elsewhere): focus goes back to the other app.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().focused = Some(OTHER_APP);
        let at = (200usize << 16) | 100;
        dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU));
        assert_eq!(w.borrow().focused, Some(OTHER_APP));
        assert_hidden(&w, 10);
        assert!(t.take_events().is_empty());
        // Nothing had the foreground: the helper keeps it, never Warden.
        w.borrow_mut().focused = None;
        dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU));
        assert_eq!(w.borrow().focused, Some(MENU_HELPER));
        assert_hidden(&w, 10);
        // Exit from the menu while hidden: closes, no flash.
        w.borrow_mut().menu_choice = CMD_EXIT;
        dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU));
        assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested]);
        assert!(!w.borrow().log.contains(&"show_window"));
        drop(t);
        assert_clean(&w);

        // Visible: the classic pattern on Warden's own window (unchanged).
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU));
        assert_eq!(w.borrow().focused, Some(10));
        drop(t);
        assert_clean(&w);
    }

    /// Closing the tray while its menu is open (Explorer restarted meanwhile)
    /// keeps the block the menu's handler is still using.
    #[test]
    fn closing_the_tray_under_its_open_menu_frees_nothing() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.state().unwrap().in_menu.set(true);
        drop(t);
        assert_eq!(live_states(), 1, "kept for the open menu");
        assert!(w.borrow().subclass.is_empty() && w.borrow().icons.is_empty(), "the rest is still cleaned up");
    }

    #[test]
    fn a_restore_during_hide_wins() {
        for step in ["cloak", "sw_hide", "tool_on"] {
            let w = world(&[10]);
            let t = init(&w, 10).unwrap();
            w.borrow_mut().reenter_on = Some(step);
            assert_eq!(t.hide(), Ok(()), "{step}");
            assert!(w.borrow().reenter_on.is_none(), "{step}: re-entered");
            // Before the window counts as hidden the restore applies at once;
            // after, it is the deferred user restore: complete it.
            settle(&w, &t);
            assert!(!t.is_hidden(), "{step}");
            assert_shown(&w, 10);
            assert_eq!(w.borrow().focused, Some(10), "{step}");
            assert_eq!(t.take_events(), vec![TrayEvent::Restored], "{step}");
            drop(t);
            assert_clean(&w);
        }
    }

    #[test]
    fn user_restore_draws_one_frame_while_cloaked_then_shows() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        assert!(t.draws_hidden());
        dispatch(&w, 10, RESTORE, 0, 0);
        // Phase 1: the app is told to draw; the window is still hidden.
        assert_eq!(t.take_events(), vec![TrayEvent::Restored]);
        assert!(!t.draws_hidden(), "the app draws this frame");
        assert_hidden(&w, 10);
        assert!(w.borrow().timer, "fallback armed");
        // A second request while pending changes nothing.
        dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK));
        assert_eq!(w.borrow().log.iter().filter(|x| **x == "timer_on").count(), 1);
        // Phase 2a: no frame ran; the fallback timer shows the window.
        assert_eq!(dispatch(&w, 10, WM_TIMER, REVEAL_TIMER, 0), Some(0));
        assert_shown(&w, 10);
        assert!(!w.borrow().timer);
        // Phase 2b: the next frame shows it (and a late timer is harmless).
        t.hide().unwrap();
        dispatch(&w, 10, RESTORE, 0, 0);
        t.finish_reveal();
        assert_shown(&w, 10);
        assert_eq!(dispatch(&w, 10, WM_TIMER, REVEAL_TIMER, 0), Some(0));
        assert_shown(&w, 10);
        // Exit while a restore is pending: timer stopped, no flash.
        t.hide().unwrap();
        dispatch(&w, 10, RESTORE, 0, 0);
        dispatch(&w, 10, WM_COMMAND, CMD_EXIT, 0);
        assert!(!w.borrow().timer);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn unrecoverable_window_closes_warden_with_one_message() {
        // Explorer restart while hidden, icon can't come back, and the window
        // can't be uncloaked: tell once, close through the normal exit path.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_readd = true;
        w.borrow_mut().fail_uncloak = 2;
        dispatch(&w, 10, TASKBAR, 0, 0);
        assert_eq!(t.take_events(), vec![TrayEvent::Restored], "two-step: app draws first");
        settle(&w, &t);
        assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested], "the app's exit path runs");
        {
            let w = w.borrow();
            assert_eq!(w.close_posted, 1);
            assert_eq!(w.reports.len(), 1);
            assert!(!w.reports[0].1);
            assert!(w.reports[0].0.contains("couldn't show its window"), "{:?}", w.reports);
            assert!(w.tool.contains(&10) && w.cloaked.contains(&10), "stays a hidden tool window until closed");
            assert_ne!(w.focused, Some(10));
            assert!(!w.prop.contains(&10));
            assert!(w.violations.is_empty(), "{:?}", w.violations);
        }
        // Nothing more happens: further restores / timers / frames are inert.
        dispatch(&w, 10, RESTORE, 0, 0);
        dispatch(&w, 10, WM_TIMER, REVEAL_TIMER, 0);
        t.check_hidden();
        assert_eq!(w.borrow().reports.len(), 1, "exactly one message");
        assert_eq!(w.borrow().close_posted, 1);
        drop(t);
        assert_eq!(w.borrow().reports.len(), 1);
        // The close destroys the window.
        destroy(&w, 10);
        assert_clean(&w);
    }

    #[test]
    fn give_up_hands_exactly_one_notice_to_main() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_readd = true;
        w.borrow_mut().fail_uncloak = 2;
        dispatch(&w, 10, TASKBAR, 0, 0);
        settle(&w, &t);
        // Repeated triggers after giving up add nothing.
        dispatch(&w, 10, RESTORE, 0, 0);
        dispatch(&w, 10, WM_TIMER, REVEAL_TIMER, 0);
        drop(t);
        let log = w.borrow().log.clone();
        assert_eq!(log.iter().filter(|x| **x == "give_up_notice").count(), 1, "{log:?}");
        assert!(!log.contains(&"report"), "no detached message box: {log:?}");
        destroy(&w, 10);
        assert_clean(&w);

        // The slot main reads: first notice kept, handed over once.
        let slot = NoticeSlot::new();
        assert_eq!(slot.take(), None);
        slot.put("first");
        slot.put("second");
        assert_eq!(slot.take().as_deref(), Some("first"));
        assert_eq!(slot.take(), None, "shown once");
    }

    #[test]
    fn uncloak_error_with_the_cloak_gone_counts_as_shown() {
        // DwmSetWindowAttribute(FALSE) reports an error, but the read-back
        // says our cloak is gone: shown normally (no "hidden" tool window
        // on screen, no per-frame loop), nothing reported.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().uncloak_err_but_applied = true;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert!(!t.is_hidden());
        assert_shown(&w, 10);
        assert_eq!(w.borrow().focused, Some(10));
        assert!(w.borrow().reports.is_empty());
        // The per-frame check has nothing to do afterwards.
        w.borrow_mut().log.clear();
        t.check_hidden();
        assert!(w.borrow().log.is_empty(), "{:?}", w.borrow().log);
        drop(t);
        assert_clean(&w);

        // An error with a FAILED read-back is not confirmed: not success.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().fail_uncloak = 2;
        w.borrow_mut().cloak_query_fails = true;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert!(t.is_hidden(), "stays hidden and restorable");
        assert_eq!(w.borrow().reports.len(), 1);
        w.borrow_mut().cloak_query_fails = false;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert_shown(&w, 10);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn restore_failures_are_reported_once_then_by_message_box() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        // Each failed restore uses both uncloak attempts.
        w.borrow_mut().fail_uncloak = 6;
        for _ in 0..3 {
            dispatch(&w, 10, RESTORE, 0, 0);
            settle(&w, &t);
            assert_hidden(&w, 10);
        }
        let via_icon: Vec<bool> = w.borrow().reports.iter().map(|r| r.1).collect();
        assert_eq!(via_icon, vec![true, false], "balloon, then a message box, then nothing");
        // A success resets the count: the next failure gives a balloon again.
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        assert_shown(&w, 10);
        t.hide().unwrap();
        w.borrow_mut().fail_uncloak = 2;
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        let via_icon: Vec<bool> = w.borrow().reports.iter().map(|r| r.1).collect();
        assert_eq!(via_icon, vec![true, false, true]);
        dispatch(&w, 10, RESTORE, 0, 0);
        settle(&w, &t);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn per_frame_check_acts_only_on_a_successful_read() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        // Query fails: nothing happens.
        w.borrow_mut().cloak_query_fails = true;
        w.borrow_mut().cloaked.remove(&10);
        w.borrow_mut().log.clear();
        t.check_hidden();
        assert!(t.is_hidden());
        assert!(!w.borrow().log.contains(&"sw_hide"), "{:?}", w.borrow().log);
        // Still cloaked: nothing happens.
        w.borrow_mut().cloak_query_fails = false;
        w.borrow_mut().cloaked.insert(10);
        t.check_hidden();
        assert_hidden(&w, 10);
        // Read OK and the APP cloak is gone: restored without activation.
        w.borrow_mut().cloaked.remove(&10);
        t.check_hidden();
        assert_shown(&w, 10);
        assert_eq!(w.borrow().focused, None, "not brought to the front");
        assert_eq!(t.take_events(), vec![TrayEvent::Restored]);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn menu_owner_and_foreground_decisions() {
        // Hidden: helper owns the menu and takes the foreground.
        assert_eq!(menu_owner_plan(true, true), MenuOwnerPlan { use_helper: true, take_foreground: true });
        // Hidden, no helper: the main window owns it but never takes the foreground.
        assert_eq!(menu_owner_plan(true, false), MenuOwnerPlan { use_helper: false, take_foreground: false });
        // Visible: classic pattern on Warden's window.
        assert_eq!(menu_owner_plan(false, true), MenuOwnerPlan { use_helper: false, take_foreground: true });
        let (prev, helper, main) = (99, -7, 10);
        // Dismissed or Exit while hidden: back to the previous window.
        assert_eq!(foreground_after_menu(true, 0, prev, true, helper, main), Some(prev));
        assert_eq!(foreground_after_menu(true, CMD_EXIT, prev, true, helper, main), Some(prev));
        // Open: Warden takes the foreground itself (after uncloaking).
        assert_eq!(foreground_after_menu(true, CMD_OPEN, prev, true, helper, main), None);
        // Never to a dead / missing window, the owner, or Warden's own window.
        assert_eq!(foreground_after_menu(true, 0, prev, false, helper, main), None);
        assert_eq!(foreground_after_menu(true, 0, 0, false, helper, main), None);
        assert_eq!(foreground_after_menu(true, 0, helper, true, helper, main), None);
        assert_eq!(foreground_after_menu(true, 0, main, true, helper, main), None);
        // Visible: unchanged behaviour.
        assert_eq!(foreground_after_menu(false, 0, prev, true, main, main), None);

        // Through the tray with no helper: focus never reaches the cloaked window.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        w.borrow_mut().no_menu_helper = true;
        w.borrow_mut().focused = Some(99);
        dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_CONTEXTMENU));
        assert_eq!(w.borrow().focused, Some(99));
        assert_hidden(&w, 10);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn hide_refusals_say_why() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        destroy(&w, 10);
        assert_eq!(t.hide(), Err(HIDE_TRAY_GONE.to_string()));
        drop(t);
        assert_clean(&w);

        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        // SAFETY (test): live block owned by `t`.
        unsafe { &*t.shared }.exiting.set(true);
        assert_eq!(t.hide(), Err(HIDE_EXITING.to_string()));
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn only_our_own_cloak_counts() {
        assert!(app_cloaked(0x1));
        assert!(app_cloaked(0x3), "ours, and on another desktop");
        assert!(!app_cloaked(0x2), "shell cloak only (another virtual desktop)");
        assert!(!app_cloaked(0x4), "inherited only");
        assert!(!app_cloaked(0x6));
        assert!(!app_cloaked(0));
    }

    #[test]
    fn explorer_restart_while_hidden_keeps_it_hidden_and_restorable() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        dispatch(&w, 10, TASKBAR, 0, 0);
        assert!(t.is_alive());
        assert_eq!(w.borrow().icons.len(), 1, "icon re-added");
        assert_hidden(&w, 10);
        dispatch(&w, 10, CALLBACK_MSG, 0, callback(WM_LBUTTONDBLCLK));
        settle(&w, &t);
        assert_shown(&w, 10);
        t.hide().unwrap();
        assert_hidden(&w, 10);
        // Re-add fails while hidden: two-step reveal (app draws first), then
        // shown again (uncloaked); tray dead.
        w.borrow_mut().fail_readd = true;
        dispatch(&w, 10, TASKBAR, 0, 0);
        assert!(!t.is_alive());
        assert!(t.is_hidden() && !t.draws_hidden(), "pending: the app draws one frame first");
        settle(&w, &t);
        assert!(!t.is_hidden());
        assert_shown(&w, 10);
        assert_eq!(t.take_events(), vec![TrayEvent::Restored, TrayEvent::Restored]);
        drop(t);
        assert_clean(&w);
    }

    #[test]
    fn shutdown_while_hidden_shows_the_window_first() {
        // Turning the setting off / Try again / app drop while hidden.
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        drop(t);
        assert_shown(&w, 10);
        assert_clean(&w);
        // A new init while hidden supersedes the old tray: also shown first.
        let w = world(&[10]);
        let t1 = init(&w, 10).unwrap();
        t1.hide().unwrap();
        let t2 = init(&w, 10).unwrap();
        assert_shown(&w, 10);
        assert!(!t1.is_hidden() && !t2.is_hidden());
        drop(t1);
        drop(t2);
        assert_clean(&w);
    }

    #[test]
    fn exit_or_session_end_while_hidden_removes_icon_and_property() {
        for (msg, wparam) in [(WM_COMMAND, CMD_EXIT), (WM_ENDSESSION, 1)] {
            let w = world(&[10]);
            let t = init(&w, 10).unwrap();
            t.hide().unwrap();
            assert_eq!(dispatch(&w, 10, msg, wparam, 0), Some(0));
            {
                let w = w.borrow();
                assert!(w.icons.is_empty(), "icon removed");
                assert!(w.prop.is_empty(), "property removed");
                assert!(w.dead.contains(&10), "window destroyed (cloak ends with it)");
                assert!(!w.log.contains(&"show_window"), "no flash on exit");
            }
            assert_eq!(t.take_events(), vec![TrayEvent::ExitRequested]);
            drop(t);
            assert_eq!(w.borrow().touched_dead, 0);
            assert_clean(&w);
        }
    }

    #[test]
    fn window_destroyed_while_hidden_leaves_nothing() {
        // WM_DESTROY/WM_NCDESTROY from anywhere (e.g. eframe closing).
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        destroy(&w, 10);
        assert!(w.borrow().violations.is_empty(), "{:?}", w.borrow().violations);
        assert!(!t.is_alive() && !t.is_hidden());
        let calls = w.borrow().log.len();
        drop(t);
        assert_eq!(w.borrow().log.len(), calls, "no call on the dead handle");
        assert_clean(&w);
        // The next launch is a fresh window: nothing hidden carries over.
        let w2 = world(&[20]);
        let t = init(&w2, 20).unwrap();
        assert!(!t.is_hidden());
        assert_shown(&w2, 20);
        drop(t);
        assert_clean(&w2);
    }

    #[test]
    fn second_launch_asks_a_hidden_instance_to_show_itself() {
        // Hidden to the tray (cloaked, still WS_VISIBLE): ask, never focus.
        assert!(second_launch_asks_instance(true, true, true));
        // Property set in the gap before the cloak: ask.
        assert!(second_launch_asks_instance(true, true, false));
        // Visible but still app-cloaked without the property: ask.
        assert!(second_launch_asks_instance(true, false, true));
        // Not visible at all: ask.
        assert!(second_launch_asks_instance(false, false, false));
        // Ordinary visible (or minimised) window: restore directly (v0.3).
        assert!(!second_launch_asks_instance(true, false, false));
    }

    #[test]
    fn menu_and_unrelated_messages_do_not_unhide() {
        let w = world(&[10]);
        let t = init(&w, 10).unwrap();
        t.hide().unwrap();
        let at = (200usize << 16) | 100;
        assert_eq!(dispatch(&w, 10, CALLBACK_MSG, at, callback(WM_CONTEXTMENU)), Some(0));
        for m in [0x0006u32 /* WM_ACTIVATE */, 0x001C /* WM_ACTIVATEAPP */, 0x0005 /* WM_SIZE */] {
            assert_eq!(dispatch(&w, 10, m, 1, 0), None);
        }
        assert_hidden(&w, 10);
        assert!(t.take_events().is_empty());
        drop(t);
        assert_clean(&w);
    }
}
