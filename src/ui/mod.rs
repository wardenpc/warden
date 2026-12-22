//! Warden UI (eframe/egui 0.31).
//!
//! Design rules:
//! - Startup is side-effect free: only read-only queries run (in background threads).
//! - Every backend call that may spawn processes / touch the registry runs on a worker
//!   thread; results come back through an mpsc channel and trigger a repaint.
//! - Expensive reads (tweak status, current DNS, game priorities) are cached and refreshed
//!   on startup, after every action, on page switch and via the refresh button.
//! - All colours come from the active [`theme::Theme`].

mod chrome;
#[cfg(feature = "test-instance")]
mod devtools;
pub(crate) mod icons;
#[cfg(feature = "test-instance")]
pub use devtools::dev_viewport;
mod glass;
mod intel;
mod lifecycle;
pub(crate) use lifecycle::window_opened;
mod older;
mod onboarding;
mod pages;
#[cfg(all(test, debug_assertions))]
mod smoke;
mod splash;
mod surface;
mod switch;
mod table;
pub mod theme;
mod widgets;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, vec2, Align2, Frame, Margin, RichText, Stroke};

use crate::net_dns::{self, BenchProgress, DnsResult};
use crate::net_ping::PingMonitor;
use crate::priority::{self, GamePriority};
use crate::settings::Settings;
use crate::tweaks::{self, Status, TweakInfo};
use crate::util;

use pages::opt_in_body;
use pages::{Group, Page};
use theme::Theme;
use widgets::{danger_button, primary_button, secondary_button};

/// Version shown in the UI: always the one in Cargo.toml (never hard-coded).
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// Official tagline, reproduced exactly wherever Warden is introduced.
pub const TAGLINE: &str = "A better way to optimize.";

const TOAST_SECS: f32 = 4.0;
const TOAST_MAX_SECS: f32 = 18.0;
/// Hard cap for the splash: a hung startup read must never block the UI.
const SPLASH_MAX_SECS: f32 = 4.0;
const SPLASH_FADE_SECS: f32 = 0.22;
const DEFAULT_PING_TARGET: &str = "1.1.1.1";

/// Headless UI tests (`ui/smoke.rs`) only: no background read starts
/// (hardware, network, registry, display, files), so the pages draw only
/// what a test puts in. Always false in the app.
pub(in crate::ui) const READS_OFF: bool = cfg!(test);

// ---------------------------------------------------------------------------
// State types
// ---------------------------------------------------------------------------

/// What to refresh / record once a background action completes.
#[derive(Clone, Copy, Default)]
struct After {
    tweaks: bool,
    dns: bool,
    games: bool,
    /// Store the result text in the "Quick actions" card as well.
    quick: bool,
    /// Page-owned follow-up (e.g. refresh the startup list) run on the UI thread.
    then: Option<fn(&mut WardenApp)>,
}

/// The executable chosen on the Games page, with its checked architecture.
#[derive(Clone, Debug)]
pub(in crate::ui) struct PickedExe {
    pub path: std::path::PathBuf,
    pub name: String,
    pub arch: Result<priority::arch::ExeArch, String>,
}

/// A state-changing action described by a page module and confirmed via the
/// shared modal (`Confirm::Generic`).
pub(in crate::ui) struct GenericConfirm {
    pub title: String,
    /// Bullet lines describing exactly what will change.
    pub lines: Vec<String>,
    /// Muted footnote (e.g. how to undo).
    pub note: Option<String>,
    pub confirm_label: String,
    pub danger: bool,
    /// Busy label shown while the action runs.
    pub busy_label: String,
    pub after: After,
    pub action: Box<dyn FnOnce() -> (bool, String) + Send>,
}

/// Which background read a message belongs to (used for failure reporting).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ReadKind {
    Tweaks,
    Dns,
    Priorities,
    ExePicker,
    Drift,
    HistoryExport,
}

impl ReadKind {
    fn label(self) -> &'static str {
        match self {
            ReadKind::Tweaks => "tweak status",
            ReadKind::Dns => "DNS configuration",
            ReadKind::Priorities => "game priorities",
            ReadKind::ExePicker => "file chooser result",
            ReadKind::Drift => "check of changes Warden applied",
            ReadKind::HistoryExport => "history export",
        }
    }
}

