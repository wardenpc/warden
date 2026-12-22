//! The setup window: custom title bar, step sidebar (Install, Options,
//! Complete), Warden's own theme and logos, folder field, two options,
//! and the Install button. Layout is in points at a 960x640 design size;
//! smaller windows zoom the whole page down (no clipping, no stretching).

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::viewport::ResizeDirection;
use eframe::egui::{
    self, epaint::RectShape, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontFamily, FontId, Frame, Id,
    Margin, Pos2, Rangef, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui, ViewportCommand,
};
use eframe::emath::GuiRounding as _;

use std::sync::OnceLock;

use crate::assets::{Images, Textures};
use crate::install::{self, Existing, Job, Options, Outcome, Phase};
use crate::surface;
use crate::theme::{mix, parse_hex, Theme, ThemeId};

// ---------------------------------------------------------------------------
// Look
// ---------------------------------------------------------------------------

/// Setup's colours, taken from Warden's own theme: the one the user picked in
/// Warden if it is installed, otherwise Warden's default. Read once. Same
/// layers as the app: a lit base behind the title bar and sidebar, a content
/// sheet over it, wells for fields.
struct Pal {
    t: Theme,
    /// Base layer (title bar, sidebar).
    base: Color32,
    /// Opaque colour of the content sheet (text contrast is checked on it).
    sheet: Color32,
    text: Color32,
    text_soft: Color32,
    text_muted: Color32,
    /// Hairlines between sections and around the sheet.
    line: Color32,
    /// Window edge and control borders.
    border: Color32,
    field_fill: Color32,
    field_border: Color32,
    accent: Color32,
    on_accent: Color32,
    success: Color32,
    danger: Color32,
    warning: Color32,
}

static PAL: OnceLock<Pal> = OnceLock::new();

fn pal() -> &'static Pal {
    PAL.get_or_init(|| {
        let (id, accent) = saved_theme();
        Pal::from_theme(Theme::build(id, accent))
    })
}

impl Pal {
    fn from_theme(t: Theme) -> Pal {
        Pal {
            base: t.base(),
            sheet: t.sheet_solid(),
            text: t.text,
            text_soft: mix(t.text, t.text_muted, 0.45),
            text_muted: t.text_muted,
            line: t.separator(),
            border: t.border,
            field_fill: t.well(),
            field_border: t.border,
            accent: t.accent,
            on_accent: t.on_accent,
            success: t.success,
            danger: t.danger,
            warning: t.warning,
            t,
        }
    }
}

/// Warden's theme and custom accent from its settings file, read only. Any
/// problem (no Warden yet, unreadable file) means Warden's defaults.
fn saved_theme() -> (ThemeId, Option<Color32>) {
    let file = std::env::var_os("LOCALAPPDATA").map(|d| PathBuf::from(d).join("Warden").join("settings.json"));
    let text = file.and_then(|f| std::fs::read_to_string(f).ok()).unwrap_or_default();
    parse_theme(&text)
}

/// The string value of `"key": "value"` in a small JSON object (setup has no
/// JSON parser; Warden writes these keys as plain strings).
fn json_string<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let at = text.find(&format!("\"{key}\""))?;
    let rest = text[at + key.len() + 2..].trim_start().strip_prefix(':')?.trim_start();
    let rest = rest.strip_prefix('"')?;
    Some(&rest[..rest.find('"')?])
}

fn parse_theme(text: &str) -> (ThemeId, Option<Color32>) {
    let id = json_string(text, "theme").and_then(ThemeId::from_str).unwrap_or_default();
    let accent = json_string(text, "accent").and_then(parse_hex);
    (id, accent)
}

const TITLE_BAR_HEIGHT: f32 = 34.0;
const CAPTION_W: f32 = 46.0;
const SIDEBAR_W: f32 = 196.0;
/// Sidebar step row, as tall as a navigation row in Warden.
const NAV_H: f32 = 30.0;
/// Width of the content column on the sheet.
const COL_W: f32 = 520.0;
/// Footer band (hairline to window bottom) holding the buttons.
const FOOTER_H: f32 = 64.0;
const BUTTON_H: f32 = 32.0;
const LOCKUP_H: f32 = 34.0;
const FIELD_H: f32 = 34.0;
const OPTION_ROW_H: f32 = 32.0;
const RESIZE_EDGE: f32 = 5.0;
const RESIZE_CORNER: f32 = 12.0;
/// Smallest page (points) that fits without zooming out.
const FIT_SIZE: [f32; 2] = [800.0, 600.0];

fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}
fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

/// Segoe UI from Windows (Regular, Semibold), falling back to
/// egui's built-in font if a file is missing.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let dir = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let fallback = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut add = |key: &str, files: &[&str]| -> Option<String> {
        let bytes = files.iter().find_map(|f| std::fs::read(dir.join("Fonts").join(f)).ok())?;
        fonts.font_data.insert(key.to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
        Some(key.to_owned())
    };
    let reg = add("segoe", &["segoeui.ttf"]);
    let sb = add("segoe-sb", &["seguisb.ttf", "segoeuib.ttf"]);
    let family = |first: &[&Option<String>]| -> Vec<String> {
        let mut v: Vec<String> = first.iter().filter_map(|k| (*k).clone()).collect();
        v.extend(fallback.iter().cloned());
        v
    };
    fonts.families.insert(FontFamily::Proportional, family(&[&reg]));
    fonts.families.insert(FontFamily::Name("semibold".into()), family(&[&sb, &reg]));
    ctx.set_fonts(fonts);
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

enum Stage {
    Ready,
    Installing(Job),
    Done { exe: PathBuf, updated: bool, launched: bool, launch_error: Option<String> },
    Failed { message: String, log: Option<PathBuf> },
}

pub struct SetupApp {
    tex: Textures,
    hwnd: isize,
    existing: Option<Existing>,
    path: String,
    path_error: Option<String>,
    desktop: bool,
    launch: bool,
    notice: Option<String>,
    stage: Stage,
    close_note: bool,
    /// Gradient ramps for the shared surfaces (kept alive here).
    _ramps: [egui::TextureHandle; 3],
}

impl SetupApp {
    pub fn new(cc: &eframe::CreationContext<'_>, images: Images) -> Self {
        install_fonts(&cc.egui_ctx);
        cc.egui_ctx.style_mut(|s| {
            s.visuals = if pal().t.is_light { egui::Visuals::light() } else { egui::Visuals::dark() };
            s.visuals.selection.bg_fill = pal().accent.gamma_multiply(0.45);
            s.visuals.selection.stroke = Stroke::new(1.0_f32, pal().text);
            s.visuals.text_cursor.stroke = Stroke::new(1.5_f32, pal().text);
            s.interaction.selectable_labels = false;
        });
        // The page zooms itself to fit (fit_zoom); Ctrl +/- would fight that.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let hwnd = native_window_style(cc);
        let existing = install::existing_install();
        let path = existing.as_ref().map(|e| e.dir.clone()).unwrap_or_else(install::default_dir);
        let desktop = existing.as_ref().map(|e| e.desktop_shortcut).unwrap_or(true);
        let mut app = Self {
            tex: Textures::upload(&cc.egui_ctx, images),
            hwnd,
            existing,
            path: path.display().to_string(),
            path_error: None,
            desktop,
            launch: true,
            notice: None,
            stage: Stage::Ready,
            close_note: false,
            _ramps: surface::init(&cc.egui_ctx),
        };
        if !install::has_payload() {
            app.notice =
                Some("Development build: no installer is embedded (build with installer\\build-setup.ps1).".into());
        }
        app.revalidate();
        #[cfg(debug_assertions)]
        app.preview();
        app
    }

