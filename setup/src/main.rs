//! Warden Setup: a custom setup window drawn with egui, like Warden itself.
//! Inno Setup (embedded, run silently) does the actual installation, asks for
//! administrator rights, upgrades v0.3, creates shortcuts and registers the
//! uninstaller. This process always stays non-elevated.

#![windows_subsystem = "windows"]

mod assets;
/// DLL search-order hardening shared with the app: setup is usually started
/// from Downloads, the classic DLL-planting spot.
#[path = "../../src/dll_hardening.rs"]
mod dll_hardening;
mod install;
/// Warden's own palette and painted surfaces, shared with the app so setup
/// looks like the same product (only part of each is used here).
#[allow(dead_code)]
#[path = "../../src/ui/surface.rs"]
mod surface;
#[allow(dead_code)]
#[path = "../../src/ui/theme.rs"]
mod theme;
/// The shared theme asks the app's switch module whether animations are on; setup
/// has no Motion setting, so it keeps the default animations.
mod switch {
    pub fn animations_enabled() -> bool {
        true
    }
}
mod ui;

use eframe::egui;

/// Warden's version (from ../Cargo.toml via build.rs).
pub const WARDEN_VERSION: &str = env!("WARDEN_VERSION");

/// Design size of the window in points; smaller screens get a smaller window
/// and the content is zoomed to fit (see ui::fit_zoom).
const DESIGN_SIZE: [f32; 2] = [960.0, 640.0];
const MIN_SIZE: [f32; 2] = [640.0, 440.0];

fn main() {
    // First: System32 only for DLLs loaded by name (see dll_hardening).
    let _ = dll_hardening::harden();
    set_dpi_awareness();
    if !claim_single_instance() {
        message_box("Warden Setup is already open.");
        return;
    }
    let decoded = assets::decode_all();

    let work = work_area_points();
    let fit = |want: [f32; 2], frac: f32| match work {
        Some([w, h]) => [want[0].min(w * frac), want[1].min(h * frac)],
        None => want,
    };
    let s = test_scale();
    let size = fit(DESIGN_SIZE.map(|v| v * s), 0.92);
    let min = fit(MIN_SIZE.map(|v| v * s), 0.92);

    let icon =
        egui::IconData { rgba: assets::ICON_RGBA.to_vec(), width: assets::ICON_SIZE[0], height: assets::ICON_SIZE[1] };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Warden Setup")
            .with_app_id("Warden.Setup")
            .with_decorations(false)
            .with_resizable(true)
            .with_inner_size(size)
            .with_min_inner_size(min)
            .with_icon(icon),
        centered: true,
        ..Default::default()
    };
    let result =
        eframe::run_native("Warden Setup", options, Box::new(move |cc| Ok(Box::new(ui::SetupApp::new(cc, decoded)))));
    install::cleanup();
    if let Err(e) = result {
        message_box(&format!("Warden Setup couldn't open its window:\n\n{e}"));
    }
}

/// Debug builds only: WARDEN_SETUP_TEST_SCALE=1.5 makes the window and page
/// behave like 150 % Windows scaling, to check layout and sharpness without
/// changing display settings. Always 1.0 in release builds.
pub fn test_scale() -> f32 {
    #[cfg(debug_assertions)]
    {
        if let Some(s) = std::env::var("WARDEN_SETUP_TEST_SCALE").ok().and_then(|v| v.parse::<f32>().ok()) {
            return s.clamp(0.5, 3.0);
        }
    }
    1.0
}

/// Per-Monitor v2 DPI awareness before any window or size query (winit asks
/// for the same; doing it first makes the work-area maths exact).
fn set_dpi_awareness() {
    use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    // SAFETY: plain call with a predefined context; failure (already set) is harmless.
    unsafe {
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// One setup window at a time. The handle is intentionally kept for the
/// whole process lifetime (Windows releases it at exit).
fn claim_single_instance() -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name = wide("Local\\Warden.SetupWindow");
    // SAFETY: valid NUL-terminated name; null security attributes.
    unsafe {
        let h = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        if h.is_null() {
            return true;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(h);
            return false;
        }
    }
    true
}

pub fn message_box(text: &str) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let (t, c) = (wide(text), wide("Warden Setup"));
    // SAFETY: both strings are NUL-terminated and outlive the call.
    unsafe {
        MessageBoxW(std::ptr::null_mut(), t.as_ptr(), c.as_ptr(), MB_OK | MB_ICONINFORMATION);
    }
}

/// Primary monitor work area in points (we are DPI aware, so SPI_GETWORKAREA
/// is in physical pixels).
fn work_area_points() -> Option<[f32; 2]> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    // SAFETY: SPI_GETWORKAREA writes one RECT to the pointer we pass.
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut r as *mut RECT as *mut _, 0) } != 0;
    // SAFETY: no arguments.
    let dpi = unsafe { GetDpiForSystem() }.max(96) as f32;
    (ok && r.right > r.left && r.bottom > r.top)
        .then(|| [(r.right - r.left) as f32 * 96.0 / dpi, (r.bottom - r.top) as f32 * 96.0 / dpi])
}