enum Msg {
    // Never sent in a test build: actions are only recorded (`spawn_action`).
    #[cfg_attr(test, allow(dead_code))]
    ActionDone {
        ok: bool,
        text: String,
        after: After,
    },
    /// Tweak statuses + whether Warden holds a backup for each, and where a
    /// change still holds when that isn't what is in use. `gen` is the
    /// tweak generation the read started in; stale reads are discarded.
    Statuses {
        gen: u64,
        list: Vec<(&'static str, Status, bool, Option<tweaks::Elsewhere>)>,
    },
    /// Status (and backup presence) re-read right after a tweak apply/revert
    /// (sent before ActionDone).
    TweakVerified(&'static str, Status, bool),
    Dns {
        adapters: Vec<net_dns::DnsAdapter>,
        backup: bool,
    },
    Priorities(Result<Vec<priority::Listed>, String>),
    /// File name chosen in the "Browse…" dialog (None = cancelled).
    PickedExe(Option<PickedExe>),
    /// The history export ended: where it was saved, or None if cancelled.
    HistoryExported(Option<Result<std::path::PathBuf, String>>),
    /// The start-up check of changes Warden applied.
    Drift(crate::drift::Report),
    /// A read-only query panicked; clears its loading flag.
    ReadFailed(ReadKind),
    /// Informational toast from a non-action worker (e.g. settings save).
    Notice {
        ok: bool,
        text: String,
    },
}

enum Confirm {
    RevertAll,
    UseDns {
        name: String,
        v4: Vec<String>,
        v6: Vec<String>,
    },
    RestoreDns,
    /// Explicit opt-in before applying a Performance Experimental tweak.
    /// `bool`: the user ticked "I understand"; Apply stays disabled until then.
    OptIn(&'static str, bool),
    /// Page-defined confirmation (startup toggles, history restores, tests...).
    Generic(GenericConfirm),
}

struct Toast {
    ok: bool,
    text: String,
    born: Instant,
}

impl Toast {
    /// Seconds this message still shows.
    fn left(&self) -> f32 {
        toast_secs(&self.text) - self.born.elapsed().as_secs_f32()
    }
}

/// How long a message shows: longer ones (a restart note, an error) stay long
/// enough to read.
fn toast_secs(text: &str) -> f32 {
    (TOAST_SECS + (text.chars().count() as f32 - 60.0) / 15.0).clamp(TOAST_SECS, TOAST_MAX_SECS)
}

/// Snapshot of the benchmark progress taken once per frame (lock held briefly).
struct BenchView {
    done: usize,
    total: usize,
    running: bool,
    finished: bool,
    error: Option<String>,
    results: Vec<DnsResult>,
    phase: net_dns::BenchPhase,
    cancelling: bool,
    cancelled: bool,
    note: Option<String>,
}

/// Startup splash: shown until the initial reads report (or the hard cap).
struct Splash {
    started: Instant,
    /// Initial reads still outstanding.
    pending: Vec<ReadKind>,
    /// Set once dismissed; the fade-out runs from here.
    dismissed: bool,
}

/// Editing state of the Settings > Accent card.
struct AccentEditor {
    rgb: [u8; 3],
    hex: String,
    hex_error: Option<String>,
}

// ---------------------------------------------------------------------------
// App
// ---------------------------------------------------------------------------

pub struct WardenApp {
    ctx: egui::Context,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,

    page: Page,
    /// When the page on screen was opened (its content fades in).
    page_opened: Option<Instant>,

    // Appearance
    theme: Theme,
    settings: Settings,
    settings_dirty: Option<Instant>,
    settings_saves: SettingsSaves,
    accent_edit: AccentEditor,

    // Static data
    tweaks: Vec<TweakInfo>,
    resolver_names: HashMap<String, String>,

    // Cached reads
    statuses: HashMap<&'static str, Status>,
    /// Tweaks Warden can revert (it holds a backup for them).
    tweak_backups: std::collections::HashSet<&'static str>,
    /// Changes that still hold, but not on the adapter or power plan in use.
    tweak_elsewhere: HashMap<&'static str, tweaks::Elsewhere>,
    /// Bumped whenever an action starts or finishes; status reads started in an
    /// older generation are discarded so they never overwrite verified state.
    tweak_gen: u64,
    loading_tweaks: bool,
    current_dns: Vec<String>,
    /// The active adapters with their DNS servers (`current_dns` lists these).
    dns_adapters: Vec<net_dns::DnsAdapter>,
    dns_backup: bool,
    loading_dns: bool,
    priorities: Vec<priority::Listed>,
    /// Why Warden's records of them can't be read, if so.
    priorities_error: Option<String>,
    loading_priorities: bool,
    /// The "Browse…" file dialog is open.
    picking_exe: bool,
    /// Start-up check of changes Warden applied (`crate::drift`); None until it finishes.
    drift: Option<crate::drift::Report>,

    // Actions
    busy: Option<String>,
    /// Tweak whose switch is mid-change: (id, target state = applied?).
    /// The switch shows a pending state until the verified result arrives.
    pending_tweak: Option<(&'static str, bool)>,
    confirm: Option<Confirm>,
    /// Result of the clean migration from an older Warden version, shown once.
    older_notice: Option<crate::legacy::Notice>,
    older: older::OlderState,
    toasts: Vec<Toast>,
    quick_result: Option<(bool, String)>,
    /// Category shown on Optimize > Tweaks.
    tweak_category: tweaks::Category,

    // Network
    bench: Arc<Mutex<BenchProgress>>,
    ping: PingMonitor,
    ping_input: String,

    // Games
    /// Chosen via Browse (a typed name can't be checked for architecture).
    picked_exe: Option<PickedExe>,
    /// No preselection (plan 2.G): the user must pick a class.
    prio_input: Option<GamePriority>,

    // Branding / chrome
    lockup: egui::TextureHandle,
    splash: Splash,
    onboarding: onboarding::Onboarding,
    /// Gradient ramps used by cards and buttons (kept alive here).
    _ramps: [egui::TextureHandle; 3],
    /// Native window backdrop (DWM) state.
    backdrop: glass::NativeBackdrop,
    /// Blur under floating surfaces.
    frost: glass::Frost,
    data_dir: std::path::PathBuf,

    // Page-owned state (each defined in its page module)
    sys: pages::SystemState,
    hist: pages::HistoryState,
    diag: pages::NetDiagState,
    ready: pages::ReadinessState,
    disp: pages::DisplayState,
    mouse: crate::mouse_rate::MouseCheck,
    debloat: pages::DebloatState,
    reso: pages::ResolutionState,
    trialp: pages::TrialState,
    scenariop: pages::ScenarioState,
    nethist: pages::NetHistoryState,
    sensorp: pages::SensorUiState,
    audit: pages::AuditState,
    benchp: pages::BenchState,
    comparep: pages::CompareState,
    optp: pages::OptimizeState,
    /// "Check for updates": what the last press found.
    update_check: pages::UpdateCheck,
    // v0.5 shared hardware facts / inventory / driver health (read once, Refresh to re-read)
    intel: intel::IntelState,
    /// Warden changed something since the hardware and findings were read.
    intel_stale: bool,
    inv: pages::investigate::InvestigateState,
    gpu: pages::games::GpuPrefState,

    // Window lifecycle (close routing, tray visibility)
    life: lifecycle::WindowLife,
    /// On-screen test tooling (test-instance builds only).
    #[cfg(feature = "test-instance")]
    dev: devtools::DevTools,
    /// Headless UI tests: labels of the actions that would have started
    /// (none ever runs in a test).
    #[cfg(test)]
    test_actions: Vec<String>,
}

impl WardenApp {
    pub fn new(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        let mut app = Self::build(cc, settings);
        app.start();
        app
    }

    /// The app with nothing started: no notices taken, no reads, no ping.
    fn build(cc: &eframe::CreationContext<'_>, settings: Settings) -> Self {
        let ctx = cc.egui_ctx.clone();
        theme::install_fonts(&ctx);
        let ramps = surface::init(&ctx);
        // Motion and Performance Mode first: the style reads them.
        switch::set_motion(settings.motion);
        switch::set_performance_mode(settings.performance_mode);
        let theme = build_theme(&settings);
        theme::apply(&theme, &ctx);
        chrome::apply_native_window_style(cc);

        let (tx, rx) = channel();

        let tweaks = tweaks::all();
        let mut resolver_names = HashMap::new();
        for r in net_dns::resolvers() {
            for ip in r.v4.iter().chain(r.v6.iter()) {
                if !ip.is_empty() {
                    resolver_names.insert(ip.to_ascii_lowercase(), r.name.to_string());
                }
            }
        }

        // Harmless ICMP monitor to a public resolver; started/stopped by the
        // ping lifecycle hooks (pages/ping_life.rs).
        let ping = PingMonitor::new();
        ping.set_target(DEFAULT_PING_TARGET);

        // The art is downscaled a lot in the title bar: mipmaps keep the thin strokes clean.
        let [lw, lh] = crate::assets::LOCKUP_SIZE;
        let lockup = ctx.load_texture(
            "warden-lockup",
            egui::ColorImage::from_rgba_unmultiplied([lw as usize, lh as usize], crate::assets::LOCKUP_RGBA),
            egui::TextureOptions { mipmap_mode: Some(egui::TextureFilter::Linear), ..egui::TextureOptions::LINEAR },
        );

        let rgb = [theme.accent.r(), theme.accent.g(), theme.accent.b()];
        Self {
            ctx,
            tx,
            rx,
            page: Page::Overview,
            page_opened: None,
            theme,
            accent_edit: AccentEditor { rgb, hex: theme::to_hex(theme.accent), hex_error: None },
            settings,
            settings_dirty: None,
            settings_saves: Default::default(),
            tweaks,
            resolver_names,
            statuses: HashMap::new(),
            tweak_backups: Default::default(),
            tweak_elsewhere: Default::default(),
            tweak_gen: 0,
            loading_tweaks: false,
            current_dns: Vec::new(),
            dns_adapters: Vec::new(),
            dns_backup: false,
            loading_dns: false,
            priorities: Vec::new(),
            priorities_error: None,
            loading_priorities: false,
            picking_exe: false,
            drift: None,
            busy: None,
            pending_tweak: None,
            confirm: None,
            older_notice: None,
            older: Default::default(),
            toasts: Vec::new(),
            quick_result: None,
            tweak_category: tweaks::Category::Performance,
            bench: Arc::new(Mutex::new(BenchProgress::default())),
            ping,
            ping_input: DEFAULT_PING_TARGET.to_string(),
            picked_exe: None,
            prio_input: None,
            lockup,
            onboarding: onboarding::Onboarding::default(),
            _ramps: ramps,
            backdrop: glass::NativeBackdrop::default(),
            frost: glass::Frost::new(cc.gl.as_ref()),
            splash: Splash {
                started: Instant::now(),
                pending: vec![ReadKind::Tweaks, ReadKind::Dns],
                dismissed: false,
            },
            data_dir: util::data_dir(),
            sys: Default::default(),
            hist: Default::default(),
            diag: Default::default(),
            ready: Default::default(),
            disp: Default::default(),
            mouse: Default::default(),
            debloat: Default::default(),
            reso: Default::default(),
            trialp: Default::default(),
            scenariop: Default::default(),
            nethist: Default::default(),
            sensorp: Default::default(),
            audit: Default::default(),
            benchp: Default::default(),
            comparep: Default::default(),
            optp: Default::default(),
            update_check: Default::default(),
            intel: Default::default(),
            intel_stale: false,
            inv: Default::default(),
            gpu: Default::default(),
            life: Default::default(),
            #[cfg(feature = "test-instance")]
            dev: devtools::DevTools::from_env(),
            #[cfg(test)]
            test_actions: Vec::new(),
        }
    }

    /// Start-up notices and the read-only start-up reads (background threads).
    fn start(&mut self) {
        if self.settings.unreadable {
            self.toast(false, crate::settings::UNREADABLE_MESSAGE);
        } else if self.settings.read_only {
            self.toast(false, "Settings were saved by a newer version of Warden. Changes made here won't be saved.");
        }
        let restarted: Vec<&str> = [
            (self.settings.restarted, "settings"),
            (crate::history::restarted(), "History"),
            (crate::profiles::ProfileStore::load().restarted, "profiles"),
        ]
        .iter()
        .filter_map(|(yes, what)| yes.then_some(*what))
        .collect();
        if !restarted.is_empty() {
            self.toast(false, crate::settings::restarted_message(&restarted));
        }
        self.older_notice = crate::legacy::take_notice();
        self.older.waiting = crate::legacy::waiting_count();
        if let Some((ok, text)) = priority::take_startup_note() {
            self.toast(ok, &text);
        }
        // The live ping is opt-in (0.9.0): it runs only if the user started it before.
        self.ping.set_user_stopped(!self.settings.live_ping);
        self.ping_app_started();
        self.resolution_start();
        // Read-only startup queries (background threads). The splash waits for these.
        self.refresh_tweaks();
        self.refresh_dns();
        // Changes Warden applied that no longer hold: once per start, read-only.
        self.spawn_read(ReadKind::Drift, || Msg::Drift(crate::drift::startup_check()));
        // Hardware facts + driver health: one background read, never polled.
        let ctx = self.ctx.clone();
        self.intel.request(&ctx);
        // A storage speed test folder an earlier run left behind (Warden closed mid-test).
        if !cfg!(test) {
            let _ = std::thread::Builder::new()
                .name("warden-speedtest-cleanup".into())
                .spawn(crate::probe::diskbench::cleanup_leftovers);
        }
    }

    // -----------------------------------------------------------------------
    // Appearance
    // -----------------------------------------------------------------------

    /// Rebuild + install the theme from the current settings and schedule a save.
    fn appearance_changed(&mut self) {
        let was_see_through = self.theme.see_through;
        self.theme = build_theme(&self.settings);
        // Keep the composition state; the next frame's sync re-checks it.
        self.theme.see_through = self.theme.glass && was_see_through;
        self.theme.frosted = self.theme.glass && glass::frost_available();
        theme::apply(&self.theme, &self.ctx);
        let a = self.theme.accent;
        self.accent_edit.rgb = [a.r(), a.g(), a.b()];
        self.settings_dirty = Some(Instant::now());
    }

    fn set_theme(&mut self, id: theme::ThemeId) {
        self.settings.theme = id.as_str().to_string();
        self.appearance_changed();
        self.accent_edit.hex = theme::to_hex(self.theme.accent);
        self.accent_edit.hex_error = None;
    }

    /// `None` resets to the theme default. `sync_hex` = false while the user types.
    fn set_accent(&mut self, accent: Option<egui::Color32>, sync_hex: bool) {
        self.settings.accent = accent.map(theme::to_hex);
        self.appearance_changed();
        if sync_hex {
            self.accent_edit.hex = theme::to_hex(self.theme.accent);
            self.accent_edit.hex_error = None;
        }
    }

    /// Debounced save (colour-picker drags change the accent every frame).
    fn flush_settings(&mut self, force: bool) {
        let Some(since) = self.settings_dirty else { return };
        if self.settings.read_only {
            // Newer settings file: never overwritten (one notice shown at start-up).
            self.settings_dirty = None;
            return;
        }
        let dragging = self.ctx.input(|i| i.pointer.any_down());
        if !force && (since.elapsed() < Duration::from_millis(400) || dragging) {
            self.ctx.request_repaint_after(Duration::from_millis(450));
            return;
        }
        self.settings_dirty = None;
        let s = self.settings.clone();
        let saved = self.settings_saves.start();
        if force {
            if s.save().is_ok() {
                saved();
            }
        } else {
            let tx = self.tx.clone();
            std::thread::spawn(move || match s.save() {
                Ok(()) => saved(),
                Err(e) => {
                    let _ = tx.send(Msg::Notice { ok: false, text: e });
                }
            });
        }
    }

    // -----------------------------------------------------------------------
    // Background plumbing
    // -----------------------------------------------------------------------

    fn spawn_read(&self, kind: ReadKind, f: impl FnOnce() -> Msg + Send + 'static) {
        if READS_OFF {
            return;
        }
        let tx = self.tx.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let msg = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(Msg::ReadFailed(kind));
            let _ = tx.send(msg);
            ctx.request_repaint();
        });
    }

    /// Run a state-changing backend action on a worker thread. Only one at a time.
    fn spawn_action(&mut self, label: &str, after: After, f: impl FnOnce() -> (bool, String) + Send + 'static) {
        if self.busy.is_some() {
            return;
        }
        // Headless UI tests: the action is recorded and never run, so no
        // apply, revert, elevation or write is reachable from a test.
        #[cfg(test)]
        {
            let _ = (after, f);
            self.test_actions.push(label.to_string());
        }
        #[cfg(not(test))]
        {
            self.busy = Some(label.to_string());
            // Any status read already in flight predates this action.
            self.tweak_gen += 1;
            let tx = self.tx.clone();
            let ctx = self.ctx.clone();
            std::thread::spawn(move || {
                let (ok, text) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
                    .unwrap_or_else(|_| (false, "Internal error: the operation panicked".into()));
                let (ok, text) = crate::link_speed::with_warnings((ok, text));
                let _ = tx.send(Msg::ActionDone { ok, text, after });
                ctx.request_repaint();
            });
        }
    }

    /// What a status read covers. Retired tweaks too: their Revert is shown
    /// while a backup exists. Debloat's services and policies for the drift
    /// notice, which ends when one is restored (`drift_now`).
    fn status_ids(&self) -> Vec<&'static str> {
        let retired = tweaks::retired();
        let tweaks = self.tweaks.iter().map(|t| t.id).chain(retired.iter().map(|t| t.id));
        tweaks.chain(crate::debloat::machine_ids()).collect()
    }

    fn refresh_tweaks(&mut self) {
        if self.loading_tweaks || READS_OFF {
            return;
        }
        self.loading_tweaks = true;
        let ids = self.status_ids();
        let gen = self.tweak_gen;
        self.spawn_read(ReadKind::Tweaks, move || Msg::Statuses {
            gen,
            list: ids
                .into_iter()
                .map(|id| {
                    #[allow(unused_mut)]
                    let mut status = tweaks::status(id);
                    // Test builds only (WARDEN_DEV_DEMO=bgrec): background
                    // recording reads as on, so the switch is offered on
                    // screen. Display only: nothing is read or written.
                    #[cfg(feature = "test-instance")]
                    if id == "game_dvr_off" && devtools::demo("bgrec") {
                        status = tweaks::background_recording_status(Some(1));
                    }
                    let backed = tweaks::has_backup(id);
                    let elsewhere = if backed { tweaks::recorded_status(id, status).1 } else { None };
                    (id, status, backed, elsewhere)
                })
                .collect(),
        });
    }

    fn set_dns_adapters(&mut self, adapters: Vec<net_dns::DnsAdapter>) {
        self.current_dns = net_dns::servers_of(&adapters);
        self.dns_adapters = adapters;
    }

    fn refresh_dns(&mut self) {
        if self.loading_dns || READS_OFF {
            return;
        }
        self.loading_dns = true;
        self.spawn_read(ReadKind::Dns, || Msg::Dns {
            adapters: net_dns::dns_adapters().unwrap_or_default(),
            backup: net_dns::has_dns_backup(),
        });
    }

    fn refresh_priorities(&mut self) {
        if self.loading_priorities || READS_OFF {
            return;
        }
        self.loading_priorities = true;
        self.spawn_read(ReadKind::Priorities, || Msg::Priorities(priority::list_checked()));
    }

    /// Open the standard Windows file dialog (on a worker thread) to choose a
    /// game executable. Only the file name is used; nothing is opened or run.
    pub(in crate::ui) fn browse_exe(&mut self) {
        if self.picking_exe {
            return;
        }
        self.picking_exe = true;
        self.spawn_read(ReadKind::ExePicker, || {
            Msg::PickedExe(util::pick_exe().map(|path| {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                // Reads the file's header only; the program is never run.
                let arch = priority::arch::exe_architecture(&path);
                PickedExe { path, name, arch }
            }))
        });
    }

    /// Page entered (`force` false) or its Refresh button pressed (`force` true).
    fn refresh_page(&mut self, page: Page, force: bool) {
        match page {
            Page::Overview => {
                self.refresh_tweaks();
                self.refresh_dns();
                self.readiness_enter();
                self.intel_enter_current(force);
            }
            Page::Recommendations | Page::Profiles => {
                self.refresh_tweaks();
                self.optimize_enter();
            }
            Page::Tweaks => self.refresh_tweaks(),
            Page::Debloat => self.debloat_enter(force),
            Page::Diagnostics => {
                self.refresh_tweaks();
                self.readiness_enter();
                self.intel_enter_current(force);
            }
            Page::Investigate => {
                // The hardware read gives the report its context (power plan limit, video memory).
                self.intel_enter_current(false);
                if force {
                    self.inv.saved = None;
                }
            }
            Page::Monitoring => self.monitoring_enter(),
            Page::Benchmarks => self.bench_enter(),
            Page::Latency => self.refresh_dns(),
            Page::Connection => {}
            Page::Adapters => {
                self.netdiag_enter(force);
                self.intel_enter(force);
            }
            Page::GamingSetup => {
                self.refresh_tweaks();
                self.audit_enter();
                // Which graphics card this is, for the driver settings guide.
                self.intel_enter(false);
            }
            Page::Games => {
                self.refresh_priorities();
                // A preference may have been changed in Windows since.
                self.gpu.owned = None;
            }
            Page::Display => self.display_enter(),
            Page::Resolution => self.resolution_enter(),
            Page::Hardware | Page::Drivers | Page::Windows | Page::BiosGuide => self.intel_enter(force),
            Page::Startup => self.reload_startup(),
            Page::History => self.history_enter(),
            Page::Settings => {}
        }
    }

    /// Read hardware and drivers if nothing was read yet, or again when forced.
    fn intel_enter(&mut self, force: bool) {
        if force || (self.intel.data.is_none() && !self.intel.loading) {
            let ctx = self.ctx.clone();
            self.intel.request(&ctx);
        }
    }

    /// [`Self::intel_enter`] for the pages that show findings: also reads
    /// again after Warden changed something since the last read.
    fn intel_enter_current(&mut self, force: bool) {
        let again = force || (self.intel_stale && self.intel.data.is_some());
        if !self.intel.loading {
            self.intel_stale = false;
        }
        self.intel_enter(again);
    }

    /// Open a sidebar category (navigation into it). Other categories close,
    /// so the sidebar stays short; the chevrons can open several.
    fn expand_group(&mut self, g: Group) {
        let id = g.id().to_string();
        if self.page.group() == Some(g) && self.settings.nav_expanded.contains(&id) {
            return;
        }
        let only = vec![id];
        if self.settings.nav_expanded != only {
            self.settings.nav_expanded = only;
            self.settings_dirty = Some(Instant::now());
        }
    }

    /// Chevron: open or close one category.
    pub(in crate::ui) fn toggle_group(&mut self, g: Group) {
        let id = g.id();
        let list = &mut self.settings.nav_expanded;
        if let Some(i) = list.iter().position(|x| x == id) {
            list.remove(i);
        } else {
            list.push(id.to_string());
        }
        self.settings_dirty = Some(Instant::now());
    }

    pub(in crate::ui) fn group_expanded(&self, g: Group) -> bool {
        self.settings.nav_expanded.iter().any(|x| x == g.id())
    }

    /// Open Optimize > Tweaks on one category, with its filter cleared so the
    /// setting a link points at is listed.
    pub(in crate::ui) fn open_tweaks(&mut self, category: tweaks::Category) {
        self.tweak_category = category;
        self.reset_tweak_filter(category);
        self.go_to(Page::Tweaks);
    }

    /// Called when navigating away from `old` (e.g. pause monitors nobody sees).
    fn page_left(&mut self, old: Page) {
        match old {
            Page::Monitoring => self.monitoring_leave(),
            Page::Benchmarks => self.bench_leave(),
            Page::Connection => self.netdiag_leave(),
            _ => {}
        }
    }

    /// Navigate, running leave/enter hooks. The page's category opens in the sidebar.
    pub(in crate::ui) fn go_to(&mut self, page: Page) {
        if let Some(g) = page.group() {
            self.expand_group(g);
        }
        if self.page == page {
            return;
        }
        let old = self.page;
        self.page_left(old);
        self.ping_page_left(old);
        self.page = page;
        self.page_opened = Some(Instant::now());
        self.ping_page_entered(page);
        self.refresh_page(page, false);
    }

    /// Ask for the explicit opt-in before applying a Performance Experimental tweak.
    pub(in crate::ui) fn confirm_opt_in(&mut self, id: &'static str) {
        self.confirm = Some(Confirm::OptIn(id, false));
    }

    /// Open the shared confirmation modal for a page-defined action.
    pub(in crate::ui) fn confirm_generic(&mut self, c: GenericConfirm) {
        self.confirm = Some(Confirm::Generic(c));
    }

    fn read_finished(&mut self, kind: ReadKind) {
        self.splash.pending.retain(|k| *k != kind);
    }

    fn poll_messages(&mut self) {
        while let Ok(msg) = self.rx.try_recv() {
            match msg {
                Msg::Notice { ok, text } => self.toast(ok, text),
                Msg::ActionDone { ok, text, after } => {
                    self.busy = None;
                    self.changed_something();
                    self.close_after_change(ok);
                    self.pending_tweak = None;
                    if after.quick {
                        self.quick_result = Some((ok, text.clone()));
                    }
                    self.toast(ok, text);
                    if after.tweaks {
                        // Discard any read that overlapped the action and re-read now.
                        self.tweak_gen += 1;
                        self.loading_tweaks = false;
                        self.refresh_tweaks();
                        self.readiness_tweaks_changed();
                    }
                    if after.dns {
                        self.refresh_dns();
                    }
                    if after.games {
                        self.refresh_priorities();
                    }
                    if let Some(then) = after.then {
                        then(self);
                    }
                }
                Msg::Statuses { gen, list } => {
                    self.read_finished(ReadKind::Tweaks);
                    self.loading_tweaks = false;
                    if gen == self.tweak_gen {
                        self.tweak_backups = list.iter().filter(|(_, _, b, _)| *b).map(|(id, ..)| *id).collect();
                        self.tweak_elsewhere = list.iter().filter_map(|(id, _, _, e)| Some((*id, (*e)?))).collect();
                        self.statuses = list.into_iter().map(|(id, s, ..)| (id, s)).collect();
                        self.drift_end_forgets();
                    } else if self.busy.is_none() {
                        // Stale (an action ran meanwhile): read again for current state.
                        self.refresh_tweaks();
                    }
                }
                Msg::Dns { adapters, backup } => {
                    self.loading_dns = false;
                    self.set_dns_adapters(adapters);
                    self.dns_backup = backup;
                    self.read_finished(ReadKind::Dns);
                }
                Msg::Priorities(list) => {
                    self.loading_priorities = false;
                    (self.priorities, self.priorities_error) = match list {
                        Ok(l) => (l, None),
                        Err(e) => (Vec::new(), Some(e)),
                    };
                }
                Msg::TweakVerified(id, status, backup) => {
                    self.statuses.insert(id, status);
                    self.tweak_elsewhere.remove(id);
                    self.drift_end_forgets();
                    if backup {
                        self.tweak_backups.insert(id);
                    } else {
                        self.tweak_backups.remove(id);
                    }
                }
                #[allow(unused_mut)]
                Msg::Drift(mut report) => {
                    #[cfg(feature = "test-instance")]
                    devtools::demo_drift(&mut report);
                    self.drift = Some(report);
                }
                Msg::PickedExe(picked) => {
                    self.picking_exe = false;
                    if picked.is_some() {
                        self.picked_exe = picked;
                    }
                }
                Msg::HistoryExported(r) => self.history_exported(r),
                Msg::ReadFailed(kind) => {
                    match kind {
                        ReadKind::Tweaks => self.loading_tweaks = false,
                        ReadKind::Dns => self.loading_dns = false,
                        ReadKind::Priorities => self.loading_priorities = false,
                        ReadKind::ExePicker => self.picking_exe = false,
                        ReadKind::Drift => {}
                        ReadKind::HistoryExport => self.history_exported(None),
                    }
                    self.read_finished(kind);
                    self.toast(false, format!("Could not read the {}", kind.label()));
                }
            }
        }
    }

    /// A change finished: what the pages read before it may be out of date.
    /// They read again the next time they are opened (now, if one is open).
    fn changed_something(&mut self) {
        self.intel_stale = true;
        self.debloat.stale = true;
        self.gpu.owned = None;
        if self.page == Page::Diagnostics {
            self.intel_enter_current(false);
        }
    }

    /// Started with "Run as administrator", Warden would open the browser with
    /// administrator rights too: a clicked link is copied instead.
    fn keep_links_unelevated(&mut self, ctx: &egui::Context) {
        if crate::util::is_admin() && links_to_copies(ctx) {
            self.toast(
                true,
                "Link copied. Warden is running as administrator, so it doesn't open your browser with those rights: \
                 paste the link there yourself.",
            );
        }
    }

    fn toast(&mut self, ok: bool, text: impl Into<String>) {
        self.toasts.push(Toast { ok, text: text.into(), born: Instant::now() });
        if self.toasts.len() > 5 {
            self.toasts.remove(0);
        }
    }

    fn status_of(&self, id: &str) -> Status {
        self.statuses.get(id).copied().unwrap_or(Status::Unknown)
    }

    fn tweak_name(&self, id: &str) -> &'static str {
        tweaks::display_name(id).unwrap_or("Unknown tweak")
    }