    /// Debug builds only: WARDEN_SETUP_PREVIEW shows a page without running
    /// anything: update | waiting | installing | finishing | blocked-close |
    /// done | done-launch-error | failed | declined | invalid.
    #[cfg(debug_assertions)]
    fn preview(&mut self) {
        let Ok(which) = std::env::var("WARDEN_SETUP_PREVIEW") else { return };
        let exe = PathBuf::from(r"C:\Program Files\Warden\warden.exe");
        let log = Some(std::env::temp_dir().join("preview-install.log"));
        self.notice = None;
        match which.as_str() {
            "update" => {
                self.existing = Some(Existing { dir: exe.parent().unwrap().into(), version: Some("0.3.0".into()), desktop_shortcut: true });
                self.path = r"C:\Program Files\Warden".into();
                self.revalidate();
            }
            "waiting" => self.stage = Stage::Installing(Job::preview(Phase::WaitingForApproval)),
            "installing" => self.stage = Stage::Installing(Job::preview(Phase::Installing)),
            "finishing" => self.stage = Stage::Installing(Job::preview(Phase::Finishing)),
            "blocked-close" => {
                self.stage = Stage::Installing(Job::preview(Phase::Installing));
                self.close_note = true;
            }
            "done" => self.stage = Stage::Done { exe, updated: false, launched: true, launch_error: None },
            "done-launch-error" => {
                self.stage = Stage::Done {
                    exe,
                    updated: true,
                    launched: false,
                    launch_error: Some("Setup is running as administrator, so it won't start Warden (it would start elevated too). Open Warden from the Start menu.".into()),
                }
            }
            "failed" => {
                self.stage = Stage::Failed {
                    message: "The installation stopped with an error. The setup log has the details.\n\nError: Access is denied (example log line).".into(),
                    log,
                }
            }
            "declined" => self.notice = Some("Administrator approval was declined, so nothing was installed.".into()),
            "invalid" => {
                self.path = r"C:\Windows\Warden".into();
                self.revalidate();
            }
            _ => {}
        }
    }

    fn upgrading(&self) -> bool {
        self.existing.is_some()
    }

    fn revalidate(&mut self) {
        self.path_error = if self.upgrading() { None } else { install::validate_dir(&self.path).err() };
    }

    fn installing(&self) -> bool {
        matches!(self.stage, Stage::Installing(_))
    }

    fn start_install(&mut self, ctx: &egui::Context) {
        self.notice = None;
        if !install::has_payload() {
            self.notice = Some("This build has no installer inside. Build it with installer\\build-setup.ps1.".into());
            return;
        }
        if install::other_setup_running() {
            self.notice = Some("Another Warden setup is already running. Finish or close it first.".into());
            return;
        }
        if install::warden_running() {
            self.notice = Some(format!(
                "Warden is open. Close it (also from its tray icon), then click {} again.",
                self.primary_label()
            ));
            return;
        }
        let dir = if self.upgrading() {
            None
        } else {
            match install::validate_dir(&self.path) {
                Ok(p) => {
                    self.path = p.display().to_string();
                    Some(p)
                }
                Err(e) => {
                    self.path_error = Some(e);
                    return;
                }
            }
        };
        let c = ctx.clone();
        let job = Job::start(Options { dir, desktop_shortcut: self.desktop }, Box::new(move || c.request_repaint()));
        self.stage = Stage::Installing(job);
    }

    fn poll(&mut self) {
        let Stage::Installing(job) = &self.stage else { return };
        let Some(outcome) = job.outcome() else { return };
        self.close_note = false;
        self.stage = match outcome {
            Outcome::Success { exe } => {
                let (launched, launch_error) = if self.launch {
                    match install::launch_warden(&exe) {
                        Ok(()) => (true, None),
                        Err(e) => (false, Some(e)),
                    }
                } else {
                    (false, None)
                };
                let updated = self.upgrading();
                // From here on, an install is an update of what we just installed.
                self.existing = install::existing_install();
                Stage::Done { exe, updated, launched, launch_error }
            }
            Outcome::ApprovalCancelled => {
                install::cleanup();
                self.notice = Some("Administrator approval was declined, so nothing was installed.".into());
                Stage::Ready
            }
            Outcome::Failed { message, log } => Stage::Failed { message, log },
        };
    }

    fn primary_label(&self) -> &'static str {
        if self.upgrading() {
            "Update"
        } else {
            "Install"
        }
    }
}

// ---------------------------------------------------------------------------
// Frame
// ---------------------------------------------------------------------------

impl eframe::App for SetupApp {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        egui::Rgba::from(pal().base).to_array()
    }

    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        fit_zoom(ctx);
        self.poll();
        if ctx.input(|i| i.viewport().close_requested()) && self.installing() {
            // Never interrupt Inno Setup mid-install.
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.close_note = true;
        }
        if self.installing() {
            ctx.request_repaint(); // progress animation (only while installing)
        }
        let zone = resize_hit_test(ctx);
        backdrop(ctx);
        self.title_bar(ctx, zone.is_some());
        egui::CentralPanel::default().frame(Frame::NONE).show(ctx, |ui| self.page(ui));
        window_border(ctx);
        apply_resize(ctx, zone);
    }
}

/// Zoom the page down when the window is smaller than FIT_SIZE (small
/// screens, high scaling). Derived from the pixel size, so it is stable.
fn fit_zoom(ctx: &egui::Context) {
    let scale = crate::test_scale();
    let native = ctx.native_pixels_per_point().unwrap_or(1.0) * scale;
    let px = ctx.screen_rect().size() * ctx.pixels_per_point();
    let want = scale * (px.x / native / FIT_SIZE[0]).min(px.y / native / FIT_SIZE[1]).clamp(0.6, 1.0);
    if (ctx.zoom_factor() - want).abs() > 0.005 {
        ctx.set_zoom_factor(want);
    }
}

fn native_window_style(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
    let Ok(handle) = cc.window_handle() else { return 0 };
    let RawWindowHandle::Win32(h) = handle.as_raw() else { return 0 };
    let hwnd = h.hwnd.get();
    let pref: i32 = DWMWCP_ROUND;
    // SAFETY: hwnd is eframe's live top-level window; the value is a 4-byte
    // i32 on our stack. Unknown attribute on Windows 10: the call just fails.
    unsafe {
        DwmSetWindowAttribute(
            hwnd as windows_sys::Win32::Foundation::HWND,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &pref as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
    hwnd
}

fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false))
}

fn window_border(ctx: &egui::Context) {
    if is_maximized(ctx) {
        return;
    }
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, Id::new("border")));
    p.rect_stroke(ctx.screen_rect(), CornerRadius::same(8), Stroke::new(1.0_f32, pal().border), StrokeKind::Inside);
}