    fn bench_view(&self) -> BenchView {
        let guard = match self.bench.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        BenchView {
            done: guard.done,
            total: guard.total,
            running: guard.running,
            finished: guard.finished,
            error: guard.error.clone(),
            results: guard.results.clone(),
            phase: guard.phase,
            cancelling: guard.cancel_requested && guard.running,
            cancelled: guard.cancelled,
            note: guard.note.clone(),
        }
    }

    fn dns_label(&self) -> String {
        if self.current_dns.is_empty() {
            return if self.loading_dns { "Reading…".into() } else { "Unknown".into() };
        }
        let first = &self.current_dns[0];
        match self.resolver_names.get(&first.to_ascii_lowercase()) {
            Some(name) => name.clone(),
            None => first.clone(),
        }
    }

    // -----------------------------------------------------------------------
    // Actions
    // -----------------------------------------------------------------------

    /// Apply (`apply` = true) or revert a tweak, then re-read its real state.
    /// Success is only reported once Windows confirms the expected state; the
    /// verified status is pushed to the UI before the action completes, so a
    /// switch never shows a state that was not confirmed.
    pub(in crate::ui) fn run_tweak(&mut self, id: &'static str, apply: bool) {
        if self.busy.is_some() {
            return;
        }
        let name = self.tweak_name(id);
        let label = if apply { format!("Applying {name}") } else { format!("Reverting {name}") };
        let tx = self.tx.clone();
        self.pending_tweak = Some((id, apply));
        self.spawn_action(&label, After { tweaks: true, ..Default::default() }, move || {
            // Reverting a game_dvr_off change from Warden 0.7 or earlier.
            let earlier_dvr = !apply && id == "game_dvr_off" && tweaks::has_earlier_game_dvr_backup();
            // Asked before the revert, which clears the record.
            let power = !apply && crate::corrections::is_power_value(id);
            let plan_gone =
                power && tweaks::recorded_status(id, tweaks::status(id)).1 == Some(tweaks::Elsewhere::PlanGone);
            let change = if apply { crate::elevated::apply_tweak } else { crate::elevated::revert_tweak };
            let (r, reboot) = with_restart(|| change(id));
            let now = tweaks::status(id);
            let backed = tweaks::has_backup(id);
            let _ = tx.send(Msg::TweakVerified(id, now, backed));
            if plan_gone && r.is_ok() && !backed {
                return (
                    true,
                    format!(
                        "{name}: the power plan it was changed in no longer exists, so there was nothing to put back."
                    ),
                );
            }
            if earlier_dvr {
                if let Some(done) = earlier_dvr_revert_message(name, &r, now, backed) {
                    return done;
                }
            }
            // Game Mode reverted to originals that mean On (nothing stored is
            // Windows' default): the switch stays on, and that is correct.
            if !apply && id == "game_mode" {
                if let Some(done) = game_mode_default_revert_message(name, &r, now, backed) {
                    return done;
                }
            }
            // Adapter settings whose restored adapters can't be read back, or
            // where another adapter has the same value by itself.
            if tweaks::is_adapter_setting(id) {
                if let Some(done) = adapter_revert_message(id, name, apply, &r, now, backed) {
                    return done;
                }
            }
            if power {
                if let Some(done) = other_plan_revert_message(name, &r, now, backed) {
                    return done;
                }
            }
            // Undone on a PC that doesn't have the setting (an earlier Warden
            // offered it there): nothing is left to undo.
            let now = if !apply && !backed && now == Status::Unsupported { Status::NotApplied } else { now };
            verify_message(name, apply, reboot, r, now)
        });
    }

    /// Revert a retired tweak from its original backup. Success is judged by
    /// the revert result and the backup being gone; there is no "applied"
    /// state to verify for a tweak that can no longer be applied.
    pub(in crate::ui) fn revert_retired(&mut self, id: &'static str) {
        if self.busy.is_some() {
            return;
        }
        let Some(rt) = tweaks::retired().into_iter().find(|t| t.id == id) else { return };
        let name = rt.name;
        let tx = self.tx.clone();
        self.spawn_action(&format!("Reverting {name}"), After { tweaks: true, ..Default::default() }, move || {
            let (r, reboot) = with_restart(|| crate::elevated::revert_tweak(id));
            let backed = tweaks::has_backup(id);
            let _ = tx.send(Msg::TweakVerified(id, tweaks::status(id), backed));
            match r {
                Ok(()) if !backed => {
                    let suffix = if reboot { " Restart Windows for it to take full effect." } else { "" };
                    (true, format!("Restored the values you had before Warden: {name}.{suffix}"))
                }
                Ok(()) => (false, format!("{name}: some values are still waiting to be restored")),
                Err(e) => (false, format!("{name}: {e}")),
            }
        });
    }

    /// Can Warden revert this tweak? (False when it was already set before Warden.)
    /// Pick up the background hardware / driver read; notify (opt-in, once per
    /// finding, see drivers::take_new_findings) about important new findings.
    fn poll_intel(&mut self) {
        let fresh = self.intel.poll();
        if let Some(note) = self.intel.take_timeout_note() {
            self.toast(false, note);
        }
        if !self.settings.driver_notifications || fresh.is_empty() {
            return;
        }
        for a in fresh.iter().take(3) {
            self.toast(false, format!("Driver health: {} ({})", a.device, a.status.label()));
        }
        if fresh.len() > 3 {
            self.toast(false, format!("…and {} more driver findings (System > Driver health).", fresh.len() - 3));
        }
    }