/// The base layer behind every panel, as in Warden: the theme's base colour
/// lit by two soft accent glows (top left, fainter bottom right) that the
/// translucent sheet picks up. Three textured rects, nothing animated.
fn backdrop(ctx: &egui::Context) {
    let t = &pal().t;
    let screen = ctx.screen_rect();
    let p = ctx.layer_painter(egui::LayerId::background());
    p.rect_filled(screen, CornerRadius::ZERO, t.base());
    if t.glass {
        // The same single light as the app and its splash.
        p.add(surface::ambient_light(screen, TITLE_BAR_HEIGHT, t.glow()));
    }
}

/// The content sheet: rounded where it meets the title bar and sidebar,
/// hairline edge, soft shadow, accent wash and top highlight (glass).
fn paint_sheet(p: &egui::Painter, sheet: Rect) {
    let t = &pal().t;
    let corner = CornerRadius { nw: 10, ne: 0, sw: 0, se: 0 };
    p.add(Shape::Rect(t.card_shadow().as_shape(sheet, corner)));
    p.add(Shape::Rect(RectShape::new(sheet, corner, t.sheet(), Stroke::new(1.0_f32, pal().line), StrokeKind::Inside)));
    if t.glass {
        p.add(surface::fade_rect(Rect::from_min_size(sheet.min, vec2(sheet.width(), 140.0)), corner, t.header_wash()));
        p.add(surface::top_highlight(sheet, 10, t.surface_highlight()));
    }
}

fn resize_hit_test(ctx: &egui::Context) -> Option<ResizeDirection> {
    if is_maximized(ctx) {
        return None;
    }
    let pos = ctx.input(|i| i.pointer.hover_pos())?;
    let r = ctx.screen_rect();
    if !r.contains(pos) {
        return None;
    }
    let (dl, dr, dt, db) = (pos.x - r.left(), r.right() - pos.x, pos.y - r.top(), r.bottom() - pos.y);
    let (l, rt, t, b) = (dl <= RESIZE_EDGE, dr <= RESIZE_EDGE, dt <= RESIZE_EDGE, db <= RESIZE_EDGE);
    let (cl, cr, ct, cb) = (dl <= RESIZE_CORNER, dr <= RESIZE_CORNER, dt <= RESIZE_CORNER, db <= RESIZE_CORNER);
    use ResizeDirection::*;
    Some(if (t && cl) || (l && ct) {
        NorthWest
    } else if (t && cr) || (rt && ct) {
        NorthEast
    } else if (b && cl) || (l && cb) {
        SouthWest
    } else if (b && cr) || (rt && cb) {
        SouthEast
    } else if t {
        North
    } else if b {
        South
    } else if l {
        West
    } else if rt {
        East
    } else {
        return None;
    })
}

fn apply_resize(ctx: &egui::Context, zone: Option<ResizeDirection>) {
    let Some(dir) = zone else { return };
    if ctx.dragged_id().is_some() {
        return;
    }
    use ResizeDirection::*;
    ctx.set_cursor_icon(match dir {
        North => CursorIcon::ResizeNorth,
        South => CursorIcon::ResizeSouth,
        East => CursorIcon::ResizeEast,
        West => CursorIcon::ResizeWest,
        NorthEast => CursorIcon::ResizeNorthEast,
        NorthWest => CursorIcon::ResizeNorthWest,
        SouthEast => CursorIcon::ResizeSouthEast,
        SouthWest => CursorIcon::ResizeSouthWest,
    });
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}

impl SetupApp {
    fn title_bar(&mut self, ctx: &egui::Context, in_resize_zone: bool) {
        let maximized = is_maximized(ctx);
        egui::TopBottomPanel::top("title_bar")
            .exact_height(TITLE_BAR_HEIGHT)
            .resizable(false)
            .show_separator_line(false)
            .frame(Frame::new().inner_margin(Margin::ZERO))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                let drag = ui.interact(rect, Id::new("title_drag"), Sense::CLICK | Sense::DRAG);
                if !in_resize_zone {
                    if drag.double_clicked() {
                        ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                    } else if drag.drag_started_by(egui::PointerButton::Primary) {
                        ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                    }
                }
                // Transparent over the base layer, no separator (as in Warden).
                // Standalone emblem + window title.
                let p = ui.painter();
                let icon = Rect::from_center_size(pos2(rect.left() + 23.0, rect.center().y), vec2(18.0, 18.0));
                draw_image(p, &self.tex.emblem, icon);
                p.text(
                    pos2(icon.right() + 10.0, rect.center().y),
                    Align2::LEFT_CENTER,
                    "Warden Setup",
                    regular(13.0),
                    pal().text_soft,
                );

                let mut x = rect.right();
                for kind in [Caption::Close, Caption::Maximize, Caption::Minimize] {
                    x -= CAPTION_W;
                    let r = Rect::from_min_max(pos2(x, rect.top()), pos2(x + CAPTION_W, rect.bottom()));
                    if caption_button(ui, r, kind, maximized).clicked() {
                        match kind {
                            Caption::Minimize => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                            Caption::Maximize => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                            Caption::Close => ctx.send_viewport_cmd(ViewportCommand::Close),
                        }
                    }
                }
            });
    }
}

fn caption_button(ui: &mut Ui, rect: Rect, kind: Caption, maximized: bool) -> Response {
    let (id, label) = match kind {
        Caption::Minimize => ("cap_min", "Minimize"),
        Caption::Maximize => ("cap_max", if maximized { "Restore" } else { "Maximize" }),
        Caption::Close => ("cap_close", "Close"),
    };
    let resp = ui.interact(rect, Id::new(id), Sense::click());
    let hot = resp.hovered() || resp.has_focus();
    let pressed = resp.is_pointer_button_down_on();
    let p = ui.painter_at(rect);
    let mut fg = if hot { pal().text } else { pal().text_soft };
    if kind == Caption::Close && (hot || pressed) {
        p.rect_filled(
            rect,
            CornerRadius::ZERO,
            pal().t.close_hover().0.gamma_multiply(if pressed { 0.85 } else { 1.0 }),
        );
        fg = pal().t.close_hover().1;
    } else if pressed {
        p.rect_filled(rect, CornerRadius::ZERO, pal().t.pressed());
    } else if hot {
        p.rect_filled(rect, CornerRadius::ZERO, pal().t.hover());
    }
    if resp.has_focus() {
        p.rect_stroke(rect.shrink(2.0), CornerRadius::same(3), Stroke::new(1.0_f32, pal().accent), StrokeKind::Inside);
    }
    let c = rect.center().round_to_pixel_center(ui.pixels_per_point());
    let s = 5.0;
    let st = Stroke::new(1.0_f32, fg);
    match kind {
        Caption::Minimize => {
            p.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], st);
        }
        Caption::Maximize if maximized => {
            let back = Rect::from_min_max(pos2(c.x - s + 2.0, c.y - s), pos2(c.x + s, c.y + s - 2.0));
            let front = Rect::from_min_max(pos2(c.x - s, c.y - s + 2.0), pos2(c.x + s - 2.0, c.y + s));
            p.line_segment([back.left_top(), back.right_top()], st);
            p.line_segment([back.right_top(), back.right_bottom()], st);
            p.rect_stroke(front, CornerRadius::ZERO, st, StrokeKind::Middle);
        }
        Caption::Maximize => {
            p.rect_stroke(
                Rect::from_center_size(c, vec2(2.0 * s, 2.0 * s)),
                CornerRadius::ZERO,
                st,
                StrokeKind::Middle,
            );
        }
        Caption::Close => {
            p.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], st);
            p.line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], st);
        }
    }
    resp.on_hover_text(label)
}