    /// Recommendations for the whole catalogue from the current state.
    pub(in crate::ui) fn recommendations(&self) -> Vec<crate::recommend::Recommendation> {
        let input = crate::recommend::RecInput {
            facts: self.intel.facts(),
            statuses: &self.statuses,
            warden_owned: &self.tweak_backups,
            elsewhere: &self.tweak_elsewhere,
        };
        crate::recommend::recommend_all(&self.tweaks, &input)
    }

    pub(in crate::ui) fn tweak_has_backup(&self, id: &str) -> bool {
        self.tweak_backups.contains(id)
    }

    /// A correction is listed only while there's something to correct (its
    /// finding's problem is present) or something to undo (Warden applied it).
    pub(in crate::ui) fn tweak_listed(&self, id: &str) -> bool {
        !crate::corrections::is_correction(id)
            || matches!(self.status_of(id), Status::NotApplied | Status::Partial)
            || self.tweak_has_backup(id)
    }

    /// Tweak whose switch is mid-change, with its target state.
    pub(in crate::ui) fn pending_tweak(&self) -> Option<(&'static str, bool)> {
        self.pending_tweak
    }

    fn execute_confirm(&mut self, c: Confirm) {
        match c {
            Confirm::RevertAll => {
                self.spawn_action(
                    "Reverting everything",
                    After {
                        tweaks: true,
                        dns: true,
                        games: true,
                        // Also undoes the older version's waiting settings:
                        // count them again (this refreshes History too).
                        then: Some(WardenApp::older_after),
                        ..Default::default()
                    },
                    crate::revert::revert_everything,
                );
            }
            Confirm::UseDns { name, .. } => {
                // By preset name: the addresses come from Warden's own list (A2).
                let name_for_dns = name.clone();
                self.spawn_action(
                    &format!("Switching DNS to {name}"),
                    After { dns: true, ..Default::default() },
                    move || match crate::elevated::set_dns_preset(&name_for_dns) {
                        Ok(()) => net_dns::check_switch(&name),
                        Err(e) => (false, format!("Could not set DNS: {e}")),
                    },
                );
            }
            Confirm::OptIn(id, _) => self.run_tweak(id, true),
            Confirm::Generic(g) => {
                self.spawn_action(&g.busy_label, g.after, g.action);
            }
            Confirm::RestoreDns => {
                self.spawn_action("Restoring DNS", After { dns: true, ..Default::default() }, || {
                    match crate::elevated::restore_dns() {
                        Ok(()) => (true, "Original DNS settings restored".into()),
                        Err(e) => (false, format!("Could not restore DNS: {e}")),
                    }
                });
            }
        }
    }

    /// Start the DNS benchmark. Only `net_dns::start_benchmark` marks the run as
    /// running: marking it here first made it refuse to start (v0.4's
    /// "Testing… 0/0" that never moved).
    fn start_benchmark(&mut self) {
        let ctx = self.ctx.clone();
        net_dns::start_benchmark(self.bench.clone(), move || ctx.request_repaint());
    }

    fn cancel_benchmark(&mut self) {
        net_dns::cancel_benchmark(&self.bench);
    }

    fn set_ping_target(&mut self, host: &str) {
        let host = host.trim();
        if host.is_empty() {
            self.toast(false, "Enter a hostname or IP address");
            return;
        }
        self.ping_input = host.to_string();
        // Choosing a target never starts the ping: it stays off until the user
        // presses Start (as the page and the FAQ say). A running ping switches
        // to the new target.
        if self.ping.target() != host {
            self.ping.set_target(host);
        }
    }

    /// Keep the user's live ping choice between launches.
    pub(in crate::ui) fn remember_live_ping(&mut self, on: bool) {
        if self.settings.live_ping != on {
            self.settings.live_ping = on;
            self.settings_dirty = Some(Instant::now());
        }
    }

    fn add_game(&mut self) {
        let Some(picked) = self.picked_exe.clone() else {
            self.toast(false, "Browse to the game's .exe first");
            return;
        };
        if let Some(why) = picked_problem(&picked) {
            self.toast(false, why);
            return;
        }
        let exe = picked.name.clone();
        let path = picked.path.clone();
        let Some(prio) = self.prio_input else {
            self.toast(false, "Choose Above normal or High first");
            return;
        };
        let mut lines = vec![
            format!(
                "Windows applies {} CPU priority to {exe} when it launches, starting with its next launch.",
                prio.label()
            ),
            format!(
                r"Writes CpuPriorityClass = {} under HKLM\…\Image File Execution Options\{exe}\PerfOptions.",
                prio.value()
            ),
            "Microsoft doesn't officially document this value. Normal is the default (no entry).".into(),
            format!("Windows matches by file name, so this applies to any program named {exe}."),
            "Any benefit depends on the game and what else is running. It may make no difference.".into(),
            crate::priority::ANTI_CHEAT_NOTE.into(),
        ];
        if prio == GamePriority::High {
            lines.push(
                "High can starve other programs (voice chat, streaming or recording software, audio) when the game \
                 uses every core, and doesn't guarantee better FPS, frame times or input latency."
                    .into(),
            );
        }
        self.confirm_generic(GenericConfirm {
            title: format!("Set CPU priority for {exe}? (Experimental)"),
            lines,
            note: Some("Undo any time with Remove on this page, from History, or with Revert everything.".into()),
            confirm_label: format!("Set {}", prio.label()),
            danger: prio == GamePriority::High,
            busy_label: format!("Setting priority for {exe}"),
            after: After { games: true, ..Default::default() },
            action: Box::new(move || match crate::elevated::set_game_priority_for_file(&path, prio) {
                Ok(()) => (true, format!("{exe} will start with {} priority", prio.label())),
                Err(e) => (false, e),
            }),
        });
        self.picked_exe = None;
        self.prio_input = None;
    }

    fn remove_game(&mut self, exe: String) {
        self.spawn_action(&format!("Removing {exe}"), After { games: true, ..Default::default() }, move || {
            match crate::elevated::remove_game_priority(&exe) {
                Ok(()) => (true, format!("Removed the priority entry for {exe}")),
                Err(e) => (false, e),
            }
        });
    }

    /// Drop Warden's record only; the registry is left as it is (apart from
    /// deleting keys Warden created that are now completely empty).
    fn forget_game(&mut self, exe: String, cleanup: bool) {
        let mut lines = vec![
            format!("Warden stops tracking {exe}."),
            "The registry value stays as it is now. Warden won't change or remove it later.".into(),
        ];
        if cleanup {
            lines.push("Registry keys Warden created for it are deleted only if they are completely empty.".into());
        }
        self.confirm_generic(GenericConfirm {
            title: format!("Forget {exe}?"),
            lines,
            note: None,
            confirm_label: "Forget".into(),
            danger: false,
            busy_label: format!("Forgetting {exe}"),
            after: After { games: true, ..Default::default() },
            action: Box::new(move || match crate::elevated::forget_game_priority(&exe, cleanup) {
                Ok(()) => (true, format!("Warden no longer tracks {exe}")),
                Err(e) => (false, e),
            }),
        });
    }

    // -----------------------------------------------------------------------
    // Splash lifecycle
    // -----------------------------------------------------------------------

    /// Dismiss the splash once every initial read reported, or at the hard cap.
    fn update_splash(&mut self) {
        if self.splash.dismissed {
            return;
        }
        let timed_out = self.splash.started.elapsed().as_secs_f32() >= SPLASH_MAX_SECS;
        if self.splash.pending.is_empty() || timed_out {
            self.splash.dismissed = true;
            if timed_out && !self.splash.pending.is_empty() {
                let what: Vec<&str> = self.splash.pending.iter().map(|k| k.label()).collect();
                self.toast(false, format!("Still reading {}. Results appear when ready.", what.join(" and ")));
            }
        } else {
            // Wake up for the hard cap even if nothing else repaints.
            let left = SPLASH_MAX_SECS - self.splash.started.elapsed().as_secs_f32();
            self.ctx.request_repaint_after(Duration::from_secs_f32(left.max(0.01)));
        }
    }

    // -----------------------------------------------------------------------
    // Overlays
    // -----------------------------------------------------------------------

    fn confirm_modal(&mut self, ctx: &egui::Context) {
        let Some(confirm) = &self.confirm else { return };
        let t = self.theme;
        let busy = self.busy.is_some();
        let mut accepted = false;
        let mut cancelled = false;
        let mut ack = matches!(confirm, Confirm::OptIn(_, true));
        let tweak_list = &self.tweaks;

        let (title, confirm_label, danger): (&str, &str, bool) = match confirm {
            Confirm::RevertAll => ("Revert everything", "Revert everything", true),
            Confirm::UseDns { .. } => ("Change DNS server", "Use this DNS", false),
            Confirm::RestoreDns => ("Restore original DNS", "Restore", false),
            Confirm::OptIn(..) => ("Turn on a Performance Experimental setting", "Turn on", false),
            Confirm::Generic(g) => (g.title.as_str(), g.confirm_label.as_str(), g.danger),
        };

        let modal = egui::Modal::new(egui::Id::new("confirm_modal"))
            .backdrop_color(t.backdrop())
            .frame(
                t.dialog_frame(20),
            )
            .show(ctx, |ui| {
                ui.set_width(440.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.horizontal(|ui| {
                    if danger {
                        widgets::alert_glyph(ui, &t, t.danger);
                    }
                    ui.label(RichText::new(title).font(theme::semibold(theme::tokens::DIALOG_TITLE)).color(t.text));
                });
                // A long list scrolls, so the buttons below stay on screen.
                let body = (ctx.screen_rect().height() - 190.0).max(120.0);
                egui::ScrollArea::vertical().max_height(body).auto_shrink([false, true]).show(ui, |ui| match confirm {
                    Confirm::RevertAll => {
                        widgets::muted(ui, &t, "This will:");
                        for line in [
                            "Restore every setting and service Warden changed to its original value",
                            "Restore your original DNS servers (if Warden changed them)",
                            "Remove per-game CPU priority entries that still hold Warden's value (others are listed, not changed)",
                            "Re-enable startup apps Warden disabled",
                            "Undo settings an older version of Warden changed, if they are still as it set them",
                        ] {
                            widgets::bullet(ui, &t, line, t.text_muted);
                        }
                        widgets::muted(ui, &t, "Display modes you kept stay: change them on Gaming & Display > Resolution.");
                        widgets::muted(ui, &t, crate::elevated::ASKS_ONCE);
                    }
                    Confirm::UseDns { name, v4, v6 } => {
                        let on = net_dns::names(self.dns_adapters.iter().filter(|a| !a.tunnel));
                        let on = if on.is_empty() { on } else { format!(" on {on}") };
                        widgets::muted(ui, &t, format!("Set DNS{on} to {name}:"));
                        ui.label(RichText::new(format!("IPv4: {}", v4.join(", "))).color(t.text));
                        if !v6.is_empty() {
                            ui.label(RichText::new(format!("IPv6: {}", v6.join(", "))).color(t.text));
                        }
                        if let Some(b) = crate::net_dns::blocks(name) {
                            widgets::muted(ui, &t, format!("This server blocks {b}. Sites it blocks won't load."));
                        }
                        if let Some(note) = net_dns::replaced_note(&self.dns_adapters) {
                            widgets::muted(ui, &t, note);
                        }
                        if let Some(note) = net_dns::tunnel_note(&self.dns_adapters) {
                            widgets::muted(ui, &t, note);
                        }
                        widgets::note(
                            ui,
                            &t,
                            "Your current settings are backed up first. “Restore original DNS” undoes it. The DNS cache is flushed afterwards. DNS over HTTPS is set per server: if you turned it on in Windows Settings, check it there afterwards.",
                        );
                    }
                    Confirm::RestoreDns => {
                        widgets::muted(
                            ui,
                            &t,
                            "Adapters go back exactly to the DNS settings saved before Warden changed them. One that was on automatic goes back to automatic, with any DNS you set for a single network in Windows Settings.",
                        );
                    }
                    Confirm::OptIn(id, _) => {
                        if let Some(tw) = tweak_list.iter().find(|tw| tw.id == *id) {
                            opt_in_body(ui, &t, tw, &mut ack);
                        }
                    }
                    Confirm::Generic(g) => {
                        for line in &g.lines {
                            widgets::bullet(ui, &t, line, t.text_muted);
                        }
                        if let Some(note) = &g.note {
                            widgets::note(ui, &t, note);
                        }
                    }
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    let btn = if danger { danger_button(&t, confirm_label) } else { primary_button(&t, confirm_label) };
                    let allowed = !matches!(confirm, Confirm::OptIn(..)) || ack;
                    if ui.add_enabled(!busy && allowed, btn).clicked() {
                        accepted = true;
                    }
                    if ui.add(secondary_button(&t, "Cancel")).clicked() {
                        cancelled = true;
                    }
                });
            });

        if let Some(Confirm::OptIn(_, a)) = &mut self.confirm {
            *a = ack;
        }
        if modal.should_close() {
            cancelled = true;
        }
        if accepted {
            if let Some(c) = self.confirm.take() {
                self.execute_confirm(c);
            }
        } else if cancelled {
            self.confirm = None;
        }
    }

    /// The clean migration's result (changes made by an older version of
    /// Warden), once. Plain lists: undone, left (with why), needs the user.
    fn older_notice_modal(&mut self, ctx: &egui::Context) {
        let Some(n) = &self.older_notice else { return };
        let t = self.theme;
        let mut close = false;
        let mut review = false;
        let modal = egui::Modal::new(egui::Id::new("older_notice_modal"))
            .backdrop_color(t.backdrop())
            .frame(t.dialog_frame(22))
            .show(ctx, |ui| {
                ui.set_width(500.0);
                ui.spacing_mut().item_spacing.y = 8.0;
                ui.label(
                    RichText::new("Changes from an older version of Warden")
                        .font(theme::semibold(theme::tokens::DIALOG_TITLE))
                        .color(t.text),
                );
                widgets::muted(ui, &t, n.intro());
                // One group per outcome: a count badge in the overline, the
                // items on a raised surface.
                egui::ScrollArea::vertical().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (title, lines, tone) in [
                        ("Undone", &n.undone, widgets::Tone::Success),
                        ("Left as they are", &n.left, widgets::Tone::Neutral),
                        ("Needs your attention", &n.needs_you, widgets::Tone::Warning),
                        ("Waiting for your choice", &n.waiting, widgets::Tone::Info),
                    ] {
                        if lines.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            ui.label(widgets::overline_text(&t, title));
                            widgets::status_badge(ui, &t, &lines.len().to_string(), tone);
                        });
                        let dot = match tone {
                            widgets::Tone::Neutral => t.text_muted,
                            tn => widgets::tone_color(&t, tn),
                        };
                        widgets::group(ui, &t, |ui| {
                            ui.add_space(4.0);
                            for (i, line) in lines.iter().enumerate() {
                                if i > 0 {
                                    widgets::group_rule(ui, &t);
                                }
                                widgets::bullet_text(ui, RichText::new(line).color(t.text), dot);
                            }
                            ui.add_space(4.0);
                        });
                    }
                });
                if n.retry {
                    widgets::callout(
                        ui,
                        &t,
                        widgets::Tone::Info,
                        None,
                        "Warden keeps the older records for what isn't done yet.",
                    );
                }
                if !n.waiting.is_empty() {
                    widgets::note(
                        ui,
                        &t,
                        "You can also choose later: History > Restore older settings. Warden won't ask again at start.",
                    );
                }
                ui.add_space(6.0);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // One primary action: Review when something waits for
                    // a choice, otherwise OK.
                    let waiting = !n.waiting.is_empty();
                    if waiting && ui.add(primary_button(&t, "Review").min_size(vec2(88.0, 0.0))).clicked() {
                        review = true;
                    }
                    let ok = if waiting { secondary_button(&t, "OK") } else { primary_button(&t, "OK") };
                    if ui.add(ok.min_size(vec2(88.0, 0.0))).clicked() {
                        close = true;
                    }
                });
            });
        if review {
            self.older_open();
        }
        if close || review || modal.should_close() {
            self.older_notice = None;
        }
    }

    fn toasts(&mut self, ctx: &egui::Context) {
        // Minimised or in the tray: messages wait until they can be seen.
        if !self.window_visible() {
            return;
        }
        self.toasts.retain(|t| t.left() > 0.0);
        if self.toasts.is_empty() {
            return;
        }
        let motion = switch::animations_enabled();
        let t = self.theme;
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(Align2::RIGHT_BOTTOM, vec2(-18.0, -18.0))
            .order(egui::Order::Tooltip)
            .interactable(false)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                for toast in &self.toasts {
                    let color = if toast.ok { t.success } else { t.danger };
                    let opacity = if motion { (toast.left() / 0.4).clamp(0.0, 1.0) } else { 1.0 };
                    let shown = Frame::new()
                        .fill(t.floating_glass())
                        .stroke(Stroke::new(1.0_f32, t.border))
                        .corner_radius(theme::tokens::R_PANEL)
                        .inner_margin(Margin { left: 14, right: 14, top: 9, bottom: 9 })
                        .shadow(t.shadow(4, 16))
                        .multiply_with_opacity(opacity)
                        .show(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                // Shape as well as colour: a tick for done, "!" for a problem.
                                if toast.ok {
                                    widgets::ok_glyph(ui, &t, color.gamma_multiply(opacity));
                                } else {
                                    widgets::alert_glyph(ui, &t, color.gamma_multiply(opacity));
                                }
                                ui.label(RichText::new(&toast.text).color(t.text.gamma_multiply(opacity)));
                            });
                        });
                    let r = shown.response.rect;
                    let edge = egui::Rect::from_min_size(r.left_top() + vec2(0.0, 6.0), vec2(2.5, r.height() - 12.0));
                    ui.painter().rect_filled(edge, 1, color.gamma_multiply(opacity));
                }
            });
        let soonest = self.toasts.iter().map(Toast::left).fold(TOAST_MAX_SECS, f32::min);
        // Repaint frequently while fading, otherwise wake at expiry.
        // Without motion there is no fade: wake only when the next one expires.
        let wait = if !motion {
            soonest.max(0.03)
        } else if soonest < 0.5 {
            0.03
        } else {
            (soonest - 0.4).max(0.03)
        };
        ctx.request_repaint_after(Duration::from_secs_f32(wait));
    }
}