/// Draw a logo in the theme's logo colour (the artwork is white; Light tints it dark).
fn draw_image(p: &egui::Painter, tex: &egui::TextureHandle, rect: Rect) {
    p.image(tex.id(), rect, Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), pal().t.logo_tint());
}

/// Rect of `height` for a texture, keeping its aspect ratio exactly.
fn fit_height(tex: &egui::TextureHandle, center_x: f32, top: f32, height: f32) -> Rect {
    let [w, h] = tex.size();
    let width = height * w as f32 / h as f32;
    Rect::from_min_size(pos2(center_x - width / 2.0, top), vec2(width, height))
}

// ---------------------------------------------------------------------------
// Page
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum StepState {
    Pending,
    Current,
    Done,
    Failed,
}

/// Lockup, page title and subtitle, laid out first so a page can measure
/// its whole block before painting (for vertical balance).
struct Header {
    heading: Arc<egui::Galley>,
    sub: Arc<egui::Galley>,
}

impl Header {
    fn new(p: &egui::Painter, heading: &str, sub: &str, width: f32) -> Header {
        Header {
            heading: p.layout(heading.to_owned(), semibold(24.0), pal().text, width),
            sub: p.layout(sub.to_owned(), regular(14.0), pal().text_soft, width),
        }
    }

    fn height(&self) -> f32 {
        LOCKUP_H + 20.0 + self.heading.size().y + 2.0 + self.sub.size().y
    }

    /// Paint at the column's left edge; returns the y below the subtitle.
    fn paint(&self, p: &egui::Painter, lockup: &egui::TextureHandle, x: f32, top: f32) -> f32 {
        let [w, h] = lockup.size();
        let logo = Rect::from_min_size(pos2(x, top), vec2(LOCKUP_H * w as f32 / h as f32, LOCKUP_H));
        draw_image(p, lockup, logo);
        let y = logo.bottom() + 20.0;
        p.galley(pos2(x, y), self.heading.clone(), pal().text);
        let y = y + self.heading.size().y + 2.0;
        p.galley(pos2(x, y), self.sub.clone(), pal().text_soft);
        y + self.sub.size().y
    }
}

/// The sheet above the footer, where page content goes.
fn content_area(full: Rect) -> Rect {
    Rect::from_min_max(pos2(full.left() + SIDEBAR_W, full.top()), pos2(full.right(), full.bottom() - FOOTER_H))
}

/// Left edge and width of the content column, centred on the sheet.
fn column(area: Rect) -> (f32, f32) {
    let w = COL_W.min(area.width() - 64.0);
    (area.center().x - w / 2.0, w)
}

/// Top of a content block of `height`: vertically balanced in the area (a
/// little above centre), so tall and maximised windows don't leave the
/// content stuck at the top; never closer than 28 pt to the sheet edge.
fn balanced_top(area: Rect, height: f32) -> f32 {
    area.top() + ((area.height() - height) * 0.45).max(28.0)
}

impl SetupApp {
    fn page(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let p = ui.painter().clone();

        // Layers as in Warden: the sidebar sits on the lit base (painted in
        // backdrop), the content is a sheet over it.
        let side = Rect::from_min_max(full.left_top(), pos2(full.left() + SIDEBAR_W, full.bottom()));
        paint_sheet(&p, Rect::from_min_max(pos2(side.right(), full.top()), full.right_bottom()));

        // Sidebar: steps as navigation rows, version at the bottom.
        let steps = match &self.stage {
            Stage::Ready => [StepState::Current, StepState::Pending, StepState::Pending],
            Stage::Installing(_) => [StepState::Done, StepState::Current, StepState::Pending],
            Stage::Done { .. } => [StepState::Done, StepState::Done, StepState::Current],
            Stage::Failed { .. } => [StepState::Done, StepState::Failed, StepState::Pending],
        };
        caption(&p, pos2(side.left() + 22.0, full.top() + 14.0), "SETUP");
        for (i, (label, state)) in ["Install", "Options", "Complete"].iter().zip(steps).enumerate() {
            let row = Rect::from_min_size(
                pos2(side.left() + 10.0, full.top() + 28.0 + i as f32 * (NAV_H + 2.0)),
                vec2(SIDEBAR_W - 20.0, NAV_H),
            );
            nav_step(&p, row, label, state);
        }
        p.text(
            pos2(side.left() + 14.0, full.bottom() - 20.0),
            Align2::LEFT_CENTER,
            format!("Warden v{}", crate::WARDEN_VERSION),
            regular(11.5),
            pal().text_muted,
        );

        match &self.stage {
            Stage::Ready => self.ready_page(ui, full),
            Stage::Installing(job) => {
                let phase = job.phase();
                self.installing_page(ui, full, phase)
            }
            Stage::Done { .. } => self.done_page(ui, full),
            Stage::Failed { .. } => self.failed_page(ui, full),
        }
    }

    fn ready_page(&mut self, ui: &mut Ui, full: Rect) {
        let (heading, sub) = if self.upgrading() {
            ("Update Warden", "Your settings, History and backups are kept.")
        } else {
            ("Install Warden", "A better way to optimize.\nYou choose every change, and settings can be undone.")
        };
        let area = content_area(full);
        let (x, w) = column(area);
        let p = ui.painter().clone();
        let header = Header::new(&p, heading, sub, w);

        // Hint under the field: the path problem, the update note, or what
        // setup adds besides the folder.
        let (hint, hint_color) = if let Some(e) = &self.path_error {
            (e.clone(), pal().danger)
        } else if let Some(newer) = self
            .existing
            .as_ref()
            .and_then(|e| e.version.as_deref())
            .filter(|v| install::is_newer(v, crate::WARDEN_VERSION))
        {
            let this = crate::WARDEN_VERSION;
            (
                format!("Warden v{newer} is installed here. This setup is older (v{this}) and would replace it."),
                pal().warning,
            )
        } else if let Some(ex) = &self.existing {
            let v = ex.version.as_deref().map(|v| format!(" (v{v})")).unwrap_or_default();
            (format!("Warden{v} is installed here and will be updated in place."), pal().text_muted)
        } else {
            ("A Start menu shortcut and an uninstaller are always added.".to_owned(), pal().text_muted)
        };
        let hint = p.layout(hint, regular(12.5), hint_color, w);
        let notice = self.notice.as_ref().map(|n| p.layout(n.clone(), regular(13.0), pal().warning, w - 14.0));

        let section_h = 20.0;
        let block = header.height()
            + 28.0
            + section_h
            + 8.0
            + FIELD_H
            + 7.0
            + hint.size().y
            + 16.0
            + 6.0
            + 2.0 * OPTION_ROW_H
            + notice.as_ref().map_or(0.0, |g| 16.0 + g.size().y);
        let mut y = balanced_top(area, block);
        y = header.paint(&p, &self.tex.lockup, x, y) + 28.0;

        // Install location: an open section, no box.
        p.text(pos2(x, y), Align2::LEFT_TOP, "Install location", semibold(14.5), pal().text);
        y += section_h + 8.0;
        let field = Rect::from_min_size(pos2(x, y), vec2(w, FIELD_H));
        self.folder_field(ui, field);
        y = field.bottom() + 7.0;
        p.galley(pos2(x, y), hint.clone(), hint_color);
        y += hint.size().y + 16.0;
        p.hline(Rangef::new(x, x + w), y - 0.5, Stroke::new(1.0_f32, pal().line));
        y += 6.0;

        // Options as compact rows.
        let mut desktop = self.desktop;
        let row = Rect::from_min_size(pos2(x - 8.0, y), vec2(w + 16.0, OPTION_ROW_H));
        if checkbox(ui, Id::new("opt_desktop"), row, &mut desktop, "Create a desktop shortcut") {
            self.desktop = desktop;
        }
        y += OPTION_ROW_H;
        let mut launch = self.launch;
        let row = Rect::from_min_size(pos2(x - 8.0, y), vec2(w + 16.0, OPTION_ROW_H));
        if checkbox(ui, Id::new("opt_launch"), row, &mut launch, "Launch Warden after installation") {
            self.launch = launch;
        }
        y += OPTION_ROW_H;
        if let Some(g) = notice {
            y += 16.0;
            note_strip(&p, pos2(x, y), g.size().y, pal().warning);
            p.galley(pos2(x + 14.0, y), g, pal().warning);
        }

        // Footer.
        let enabled = self.path_error.is_none();
        let ctx = ui.ctx().clone();
        let (install, cancel) = footer(ui, full, self.primary_label(), true, enabled, "Cancel", true);
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter)) && !ui.ctx().wants_keyboard_input();
        if (install.clicked() || (enter && enabled)) && enabled {
            self.start_install(&ctx);
        }
        if cancel.clicked() || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }

    fn folder_field(&mut self, ui: &mut Ui, field: Rect) {
        let locked = self.upgrading();
        let btn = Rect::from_min_max(pos2(field.right() - 42.0, field.top()), field.right_bottom());
        let text_rect = Rect::from_min_max(field.left_top() + vec2(12.0, 0.0), pos2(btn.left() - 8.0, field.bottom()));
        let id = Id::new("folder_text");
        let focused = ui.memory(|m| m.has_focus(id));
        let hovered = !locked && ui.rect_contains_pointer(field);
        let p = ui.painter().clone();
        // A well with a hairline; accent ring when focused, danger on a bad path.
        p.rect_filled(field, CornerRadius::same(7), pal().field_fill);
        let (border, width): (Color32, f32) = if self.path_error.is_some() {
            (pal().danger, if focused { 1.5 } else { 1.0 })
        } else if focused {
            (pal().accent, 1.5)
        } else if hovered {
            (mix(pal().field_border, pal().text, 0.25), 1.0)
        } else {
            (pal().field_border, 1.0)
        };
        p.rect_stroke(field, CornerRadius::same(7), Stroke::new(width, border), StrokeKind::Inside);

        let edit = egui::TextEdit::singleline(&mut self.path)
            .id(id)
            .frame(false)
            .font(regular(14.0))
            .text_color(if locked { pal().text_soft } else { pal().text })
            .vertical_align(egui::Align::Center)
            .margin(Margin::ZERO)
            .interactive(!locked);
        let r = ui.put(text_rect, edit);
        if r.changed() {
            self.revalidate();
        }

        // Folder browser button, behind a hairline divider inside the field.
        let resp = ui.interact(btn, Id::new("browse"), if locked { Sense::hover() } else { Sense::click() });
        p.line_segment(
            [btn.left_top() + vec2(0.0, 7.0), btn.left_bottom() - vec2(0.0, 7.0)],
            Stroke::new(1.0_f32, pal().line),
        );
        if !locked && (resp.hovered() || resp.has_focus()) {
            p.rect_filled(btn.shrink(1.5), CornerRadius { nw: 0, sw: 0, ne: 6, se: 6 }, pal().t.hover());
        }
        if resp.has_focus() {
            p.rect_stroke(
                btn.shrink(3.0),
                CornerRadius::same(5),
                Stroke::new(1.0_f32, pal().accent),
                StrokeKind::Inside,
            );
        }
        let icon_color = if locked {
            pal().text_muted
        } else if resp.hovered() {
            pal().text
        } else {
            pal().text_soft
        };
        folder_icon(&p, btn.center(), icon_color);
        if locked {
            resp.on_hover_text("Updates keep Warden's current folder");
        } else {
            let resp = resp.on_hover_text("Choose a folder").on_hover_cursor(CursorIcon::PointingHand);
            if resp.clicked() {
                let start = PathBuf::from(&self.path);
                if let Some(dir) = install::pick_folder(self.hwnd, &start) {
                    self.path = install::with_warden_child(&dir).display().to_string();
                    self.revalidate();
                }
            }
        }
    }

    fn installing_page(&mut self, ui: &mut Ui, full: Rect, phase: Phase) {
        let heading = if self.upgrading() { "Updating Warden" } else { "Installing Warden" };
        let sub = if self.upgrading() {
            "Your settings, History and backups are kept."
        } else {
            "This usually takes only a few seconds."
        };
        let status = match phase {
            Phase::Preparing => "Preparing\u{2026}",
            Phase::WaitingForApproval => {
                "Waiting for administrator approval. Choose Yes in the Windows prompt to continue."
            }
            Phase::Installing => "Installing files\u{2026}",
            Phase::Finishing => "Finishing up\u{2026}",
        };
        let step = match phase {
            Phase::Preparing | Phase::WaitingForApproval => 0,
            Phase::Installing => 1,
            Phase::Finishing => 2,
        };
        let note = if self.close_note {
            "Setup is still installing and can't be stopped now. It usually takes only a few seconds."
        } else if phase == Phase::WaitingForApproval {
            "Choosing No in the prompt cancels the installation without changing anything."
        } else {
            "This can't be cancelled once files are being installed."
        };
        let note_color = if self.close_note { pal().warning } else { pal().text_muted };

        let area = content_area(full);
        let (x, w) = column(area);
        let p = ui.painter().clone();
        let header = Header::new(&p, heading, sub, w);
        let counter = p.layout_no_wrap(format!("Step {} of 3", step + 1), regular(12.5), pal().text_muted);
        let status_g = p.layout(status.to_owned(), semibold(14.5), pal().text, w - counter.size().x - 24.0);
        let note_g = p.layout(note.to_owned(), regular(12.5), note_color, w);
        let block = header.height() + 30.0 + status_g.size().y + 12.0 + 6.0 + 16.0 + 18.0 + 18.0 + note_g.size().y;
        let mut y = balanced_top(area, block);
        y = header.paint(&p, &self.tex.lockup, x, y) + 30.0;

        // Status line with the step counter on the right, then the bar.
        p.galley(pos2(x, y), status_g.clone(), pal().text);
        let line_h = status_g.rows.first().map_or(20.0, |r| r.height());
        p.galley(pos2(x + w - counter.size().x, y + (line_h - counter.size().y) / 2.0), counter, pal().text_muted);
        y += status_g.size().y + 12.0;
        progress_bar(ui, Rect::from_min_size(pos2(x, y), vec2(w, 6.0)));
        y += 6.0 + 16.0;

        // Step indicator: marker and label for each stage of the install.
        let mut sx = x;
        for (i, label) in ["Approval", "Installing files", "Finishing"].iter().enumerate() {
            let state = match i.cmp(&step) {
                std::cmp::Ordering::Less => StepState::Done,
                std::cmp::Ordering::Equal => StepState::Current,
                std::cmp::Ordering::Greater => StepState::Pending,
            };
            let c = pos2(sx + 7.0, y + 9.0);
            step_marker(&p, c, 7.0, state, pal().sheet);
            let (font, color) = match state {
                StepState::Current => (semibold(12.5), pal().text),
                StepState::Done => (regular(12.5), pal().text_soft),
                _ => (regular(12.5), pal().text_muted),
            };
            let g = p.layout_no_wrap((*label).to_owned(), font, color);
            let gw = g.size().x;
            p.galley(pos2(c.x + 14.0, c.y - g.size().y / 2.0), g, color);
            sx = c.x + 14.0 + gw + 24.0;
        }
        y += 18.0 + 18.0;
        if self.close_note {
            note_strip(&p, pos2(x, y), note_g.size().y, pal().warning);
            p.galley(pos2(x + 14.0, y), note_g, note_color);
        } else {
            p.galley(pos2(x, y), note_g, note_color);
        }

        let (_, cancel) = footer(ui, full, self.primary_label(), true, false, "Cancel", false);
        cancel.on_disabled_hover_text("Installation can't be stopped once it has started");
    }

    fn done_page(&mut self, ui: &mut Ui, full: Rect) {
        let Stage::Done { exe, updated, launched, launch_error } = &self.stage else { return };
        let (exe, updated, launched, launch_error) = (exe.clone(), *updated, *launched, launch_error.clone());
        let p = ui.painter().clone();
        let area = content_area(full);
        let cx = area.center().x;
        let wrap = COL_W.min(area.width() - 64.0);

        let heading = if updated { "Warden is updated" } else { "Warden is installed" };
        let heading = p.layout_no_wrap(heading.to_owned(), semibold(24.0), pal().text);
        let sub = if launched {
            "Warden is opening now. You'll also find it in the Start menu."
        } else {
            "Open Warden from the Start menu whenever you're ready."
        };
        let sub = centered_galley(&p, sub, regular(14.0), pal().text_soft, wrap);
        let err = launch_error.as_deref().map(|e| centered_galley(&p, e, regular(13.0), pal().warning, wrap));
        let emblem_h = 64.0;
        let badge_h = 26.0;
        let block = emblem_h
            + 20.0
            + badge_h
            + 16.0
            + heading.size().y
            + 4.0
            + sub.size().y
            + err.as_ref().map_or(0.0, |g| 14.0 + g.size().y);
        let mut y = balanced_top(area, block);

        // Standalone emblem, then a success badge (icon and words, not colour alone).
        let emblem = fit_height(&self.tex.emblem, cx, y, emblem_h);
        draw_image(&p, &self.tex.emblem, emblem);
        y = emblem.bottom() + 20.0;
        let badge_text = if updated { "Update complete" } else { "Installation complete" };
        success_badge(&p, pos2(cx, y + badge_h / 2.0), badge_h, badge_text);
        y += badge_h + 16.0;
        p.galley(pos2(cx - heading.size().x / 2.0, y), heading.clone(), pal().text);
        y += heading.size().y + 4.0;
        p.galley(pos2(cx, y), sub.clone(), pal().text_soft);
        y += sub.size().y;
        if let Some(g) = err {
            p.galley(pos2(cx, y + 14.0), g, pal().warning);
        }

        let can_open = !launched && launch_error.is_none() && !install::is_elevated();
        let ctx = ui.ctx().clone();
        let open_label = if can_open { "Open Warden" } else { "" };
        let (finish, open) = footer(ui, full, "Finish", true, true, open_label, can_open);
        if finish.clicked() || ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        if can_open && open.clicked() {
            match install::launch_warden(&exe) {
                Ok(()) => self.stage = Stage::Done { exe, updated, launched: true, launch_error: None },
                Err(e) => self.stage = Stage::Done { exe, updated, launched: false, launch_error: Some(e) },
            }
        }
    }

    fn failed_page(&mut self, ui: &mut Ui, full: Rect) {
        let Stage::Failed { message, log } = &self.stage else { return };
        let (message, log) = (message.clone(), log.clone());
        let area = content_area(full);
        let (x, w) = column(area);
        let p = ui.painter().clone();
        let header = Header::new(&p, "Installation didn't finish", "Setup stopped before finishing.", w);

        // Error panel: danger strip and icon, then the message.
        let pad = 14.0;
        let icon_d = 18.0;
        let text_x = x + pad + 4.0 + icon_d + 12.0;
        let msg = p.layout(message, regular(13.5), pal().text, x + w - pad - text_x);
        let panel_h = msg.size().y.max(icon_d) + 2.0 * pad;
        let link_h = if log.is_some() { 14.0 + 20.0 } else { 0.0 };
        let block = header.height() + 26.0 + panel_h + link_h;
        let mut y = balanced_top(area, block);
        y = header.paint(&p, &self.tex.lockup, x, y) + 26.0;

        let panel = Rect::from_min_size(pos2(x, y), vec2(w, panel_h));
        p.rect_filled(panel, CornerRadius::same(7), mix(pal().sheet, pal().danger, 0.07));
        p.rect_stroke(
            panel,
            CornerRadius::same(7),
            Stroke::new(1.0_f32, mix(pal().sheet, pal().danger, 0.35)),
            StrokeKind::Inside,
        );
        p.rect_filled(
            Rect::from_min_size(panel.min, vec2(3.0, panel.height())),
            CornerRadius { nw: 7, sw: 7, ne: 0, se: 0 },
            pal().danger,
        );
        let ic = pos2(x + pad + 4.0 + icon_d / 2.0, panel.top() + pad + icon_d / 2.0);
        step_marker(&p, ic, icon_d / 2.0, StepState::Failed, pal().sheet);
        p.galley(pos2(text_x, panel.top() + pad), msg, pal().text);
        y = panel.bottom() + 14.0;

        if let Some(log) = &log {
            let r = link(ui, Id::new("view_log"), pos2(x, y), "View setup log");
            if r.clicked() {
                install::open_log(log);
            }
        }
        let ctx = ui.ctx().clone();
        let (retry, close) = footer(ui, full, "Try again", true, true, "Close", true);
        if retry.clicked() {
            install::cleanup();
            self.existing = install::existing_install();
            self.revalidate();
            self.notice = None;
            self.stage = Stage::Ready;
        }
        if close.clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// Wrapped text with every line centred; paint it at its top-centre point.
fn centered_galley(p: &egui::Painter, text: &str, font: FontId, color: Color32, wrap: f32) -> Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(text.to_owned(), font, color, wrap);
    job.halign = egui::Align::Center;
    p.layout_job(job)
}