impl eframe::App for WardenApp {
    #[cfg(feature = "test-instance")]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, raw_input: &mut egui::RawInput) {
        self.dev.raw_input(raw_input);
    }

    fn update(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
        self.lifecycle_frame(ctx, frame);
        self.poll_messages();
        self.poll_intel();
        // Saved as soon as it ends, whichever page is open.
        self.investigation_poll();
        self.gpu_pref_poll();
        self.sync_tray_exit();
        if self.life.hidden {
            // Hidden to the tray (cloaked): draw nothing and schedule no
            // repaint, so page timers (netdiag, bench, readiness) don't keep
            // rendering an invisible window. The tray, restore and worker
            // messages are handled above; a restore requests a repaint.
            self.flush_settings(false);
            return;
        }
        // Composition: is Windows' backdrop showing, are popups frosted? Re-apply
        // the style only when that changes.
        let see_through = self.backdrop.sync(ctx, frame, self.life.hwnd, self.theme.glass, !self.theme.is_light);
        let frosted = self.theme.glass && glass::frost_available();
        if see_through != self.theme.see_through || frosted != self.theme.frosted {
            self.theme.see_through = see_through;
            self.theme.frosted = frosted;
            theme::apply(&self.theme, ctx);
        }
        self.update_splash();

        // Resize hit-testing first so a press on the border never starts a title-bar drag.
        let resize_zone = chrome::resize_hit_test(ctx);
        chrome::backdrop(&self.theme, ctx);
        chrome::title_bar(self, ctx, resize_zone.is_some());

        // 0 while the splash shows, animates to 1 once it is dismissed.
        let reveal = ctx.animate_value_with_time(
            egui::Id::new("splash_reveal"),
            if self.splash.dismissed { 1.0 } else { 0.0 },
            if switch::animations_enabled() { SPLASH_FADE_SECS } else { 0.0 },
        );

        if !self.splash.dismissed {
            splash::show(self, ctx);
        } else {
            self.onboarding.begin_frame();
            chrome::sidebar(self, ctx);
            pages::central(self, ctx);
            self.confirm_modal(ctx);
            self.resolution_modal(ctx);
            if self.confirm.is_none() {
                self.older_notice_modal(ctx);
                if self.older_notice.is_none() {
                    self.older_modal(ctx);
                }
            }
            if reveal >= 1.0 {
                self.maybe_show_welcome();
            }
            self.onboarding_ui(ctx);
            if reveal < 1.0 {
                splash::overlay(self, ctx, 1.0 - reveal);
            }
        }
        self.keep_links_unelevated(ctx);
        self.toasts(ctx);
        self.sync_tray_exit();
        #[cfg(feature = "test-instance")]
        self.devtools_frame(ctx, self.splash.dismissed && reveal >= 1.0);
        // After every popup has been shown: blur what lies under them.
        self.frost.paint(ctx, self.theme.frosted);

        // Last, so the resize cursor wins over any widget cursor.
        chrome::apply_resize(ctx, resize_zone);
        self.flush_settings(false);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        if self.theme.see_through {
            // Fully clear: the base layer is painted translucent over the backdrop.
            return [0.0; 4];
        }
        self.theme.base().to_normalized_gamma_f32()
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        lifecycle::unmark_instance_window();
        // The last save failed or is still running: once more, now or never.
        if self.settings_saves.unsaved() {
            self.settings_dirty.get_or_insert_with(Instant::now);
        }
        self.flush_settings(true);
    }
}

/// Which settings save was the last one started, and the last one that reached
/// the file. A failed save isn't retried until the next change or exit.
#[derive(Default)]
struct SettingsSaves {
    started: u64,
    done: Arc<AtomicU64>,
}

impl SettingsSaves {
    /// A save starts; call the result once it is in the file.
    fn start(&mut self) -> impl FnOnce() + Send + 'static {
        self.started += 1;
        let (n, done) = (self.started, Arc::clone(&self.done));
        move || {
            done.fetch_max(n, Ordering::SeqCst);
        }
    }
    fn unsaved(&self) -> bool {
        self.done.load(Ordering::SeqCst) < self.started
    }
}

impl Drop for WardenApp {
    fn drop(&mut self) {
        self.ping.stop();
        // Page-owned workers (resource monitor, traceroute, bufferbloat load).
        self.system_shutdown();
        self.netdiag_shutdown();
        self.bench_shutdown();
        self.investigation_shutdown();
        // A display mode nobody confirmed goes back (waits a moment at most).
        self.resolution_shutdown(Duration::from_secs(3));
        // A running storage speed test stops and removes its folder (waits a moment at most).
        crate::probe::diskbench::stop_for_exit(std::time::Duration::from_millis(1500));
    }
}

// ---------------------------------------------------------------------------
// Formatting helpers
// ---------------------------------------------------------------------------

/// Turns this frame's requests to open a link into copying it. Were there any?
fn links_to_copies(ctx: &egui::Context) -> bool {
    let mut any = false;
    ctx.output_mut(|o| {
        for c in &mut o.commands {
            if let egui::OutputCommand::OpenUrl(u) = c {
                *c = egui::OutputCommand::CopyText(std::mem::take(&mut u.url));
                any = true;
            }
        }
    });
    any
}

/// The theme the settings ask for: theme, accent, Performance Mode, then glass
/// (which Performance Mode overrides).
fn build_theme(s: &Settings) -> Theme {
    Theme::build(s.theme_id(), s.accent_color()).with_lite(s.performance_mode).with_glass(s.glass)
}

fn fmt_ms(v: Option<f64>) -> String {
    match v {
        Some(ms) => format!("{ms:.1} ms"),
        None => "n/a".into(),
    }
}

/// Why the chosen executable can't get a priority entry, if it can't.
pub(in crate::ui) fn picked_problem(p: &PickedExe) -> Option<String> {
    if let Some(why) = priority::arch::host_problem() {
        return Some(why);
    }
    if let Some(r) = priority::blocked_reason(&p.name) {
        return Some(r);
    }
    if !priority::ownership::valid_exe_name(&p.name) {
        return Some(format!("{} can't be used: the name must be a plain .exe file name in English letters", p.name));
    }
    match &p.arch {
        Err(e) => Some(format!("{}: {e}", p.name)),
        Ok(a) if !a.supported() => Some(format!(
            "{} is a {} program. Warden only manages CPU priority for 64-bit (x64) programs, the only kind it has \
             verified.",
            p.name,
            a.label()
        )),
        Ok(_) => None,
    }
}
/// Result of reverting a game_dvr_off change made by Warden 0.7 or earlier,
/// which turned Game Bar capture off entirely. The revert puts those values
/// back; the switch then follows background recording only, which is off by
/// default, so it reads as applied. That is the expected outcome, not a
/// failed revert. None: judge it like any other revert.
fn earlier_dvr_revert_message(
    name: &str,
    result: &Result<(), String>,
    now: Status,
    backed: bool,
) -> Option<(bool, String)> {
    (result.is_ok() && !backed && now == Status::Applied).then(|| {
        (
            true,
            format!(
                "Reverted and verified: {name}. Game Bar capture is back as it was before an older version of \
                 Warden turned it off. Background recording is off (the Windows default), so the switch still \
                 shows \"Recording off\"."
            ),
        )
    })
}

/// Result of reverting Game Mode when the original values leave it on (for
/// example nothing stored, which Windows treats as on). The switch then still
/// reads as on: the expected outcome, not a failed revert. None: judge it like
/// any other revert.
fn game_mode_default_revert_message(
    name: &str,
    result: &Result<(), String>,
    now: Status,
    backed: bool,
) -> Option<(bool, String)> {
    (result.is_ok() && !backed && now == Status::Applied).then(|| {
        (
            true,
            format!(
                "Reverted and verified: {name}. Your original values are back, and they leave Game Mode on \
                 (the Windows default), so the switch still shows \"Game Mode on\"."
            ),
        )
    })
}

/// Result of undoing a power setting that was changed in another power plan
/// than the one in use: it is put back there, while the reading (of the plan
/// in use) stays as it was. None: judge it like any other revert.
fn other_plan_revert_message(
    name: &str,
    result: &Result<(), String>,
    now: Status,
    backed: bool,
) -> Option<(bool, String)> {
    (result.is_ok() && !backed && now == Status::Applied).then(|| {
        (
            true,
            format!(
                "Reverted: {name}. Your original value is back in the power plan it was changed in. The plan in use \
                 now has its own value, which stays as it is."
            ),
        )
    })
}