/// Small uppercase, letter-spaced muted caption (as over Warden's nav groups).
fn caption(p: &egui::Painter, left_center: Pos2, text: &str) {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: semibold(10.5),
            color: pal().text_muted,
            extra_letter_spacing: 0.8,
            ..Default::default()
        },
    );
    let g = p.layout_job(job);
    p.galley(pos2(left_center.x, left_center.y - g.size().y / 2.0), g, pal().text_muted);
}

/// A sidebar step drawn like Warden's navigation rows: the current step has
/// the selected fill and the accent rail at the sidebar's edge; the marker
/// says done (check), failed (cross), current (ring) or pending.
fn nav_step(p: &egui::Painter, row: Rect, label: &str, state: StepState) {
    let t = &pal().t;
    let current = state == StepState::Current;
    if current {
        p.rect_filled(row, CornerRadius::same(6), t.nav_selected());
        let bar = Rect::from_min_size(pos2(row.left() - 9.0, row.top() + 7.0), vec2(3.0, row.height() - 14.0));
        if t.glass {
            p.add(surface::glow_rect(bar.expand2(vec2(14.0, 10.0)), t.glow()));
        }
        p.rect_filled(bar, CornerRadius { nw: 0, sw: 0, ne: 2, se: 2 }, t.accent);
    }
    let c = pos2(row.left() + 14.0 + 7.0, row.center().y);
    step_marker(p, c, 7.0, state, if current { t.nav_selected() } else { pal().base });
    let (font, color) = match state {
        StepState::Current => (semibold(13.5), pal().text),
        StepState::Done => (regular(13.5), pal().text_soft),
        StepState::Failed => (regular(13.5), pal().danger),
        StepState::Pending => (regular(13.5), pal().text_muted),
    };
    p.text(pos2(c.x + 7.0 + 10.0, c.y), Align2::LEFT_CENTER, label, font, color);
}

/// Round step marker of radius `r` on a surface of colour `under`.
fn step_marker(p: &egui::Painter, c: Pos2, r: f32, state: StepState, under: Color32) {
    match state {
        StepState::Current => {
            p.circle_filled(c, r, under);
            p.circle_stroke(c, r - 0.75, Stroke::new(1.5_f32, pal().accent));
            p.circle_filled(c, r * 0.36, pal().accent);
        }
        StepState::Done => {
            p.circle_filled(c, r, pal().accent);
            check_mark(p, c, r * 0.5, Stroke::new(1.6_f32, pal().on_accent));
        }
        StepState::Failed => {
            p.circle_stroke(c, r - 0.75, Stroke::new(1.5_f32, pal().danger));
            let s = r * 0.45;
            p.line_segment([c + vec2(-s, -s), c + vec2(s, s)], Stroke::new(1.5_f32, pal().danger));
            p.line_segment([c + vec2(-s, s), c + vec2(s, -s)], Stroke::new(1.5_f32, pal().danger));
        }
        StepState::Pending => {
            p.circle_stroke(c, r - 0.65, Stroke::new(1.3_f32, mix(pal().border, pal().text, 0.18)));
        }
    }
}

/// Pill with a check icon and a label, centred on `center`.
fn success_badge(p: &egui::Painter, center: Pos2, h: f32, label: &str) {
    let g = p.layout_no_wrap(label.to_owned(), semibold(12.5), pal().text);
    let icon_r = 7.0;
    let w = 10.0 + 2.0 * icon_r + 7.0 + g.size().x + 12.0;
    let pill = Rect::from_center_size(center, vec2(w, h));
    let tint = mix(pal().sheet, pal().success, 0.14);
    p.rect_filled(pill, CornerRadius::same((h / 2.0) as u8), tint);
    p.rect_stroke(
        pill,
        CornerRadius::same((h / 2.0) as u8),
        Stroke::new(1.0_f32, mix(pal().sheet, pal().success, 0.35)),
        StrokeKind::Inside,
    );
    let ic = pos2(pill.left() + 10.0 + icon_r, center.y);
    p.circle_filled(ic, icon_r, pal().success);
    check_mark(p, ic, icon_r * 0.5, Stroke::new(1.6_f32, crate::theme::on_color(pal().success)));
    p.galley(pos2(ic.x + icon_r + 7.0, center.y - g.size().y / 2.0), g, pal().text);
}

/// Thin coloured strip at the left of a note (warnings), `height` tall.
fn note_strip(p: &egui::Painter, top_left: Pos2, height: f32, color: Color32) {
    p.rect_filled(
        Rect::from_min_size(top_left + vec2(0.0, 1.0), vec2(3.0, (height - 2.0).max(3.0))),
        CornerRadius::same(2),
        color,
    );
}

fn check_mark(p: &egui::Painter, c: Pos2, s: f32, st: Stroke) {
    p.add(Shape::line(vec![c + vec2(-s, 0.1 * s), c + vec2(-0.3 * s, 0.75 * s), c + vec2(s, -0.7 * s)], st));
}

fn folder_icon(p: &egui::Painter, c: Pos2, color: Color32) {
    let st = Stroke::new(1.4_f32, color);
    let (w, h) = (17.0, 13.0);
    let o = c - vec2(w / 2.0, h / 2.0);
    let pts = vec![
        o + vec2(0.0, 1.5),
        o + vec2(1.5, 0.0),
        o + vec2(6.0, 0.0),
        o + vec2(8.0, 2.5),
        o + vec2(w - 1.5, 2.5),
        o + vec2(w, 4.0),
        o + vec2(w, h - 1.5),
        o + vec2(w - 1.5, h),
        o + vec2(1.5, h),
        o + vec2(0.0, h - 1.5),
    ];
    p.add(Shape::closed_line(pts, st));
    p.line_segment([o + vec2(0.0, 5.5), o + vec2(w, 5.5)], st);
}