/// Result message for a tweak change, judged against the state Windows reports
/// afterwards (`now`). A change only counts as successful when verified.
/// A revert that succeeded and left no backup, where the setting now reads as
/// Unknown or Unsupported: for the adapter settings that means no adapter is
/// connected to read back, not a failure. Every changed adapter was restored
/// from the backup regardless of its link state.
fn adapter_revert_message(
    id: &str,
    name: &str,
    apply: bool,
    result: &Result<(), String>,
    now: Status,
    backed: bool,
) -> Option<(bool, String)> {
    let keyword = tweaks::is_driver_keyword(id);
    let expected = matches!(now, Status::Unknown | Status::Unsupported) || (keyword && now == Status::Applied);
    if apply || backed || result.is_err() || !expected {
        return None;
    }
    let restart = if keyword { " Takes full effect after a restart." } else { "" };
    let other = if now == Status::Applied { " Another adapter still has this setting by itself." } else { "" };
    Some((
        true,
        format!("Reverted: {name}. The original values were restored on every adapter Warden changed.{other}{restart}"),
    ))
}

/// Run a change. Also: does it wait for a restart? (Not when it cancels out an
/// earlier one in the same Windows session, as the row's badge shows.)
fn with_restart<T>(change: impl FnOnce() -> T) -> (T, bool) {
    let (r, waiting) = crate::restart_pending::collect(change);
    (r, !waiting.is_empty())
}

fn verify_message(name: &str, apply: bool, reboot: bool, result: Result<(), String>, now: Status) -> (bool, String) {
    // A revert restores the original values. Some originals can equal a target
    // value (e.g. Windows' own MMCSS default), which reads back as Partial, so
    // a revert is verified when the setting is no longer reported as applied.
    // HAGS with no value left reads as WindowsDefault, which is also restored.
    let verified = if apply {
        now == Status::Applied
    } else {
        matches!(now, Status::NotApplied | Status::Partial | Status::WindowsDefault)
    };
    match result {
        // The error itself says what was or wasn't changed (e.g. a rollback).
        Err(e) => (false, format!("{name}: {e}")),
        Ok(()) if verified => {
            let verb = if apply { "Applied" } else { "Reverted" };
            let suffix = if reboot { ". Takes full effect after a restart." } else { "" };
            (true, format!("{verb} and verified: {name}{suffix}"))
        }
        Ok(()) => {
            let seen = match now {
                Status::Applied => "applied",
                Status::NotApplied => "not applied",
                Status::Partial => "partially applied",
                Status::Unknown => "unreadable",
                Status::WindowsDefault => "left to Windows",
                Status::Unsupported => "not supported on this PC",
            };
            (
                false,
                format!(
                    "{name}: Windows reports the setting as {seen} after the change. \
                     Try again, or use Revert everything on Overview to undo it."
                ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_can_be_copied_instead_of_opened() {
        let ctx = egui::Context::default();
        assert!(!links_to_copies(&ctx));
        ctx.open_url(egui::OpenUrl::new_tab("https://example.com/a"));
        assert!(links_to_copies(&ctx));
        let left = ctx.output(|o| o.commands.clone());
        assert!(matches!(&left[..], [egui::OutputCommand::CopyText(t)] if t == "https://example.com/a"));
    }

    /// A restart is named only when the change itself waits for one, not because
    /// the setting usually needs one.
    #[test]
    fn a_change_that_waits_for_nothing_names_no_restart() {
        let (r, reboot) = with_restart(|| Ok(()));
        let (ok, text) = verify_message("HAGS", false, reboot, r, Status::NotApplied);
        assert!(ok && !text.contains("restart"), "{text}");
        let (r, reboot) = with_restart(|| {
            crate::restart_pending::collected("hags");
            Ok(())
        });
        assert!(verify_message("HAGS", true, reboot, r, Status::Applied).1.contains("restart"));
    }

    // Reverting an adapter setting with nothing connected: the backup is gone
    // and the status can't be read, which is success, not a failure.
    #[test]
    fn an_offline_adapter_revert_is_not_reported_as_failed() {
        let ok: Result<(), String> = Ok(());
        let msg = |id: &str, apply: bool, r: &Result<(), String>, now: Status, backed: bool| {
            adapter_revert_message(id, "X", apply, r, now, backed)
        };
        let (good, text) = msg("nagle_off", false, &ok, Status::Unknown, false).unwrap();
        assert!(good && text.starts_with("Reverted") && !text.contains("restart"), "{text}");
        let (good, text) = msg("nic_rss_on", false, &ok, Status::Unsupported, false).unwrap();
        assert!(good && text.contains("after a restart"), "{text}");
        // Another adapter has the setting by itself (a wired one, say).
        let (good, text) = msg("nic_rss_on", false, &ok, Status::Applied, false).unwrap();
        assert!(good && text.contains("Another adapter"), "{text}");
        // Not when the backup is still there, on Apply, on an error, or when readable.
        for id in ["nagle_off", "nic_rss_on"] {
            assert!(msg(id, false, &ok, Status::Unknown, true).is_none());
            assert!(msg(id, true, &ok, Status::Unknown, false).is_none());
            assert!(msg(id, false, &Err("e".into()), Status::Unknown, false).is_none());
        }
        assert!(msg("nagle_off", false, &ok, Status::Applied, false).is_none());
        assert!(tweaks::is_adapter_setting("nagle_off"));
        assert!(!tweaks::is_adapter_setting("game_mode"));
    }

    #[test]
    fn verify_requires_expected_state() {
        assert!(verify_message("X", true, false, Ok(()), Status::Applied).0);
        assert!(verify_message("X", false, false, Ok(()), Status::NotApplied).0);
        // Revert restoring a default that equals one target value reads as Partial.
        assert!(verify_message("X", false, false, Ok(()), Status::Partial).0);
        assert!(!verify_message("X", false, false, Ok(()), Status::Applied).0);
        assert!(!verify_message("X", true, false, Ok(()), Status::NotApplied).0);
        assert!(!verify_message("X", true, false, Ok(()), Status::Partial).0);
        assert!(!verify_message("X", false, false, Ok(()), Status::Unknown).0);
        assert!(!verify_message("X", true, false, Err("denied".into()), Status::Applied).0);
        assert!(verify_message("X", true, true, Ok(()), Status::Applied).1.contains("restart"));
    }

    #[test]
    fn reverting_an_older_game_dvr_change_reads_as_done() {
        let (ok, msg) = earlier_dvr_revert_message("X", &Ok(()), Status::Applied, false).unwrap();
        assert!(ok && msg.starts_with("Reverted and verified: X."), "{msg}");
        assert!(msg.contains("Game Bar capture is back") && !msg.contains("try again"), "{msg}");
        // Anything else is judged like any other revert.
        assert!(earlier_dvr_revert_message("X", &Ok(()), Status::Applied, true).is_none(), "backup left");
        assert!(earlier_dvr_revert_message("X", &Err("denied".into()), Status::Applied, false).is_none());
        assert!(earlier_dvr_revert_message("X", &Ok(()), Status::Unknown, false).is_none());
        assert!(earlier_dvr_revert_message("X", &Ok(()), Status::NotApplied, false).is_none());
    }

    #[test]
    fn reverting_game_mode_to_the_windows_default_reads_as_done() {
        let (ok, msg) = game_mode_default_revert_message("X", &Ok(()), Status::Applied, false).unwrap();
        assert!(ok && msg.starts_with("Reverted and verified: X.") && !msg.contains("try again"), "{msg}");
        assert!(game_mode_default_revert_message("X", &Ok(()), Status::Applied, true).is_none(), "backup left");
        assert!(game_mode_default_revert_message("X", &Err("denied".into()), Status::Applied, false).is_none());
        assert!(game_mode_default_revert_message("X", &Ok(()), Status::NotApplied, false).is_none());
        // A power setting put back in a plan that isn't in use any more.
        let (ok, msg) = other_plan_revert_message("X", &Ok(()), Status::Applied, false).unwrap();
        assert!(ok && msg.contains("in the power plan it was changed in"), "{msg}");
        assert!(other_plan_revert_message("X", &Ok(()), Status::Applied, true).is_none(), "backup left");
        assert!(other_plan_revert_message("X", &Err("denied".into()), Status::Applied, false).is_none());
        assert!(other_plan_revert_message("X", &Ok(()), Status::NotApplied, false).is_none());
    }

    #[test]
    fn picked_exe_checks() {
        use priority::arch::ExeArch;
        let p = |name: &str, arch: Result<ExeArch, String>| PickedExe { path: name.into(), name: name.into(), arch };
        assert!(picked_problem(&p("cs2.exe", Ok(ExeArch::X64))).is_none());
        assert!(picked_problem(&p("old.exe", Ok(ExeArch::X86))).unwrap().contains("32-bit"));
        assert!(picked_problem(&p("arm.exe", Ok(ExeArch::Arm64))).is_some());
        assert!(picked_problem(&p("x.exe", Err("not a Windows program".into()))).is_some());
        assert!(picked_problem(&p("VGC.exe", Ok(ExeArch::X64))).is_some(), "protected");
        assert!(picked_problem(&p("EasyAntiCheat.exe", Ok(ExeArch::X64))).is_some());
        assert!(picked_problem(&p("spiel-ä.exe", Ok(ExeArch::X64))).is_some(), "ASCII only");
    }

    #[test]
    fn shown_version_is_the_cargo_version() {
        // The title bar and Settings show "Warden v{APP_VERSION}"; 0.4.0 shipped
        // showing "v0.3" because this was a hard-coded literal.
        assert_eq!(APP_VERSION, env!("CARGO_PKG_VERSION"));
        assert!(include_str!("mod.rs").contains(r#"APP_VERSION: &str = env!("CARGO_PKG_VERSION");"#));
    }
}