/// An option as a compact row: checkbox and label, the whole row clickable,
/// with a hover fill and focus ring. Returns true when toggled.
fn checkbox(ui: &mut Ui, id: Id, row: Rect, value: &mut bool, label: &str) -> bool {
    let p = ui.painter().clone();
    let resp = ui.interact(row, id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let hot = resp.hovered();
    if hot {
        p.rect_filled(row, CornerRadius::same(6), mix(pal().sheet, pal().text, 0.05));
    }
    if resp.has_focus() {
        p.rect_stroke(row, CornerRadius::same(6), Stroke::new(1.0_f32, pal().accent), StrokeKind::Inside);
    }
    let box_size = 16.0;
    let b = Rect::from_min_size(pos2(row.left() + 8.0, row.center().y - box_size / 2.0), vec2(box_size, box_size));
    if *value {
        let fill = if hot { mix(pal().accent, pal().on_accent, 0.1) } else { pal().accent };
        p.add(surface::shaded_rect(b, 4, fill, Stroke::NONE));
        check_mark(&p, b.center(), 4.0, Stroke::new(1.7_f32, pal().on_accent));
    } else {
        let border =
            if hot { mix(pal().field_border, pal().text, 0.35) } else { mix(pal().field_border, pal().text, 0.12) };
        p.rect_filled(b, CornerRadius::same(4), pal().field_fill);
        p.rect_stroke(b, CornerRadius::same(4), Stroke::new(1.0_f32, border), StrokeKind::Inside);
    }
    p.text(pos2(b.right() + 10.0, row.center().y), Align2::LEFT_CENTER, label, regular(14.0), pal().text);
    if resp.clicked() {
        *value = !*value;
        return true;
    }
    false
}

fn link(ui: &mut Ui, id: Id, left_top: Pos2, label: &str) -> Response {
    let p = ui.painter().clone();
    let size = p.layout_no_wrap(label.to_owned(), regular(13.5), pal().accent).size();
    let rect = Rect::from_min_size(left_top, size);
    let resp = ui.interact(rect.expand(2.0), id, Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
    let color = if resp.hovered() { pal().text } else { pal().accent };
    p.galley(rect.min, p.layout_no_wrap(label.to_owned(), regular(13.5), color), color);
    if resp.hovered() || resp.has_focus() {
        p.line_segment([rect.left_bottom(), rect.right_bottom()], Stroke::new(1.0_f32, color));
    }
    resp
}

/// Primary (accent) and secondary (neutral) buttons, right-aligned on the
/// sheet below a hairline, in the same style as Warden's own buttons.
fn footer(
    ui: &mut Ui,
    full: Rect,
    primary: &str,
    primary_visible: bool,
    primary_enabled: bool,
    secondary: &str,
    secondary_enabled: bool,
) -> (Response, Response) {
    let p = ui.painter().clone();
    let t = &pal().t;
    let h = BUTTON_H;
    let center_y = full.bottom() - FOOTER_H / 2.0;
    p.hline(
        Rangef::new(full.left() + SIDEBAR_W + 1.0, full.right() - 1.0),
        full.bottom() - FOOTER_H + 0.5,
        Stroke::new(1.0_f32, pal().line),
    );
    let font = semibold(14.0);
    let label_w = p.layout_no_wrap(primary.to_owned(), font.clone(), pal().on_accent).size().x;
    let pw = (label_w + 36.0).max(112.0);
    let pill = Rect::from_min_size(pos2(full.right() - 24.0 - pw, center_y - h / 2.0), vec2(pw, h));
    let primary_resp = if primary_visible {
        let resp = ui.interact(pill, Id::new("primary"), if primary_enabled { Sense::click() } else { Sense::hover() });
        let pressed = resp.is_pointer_button_down_on() && primary_enabled;
        let hot = (resp.hovered() || resp.has_focus()) && primary_enabled;
        let (fill, text_color) = if !primary_enabled {
            (t.elevated, pal().text_muted)
        } else if pressed {
            (mix(pal().accent, pal().on_accent, 0.16), pal().on_accent)
        } else if hot {
            (mix(pal().accent, pal().on_accent, 0.08), pal().on_accent)
        } else {
            (pal().accent, pal().on_accent)
        };
        if primary_enabled && !pressed {
            p.add(Shape::Rect(t.card_shadow().as_shape(pill, CornerRadius::same(7))));
            p.add(surface::shaded_rect(pill, 7, fill, Stroke::NONE));
            p.add(surface::top_highlight(pill, 7, Color32::from_white_alpha(if t.is_light { 50 } else { 36 })));
        } else {
            // Disabled: flat neutral with a hairline and muted text, clearly not the accent.
            let stroke = if primary_enabled { Stroke::NONE } else { Stroke::new(1.0_f32, pal().border) };
            p.add(surface::flat_rect(pill, 7, fill, stroke));
        }
        if resp.has_focus() {
            p.rect_stroke(
                pill.expand(2.0),
                CornerRadius::same(9),
                Stroke::new(1.5_f32, pal().accent),
                StrokeKind::Outside,
            );
        }
        let g = p.layout_no_wrap(primary.to_owned(), font, text_color);
        p.galley(pill.center() - g.size() / 2.0, g, text_color);
        resp.on_hover_cursor(if primary_enabled { CursorIcon::PointingHand } else { CursorIcon::Default })
    } else {
        ui.interact(Rect::NOTHING, Id::new("primary"), Sense::hover())
    };

    if secondary.is_empty() {
        return (primary_resp, ui.interact(Rect::NOTHING, Id::new("secondary"), Sense::hover()));
    }
    let color = if secondary_enabled { pal().text } else { pal().text_muted };
    let g = p.layout_no_wrap(secondary.to_owned(), regular(14.0), color);
    let w = (g.size().x + 32.0).max(92.0);
    let sec = Rect::from_center_size(
        pos2(if primary_visible { pill.left() - 8.0 - w / 2.0 } else { pill.center().x }, center_y),
        vec2(w, h),
    );
    let resp = ui.interact(sec, Id::new("secondary"), if secondary_enabled { Sense::click() } else { Sense::hover() });
    let hot = (resp.hovered() || resp.has_focus()) && secondary_enabled;
    let pressed = resp.is_pointer_button_down_on() && secondary_enabled;
    let fill = if pressed {
        t.pressed()
    } else if hot {
        t.hover()
    } else {
        t.elevated
    };
    let border = if hot { mix(t.border, t.text, 0.22) } else { t.border };
    p.add(surface::flat_rect(sec, 7, fill, Stroke::new(1.0_f32, border)));
    if secondary_enabled && !pressed {
        p.add(surface::top_highlight(sec, 7, t.surface_highlight()));
    }
    if resp.has_focus() {
        p.rect_stroke(sec.expand(2.0), CornerRadius::same(9), Stroke::new(1.5_f32, pal().accent), StrokeKind::Outside);
    }
    p.galley(sec.center() - g.size() / 2.0, g, color);
    let resp = if secondary_enabled { resp.on_hover_cursor(CursorIcon::PointingHand) } else { resp };
    (primary_resp, resp)
}

/// Indeterminate progress: an accent segment sliding along a well track.
fn progress_bar(ui: &Ui, bar: Rect) {
    let p = ui.painter();
    let radius = CornerRadius::same((bar.height() / 2.0) as u8);
    p.rect_filled(bar, radius, pal().field_fill);
    p.rect_stroke(bar, radius, Stroke::new(1.0_f32, pal().line), StrokeKind::Inside);
    let t = ui.input(|i| i.time) as f32;
    let seg = bar.width() * 0.28;
    let phase = (t * 0.55).fract();
    let x0 = bar.left() - seg + (bar.width() + seg) * phase;
    let r = Rect::from_min_max(pos2(x0.max(bar.left()), bar.top()), pos2((x0 + seg).min(bar.right()), bar.bottom()));
    if r.width() > 0.0 {
        p.rect_filled(r, radius, pal().accent);
    }
}

#[cfg(test)]
mod palette_tests {
    use super::*;

    #[test]
    fn reads_theme_and_accent_from_warden_settings() {
        let json = "{\n  \"version\": 3,\n  \"theme\": \"forest\",\n  \"accent\" : \"#3FB68B\"\n}";
        let (id, accent) = parse_theme(json);
        assert_eq!(id, ThemeId::Forest);
        assert_eq!(accent, Some(Color32::from_rgb(0x3F, 0xB6, 0x8B)));
    }

    #[test]
    fn falls_back_to_warden_defaults() {
        for text in ["", "not json", "{\"theme\": \"neon\"}", "{\"theme\": 5}", "{\"accent\": null}"] {
            let (id, accent) = parse_theme(text);
            assert_eq!(id, ThemeId::default(), "{text}");
            assert_eq!(accent, None, "{text}");
        }
        assert_eq!(json_string("{\"theme\": \"light", "theme"), None, "unterminated value");
    }

    #[test]
    fn setup_text_is_readable_in_every_theme() {
        for id in ThemeId::ALL {
            let p = Pal::from_theme(Theme::build(id, None));
            for (fg, bg) in [
                (p.text, p.sheet),
                (p.text_soft, p.sheet),
                (p.text_muted, p.sheet),
                (p.text_muted, p.base),
                (p.text, p.field_fill),
                (p.on_accent, p.accent),
            ] {
                assert!(crate::theme::contrast_ratio(fg, bg) >= 4.5, "{id:?}");
            }
        }
    }
}
