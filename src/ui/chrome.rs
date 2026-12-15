//! Window chrome: custom title bar (drag, double-click maximise, caption buttons),
//! edge/corner resize hit-testing for the borderless window, native Windows 11
//! rounded corners, and the navigation sidebar.

use eframe::egui::viewport::ResizeDirection;
use eframe::egui::{
    self, pos2, vec2, CornerRadius, CursorIcon, Frame, Id, Margin, Rect, Response, RichText, Sense, Stroke, StrokeKind,
    Ui, ViewportCommand,
};
use eframe::emath::GuiRounding as _;

use super::pages::{Group, Page};
use super::surface;
use super::theme::{self, Theme};
use super::widgets;
use super::{WardenApp, APP_VERSION};
use crate::util;

pub const TITLE_BAR_HEIGHT: f32 = 34.0;
const CAPTION_BUTTON_WIDTH: f32 = 46.0;
const LOGO_HEIGHT: f32 = 20.0;
/// Width of the invisible resize border (points).
const RESIZE_EDGE: f32 = 5.0;
/// Corner zones are larger so diagonals are easy to grab.
const RESIZE_CORNER: f32 = 12.0;

// ---------------------------------------------------------------------------
// Native window style
// ---------------------------------------------------------------------------

/// Ask DWM for Windows 11 rounded corners on the borderless window. Harmless
/// no-op on Windows 10 (the attribute is unknown there and the call just fails).
pub fn apply_native_window_style(cc: &eframe::CreationContext<'_>) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};

    let Ok(handle) = cc.window_handle() else { return };
    if let RawWindowHandle::Win32(h) = handle.as_raw() {
        let hwnd = h.hwnd.get() as windows_sys::Win32::Foundation::HWND;
        let pref: i32 = DWMWCP_ROUND;
        // SAFETY: hwnd is the live top-level window owned by eframe for the
        // duration of this call; the attribute value is a 4-byte i32 on our stack.
        unsafe {
            DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE as u32,
                &pref as *const i32 as *const core::ffi::c_void,
                std::mem::size_of::<i32>() as u32,
            );
        }
    }
}

fn is_maximized(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false))
}

// ---------------------------------------------------------------------------
// Resize border
// ---------------------------------------------------------------------------

/// Which resize zone (if any) the pointer is over. Disabled while maximised.
pub fn resize_hit_test(ctx: &egui::Context) -> Option<ResizeDirection> {
    if is_maximized(ctx) {
        return None;
    }
    let pos = ctx.input(|i| i.pointer.hover_pos())?;
    let r = ctx.screen_rect();
    if !r.contains(pos) {
        return None;
    }
    let (dl, dr, dt, db) = (pos.x - r.left(), r.right() - pos.x, pos.y - r.top(), r.bottom() - pos.y);
    let (left, right, top, bottom) = (dl <= RESIZE_EDGE, dr <= RESIZE_EDGE, dt <= RESIZE_EDGE, db <= RESIZE_EDGE);
    let (cl, cr, ct, cb) = (dl <= RESIZE_CORNER, dr <= RESIZE_CORNER, dt <= RESIZE_CORNER, db <= RESIZE_CORNER);
    use ResizeDirection::*;
    if (top && cl) || (left && ct) {
        Some(NorthWest)
    } else if (top && cr) || (right && ct) {
        Some(NorthEast)
    } else if (bottom && cl) || (left && cb) {
        Some(SouthWest)
    } else if (bottom && cr) || (right && cb) {
        Some(SouthEast)
    } else if top {
        Some(North)
    } else if bottom {
        Some(South)
    } else if left {
        Some(West)
    } else if right {
        Some(East)
    } else {
        None
    }
}

/// Set the resize cursor and start an OS resize on primary press. Call last in
/// the frame so the cursor overrides whatever widget lies underneath.
pub fn apply_resize(ctx: &egui::Context, zone: Option<ResizeDirection>) {
    let Some(dir) = zone else { return };
    // Never interrupt an interaction that is already in progress (e.g. a slider drag).
    if ctx.dragged_id().is_some() {
        return;
    }
    use ResizeDirection::*;
    let cursor = match dir {
        North => CursorIcon::ResizeNorth,
        South => CursorIcon::ResizeSouth,
        East => CursorIcon::ResizeEast,
        West => CursorIcon::ResizeWest,
        NorthEast => CursorIcon::ResizeNorthEast,
        NorthWest => CursorIcon::ResizeNorthWest,
        SouthEast => CursorIcon::ResizeSouthEast,
        SouthWest => CursorIcon::ResizeSouthWest,
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
    }
}

// ---------------------------------------------------------------------------
// Title bar
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Caption {
    Minimize,
    Maximize,
    Close,
}

/// The window's base layer, painted once behind every panel: the theme's base
/// colour, and with glass effects one soft accent light (the same as the
/// splash and the installer) that the translucent content sheet picks up. A
/// fill and one textured rect, no blur and nothing animated.
pub fn backdrop(t: &Theme, ctx: &egui::Context) {
    let screen = ctx.screen_rect();
    let p = ctx.layer_painter(egui::LayerId::background());
    p.rect_filled(screen, CornerRadius::ZERO, t.base_fill());
    if t.glass {
        // Over the native backdrop the light is softer: the material already moves.
        let glow = if t.see_through { t.glow().gamma_multiply(0.6) } else { t.glow() };
        p.add(surface::ambient_light(screen, TITLE_BAR_HEIGHT, glow));
    }
}

pub fn title_bar(app: &mut WardenApp, ctx: &egui::Context, in_resize_zone: bool) {
    let t = app.theme;
    let maximized = is_maximized(ctx);
    egui::TopBottomPanel::top("title_bar")
        .exact_height(TITLE_BAR_HEIGHT)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().inner_margin(Margin::ZERO))
        .show(ctx, |ui| {
            let rect = ui.max_rect();

            // Background drag area, registered first so every widget on top of it wins
            // hit-testing. Not focusable (no Tab stop for an invisible area).
            let drag = ui.interact(rect, Id::new("title_bar_drag"), Sense::CLICK | Sense::DRAG);
            if !in_resize_zone {
                if drag.double_clicked() {
                    ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                } else if drag.drag_started_by(egui::PointerButton::Primary) {
                    ctx.send_viewport_cmd(ViewportCommand::StartDrag);
                }
            }

            // Logo lockup (texture is the off-white art; tinted only in the Light theme).
            let [lw, lh] = crate::assets::LOCKUP_SIZE;
            let w = LOGO_HEIGHT * lw as f32 / lh as f32;
            let logo = Rect::from_min_size(
                pos2(rect.left() + 14.0, rect.center().y - LOGO_HEIGHT / 2.0),
                vec2(w, LOGO_HEIGHT),
            );
            ui.painter().image(
                app.lockup.id(),
                logo,
                Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
                t.logo_tint(),
            );

            // Caption buttons, right to left.
            let mut x = rect.right();
            for kind in [Caption::Close, Caption::Maximize, Caption::Minimize] {
                x -= CAPTION_BUTTON_WIDTH;
                let r = Rect::from_min_max(pos2(x, rect.top()), pos2(x + CAPTION_BUTTON_WIDTH, rect.bottom()));
                if caption_button(ui, &t, r, kind, maximized).clicked() {
                    match kind {
                        Caption::Minimize => ctx.send_viewport_cmd(ViewportCommand::Minimized(true)),
                        Caption::Maximize => ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized)),
                        // Close or hide to tray (see ui/lifecycle.rs).
                        Caption::Close => app.request_close(),
                    }
                }
            }
        });
}

fn caption_button(ui: &mut Ui, t: &Theme, rect: Rect, kind: Caption, maximized: bool) -> Response {
    let (id_str, label) = match kind {
        Caption::Minimize => ("caption_min", "Minimize"),
        Caption::Maximize => ("caption_max", if maximized { "Restore" } else { "Maximize" }),
        Caption::Close => ("caption_close", "Close"),
    };
    let resp = ui.interact(rect, Id::new(id_str), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, true, label));

    let hot = resp.hovered() || resp.has_focus();
    let pressed = resp.is_pointer_button_down_on();
    let painter = ui.painter_at(rect);
    let mut fg = if hot { t.text } else { t.text_muted };
    if kind == Caption::Close && (hot || pressed) {
        let (fill, glyph) = t.close_hover();
        painter.rect_filled(rect, CornerRadius::ZERO, if pressed { fill.gamma_multiply(0.85) } else { fill });
        fg = glyph;
    } else if pressed {
        painter.rect_filled(rect, CornerRadius::ZERO, t.pressed());
    } else if hot {
        painter.rect_filled(rect, CornerRadius::ZERO, t.hover());
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect.shrink(2.0),
            CornerRadius::same(3),
            Stroke::new(1.0_f32, t.accent),
            StrokeKind::Inside,
        );
    }

    // Line icons, 10 pt, pixel-snapped.
    let c = rect.center().round_to_pixel_center(ui.pixels_per_point());
    let s = 5.0;
    let stroke = Stroke::new(1.0_f32, fg);
    match kind {
        Caption::Minimize => {
            painter.line_segment([pos2(c.x - s, c.y), pos2(c.x + s, c.y)], stroke);
        }
        Caption::Maximize => {
            if maximized {
                // Restore: two overlapping squares.
                let back = Rect::from_min_max(pos2(c.x - s + 2.0, c.y - s), pos2(c.x + s, c.y + s - 2.0));
                let front = Rect::from_min_max(pos2(c.x - s, c.y - s + 2.0), pos2(c.x + s - 2.0, c.y + s));
                painter.line_segment([back.left_top(), back.right_top()], stroke);
                painter.line_segment([back.right_top(), back.right_bottom()], stroke);
                painter.rect_stroke(front, CornerRadius::ZERO, stroke, StrokeKind::Middle);
            } else {
                let sq = Rect::from_center_size(c, vec2(2.0 * s, 2.0 * s));
                painter.rect_stroke(sq, CornerRadius::ZERO, stroke, StrokeKind::Middle);
            }
        }
        Caption::Close => {
            painter.line_segment([pos2(c.x - s, c.y - s), pos2(c.x + s, c.y + s)], stroke);
            painter.line_segment([pos2(c.x - s, c.y + s), pos2(c.x + s, c.y - s)], stroke);
        }
    }
    resp.on_hover_text(label)
}

// ---------------------------------------------------------------------------
// Sidebar
// ---------------------------------------------------------------------------

/// Lucide sidebar icons (geometry in src/ui/icons.rs; only the sidebar uses them).
#[path = "icons.rs"]
mod icons;

/// Height of a navigation row.
const NAV_HEIGHT: f32 = 30.0;
/// Height of a page row inside an open category.
const SUB_HEIGHT: f32 = 26.0;
/// Sidebar width (points).
pub const SIDEBAR_WIDTH: f32 = 196.0;
/// Left inset of the icon inside a row.
const NAV_ICON_INSET: f32 = 14.0;
/// Gap between icon and label.
const NAV_ICON_GAP: f32 = 10.0;
/// Page rows line up with the category labels.
const SUB_TEXT_INSET: f32 = NAV_ICON_INSET + icons::SIZE + NAV_ICON_GAP;

/// How a row is drawn.
struct RowStyle {
    /// Fill and accent rail (the page on screen).
    selected: bool,
    /// The category of the page on screen (stronger label, accent icon).
    active: bool,
}

/// One sidebar row: optional icon, label, optional chevron. Same look as
/// `widgets::nav_item` (selected fill and accent rail, hover fill, focus
/// ring). Returns the response and whether the chevron was clicked.
fn nav_row(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    icon: Option<icons::Icon>,
    chevron: Option<bool>,
    style: RowStyle,
) -> (Response, bool) {
    let height = if icon.is_some() { NAV_HEIGHT } else { SUB_HEIGHT };
    let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, style.selected, label));
    // Hover fades in and out (instant without motion).
    let hot = resp.hovered() || resp.has_focus();
    let hover = if super::switch::animations_enabled() {
        ui.ctx().animate_bool_with_time(resp.id.with("hover"), hot, theme::tokens::FAST)
    } else if hot {
        1.0
    } else {
        0.0
    };
    let painter = ui.painter();
    let r = CornerRadius::same(theme::tokens::R_SM);
    if style.selected {
        // Tinted row and a short accent indicator inside its left edge.
        painter.rect_filled(rect, r, t.nav_selected());
        let h = if icon.is_some() { 16.0 } else { 12.0 };
        let bar = Rect::from_center_size(pos2(rect.left() + 2.5, rect.center().y), vec2(3.0, h));
        painter.rect_filled(bar, CornerRadius::same(2), t.accent_ink);
    } else if hover > 0.0 {
        let fill = theme::mix(t.base(), t.text, if t.is_light { 0.05 } else { 0.06 });
        painter.rect_filled(rect, r, fill.gamma_multiply(hover));
    }
    if resp.has_focus() {
        painter.rect_stroke(rect, r, Stroke::new(1.0_f32, t.accent_ink), StrokeKind::Inside);
    }

    let strong = style.selected || style.active;
    let text = if strong || resp.hovered() { t.text } else { t.text_muted };
    let ppp = ui.pixels_per_point();
    let text_x = match icon {
        Some(icon) => {
            let icon_color = if strong {
                t.accent_ink
            } else if resp.hovered() {
                t.text
            } else {
                t.text_muted
            };
            let min = pos2(rect.left() + NAV_ICON_INSET, rect.center().y - icons::SIZE / 2.0).round_to_pixels(ppp);
            let icon_rect = Rect::from_min_size(min, vec2(icons::SIZE, icons::SIZE));
            painter.extend(icons::shapes(icon, icon_rect, icon_color));
            icon_rect.right() + NAV_ICON_GAP
        }
        None => rect.left() + SUB_TEXT_INSET,
    };
    let size = if icon.is_some() { 13.5 } else { 13.0 };
    painter.text(
        pos2(text_x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        if strong { theme::semibold(size) } else { egui::FontId::proportional(size) },
        text,
    );

    let mut chevron_clicked = false;
    if let Some(open) = chevron {
        let c = pos2(rect.right() - 10.0, rect.center().y);
        let zone = Rect::from_center_size(c, vec2(20.0, rect.height()));
        let hot = resp.hovered() && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| zone.contains(p));
        let color = if hot { t.text } else { t.text_muted };
        // Points right when closed, down when open.
        let pts = if open {
            [c + vec2(-3.5, -1.75), c + vec2(0.0, 1.75), c + vec2(3.5, -1.75)]
        } else {
            [c + vec2(-1.75, -3.5), c + vec2(1.75, 0.0), c + vec2(-1.75, 3.5)]
        };
        painter.line(pts.to_vec(), Stroke::new(1.4_f32, color));
        chevron_clicked = resp.clicked() && resp.interact_pointer_pos().is_some_and(|p| zone.contains(p));
    }
    (resp.on_hover_cursor(CursorIcon::PointingHand), chevron_clicked)
}

/// Left and Right open and close a focused category instead of moving focus
/// out of the sidebar (Up and Down move between rows as usual).
fn claim_horizontal_arrows(ui: &Ui, resp: &Response) {
    if resp.has_focus() {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() })
        });
    }
}

enum NavAct {
    Go(Page),
    Toggle(Group),
    Open(Group, bool),
    FocusParent(Id),
}

pub fn sidebar(app: &mut WardenApp, ctx: &egui::Context) {
    let t = app.theme;
    egui::SidePanel::left("nav")
        .exact_width(SIDEBAR_WIDTH)
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().inner_margin(Margin::symmetric(10, 10)))
        .show(ctx, |ui| {
            let mut act: Option<NavAct> = None;

            // Pinned part first, so the categories scroll above it when the
            // window is short.
            egui::TopBottomPanel::bottom("nav_pinned")
                .resizable(false)
                .show_separator_line(false)
                .frame(Frame::new())
                .show_inside(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add_space(6.0);
                    widgets::divider_color(ui, theme::mix(t.base(), t.border, 0.8));
                    ui.add_space(4.0);
                    for page in Page::GLOBAL {
                        let icon = if page == Page::History { icons::Icon::History } else { icons::Icon::Settings };
                        let selected = app.page == page;
                        let (resp, _) =
                            nav_row(ui, &t, page.title(), Some(icon), None, RowStyle { selected, active: false });
                        if app.onboarding.nav_page() == Some(page) {
                            app.onboarding.set_nav_rect(resp.rect);
                        }
                        if resp.clicked() && !selected {
                            act = Some(NavAct::Go(page));
                        }
                    }
                    ui.add_space(10.0);
                    ui.spacing_mut().item_spacing.y = 8.0;
                    // A2: the window never needs administrator rights itself.
                    // Started elevated anyway: say so. Otherwise, while the
                    // administrator helper runs, show it and offer to end it.
                    if util::is_admin() {
                        widgets::dot_pill(ui, &t, "Administrator", t.warning).on_hover_text(
                            "Warden was started as administrator. It doesn't need to be: when a change needs \
                             administrator permission, Windows asks for it then.",
                        );
                    } else if crate::elevated::helper_active() {
                        widgets::dot_pill(ui, &t, "Admin permission active", t.success)
                            .on_hover_text(crate::elevated::ASKS_ONCE);
                        // Not while an action runs: the helper is doing it.
                        let r = ui
                            .add_enabled(
                                app.busy.is_none(),
                                widgets::secondary_button(&t, "End admin permission")
                                    .min_size(vec2(ui.available_width(), 28.0)),
                            )
                            .on_hover_text("Close Warden's administrator helper now. Windows asks again next time.")
                            .on_disabled_hover_text("Wait for the current action to finish");
                        if r.clicked() {
                            crate::helper::client::end();
                        }
                    }
                    ui.label(RichText::new(format!("Warden v{APP_VERSION}")).size(11.5).color(t.text_muted));
                });

            // A solid bar takes its own space, so it never covers the chevrons.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            ui.spacing_mut().scroll.bar_width = 4.0;
            ui.spacing_mut().scroll.bar_inner_margin = 2.0;
            ui.spacing_mut().scroll.bar_outer_margin = 0.0;
            egui::ScrollArea::vertical().id_salt("nav_scroll").auto_shrink([false, false]).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let current = app.page.group();
                for g in Group::ALL {
                    let pages = g.pages();
                    let active = current == Some(g);
                    let single = pages.len() == 1;
                    let open = !single && app.group_expanded(g);
                    if g != Group::Overview {
                        ui.add_space(2.0);
                    }
                    // A category's row is "selected" only when the page on screen is
                    // hidden inside it (closed) or is its only page.
                    let style = RowStyle { selected: active && (single || !open), active };
                    let (resp, chevron) =
                        nav_row(ui, &t, g.title(), Some(icons::Icon::of_group(g)), (!single).then_some(open), style);
                    let parent = resp.id;
                    if let Some(p) = app.onboarding.nav_page() {
                        if p.group() == Some(g) && !open {
                            app.onboarding.set_nav_rect(resp.rect);
                        }
                    }
                    if !single {
                        claim_horizontal_arrows(ui, &resp);
                        if resp.has_focus() {
                            if ui.input(|i| i.key_pressed(egui::Key::ArrowRight)) && !open {
                                act = Some(NavAct::Open(g, true));
                            } else if ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) && open {
                                act = Some(NavAct::Open(g, false));
                            }
                        }
                    }
                    if chevron {
                        act = Some(NavAct::Toggle(g));
                    } else if resp.clicked() && app.page != g.landing() && !(active && single) {
                        act = Some(NavAct::Go(g.landing()));
                    }
                    if open {
                        for &page in pages {
                            let selected = app.page == page;
                            let (r, _) =
                                nav_row(ui, &t, page.nav_label(), None, None, RowStyle { selected, active: false });
                            if page.nav_label() != page.title() {
                                r.clone().on_hover_text(page.title());
                            }
                            claim_horizontal_arrows(ui, &r);
                            if r.has_focus() && ui.input(|i| i.key_pressed(egui::Key::ArrowLeft)) {
                                act = Some(NavAct::FocusParent(parent));
                            }
                            if app.onboarding.nav_page() == Some(page) {
                                app.onboarding.set_nav_rect(r.rect);
                            }
                            if r.clicked() && !selected {
                                act = Some(NavAct::Go(page));
                            }
                        }
                    }
                }
            });

            match act {
                None => {}
                Some(NavAct::Go(p)) => app.go_to(p),
                Some(NavAct::Toggle(g)) => app.toggle_group(g),
                Some(NavAct::Open(g, want)) => {
                    if app.group_expanded(g) != want {
                        app.toggle_group(g);
                    }
                }
                Some(NavAct::FocusParent(id)) => ui.memory_mut(|m| m.request_focus(id)),
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_page_is_reachable_exactly_once() {
        let mut listed: Vec<Page> = Group::ALL.iter().flat_map(|g| g.pages().iter().copied()).collect();
        listed.extend(Page::GLOBAL);
        assert_eq!(listed.len(), Page::ALL.len());
        for p in Page::ALL {
            assert_eq!(listed.iter().filter(|x| **x == p).count(), 1, "{p:?}");
        }
    }

    #[test]
    fn pages_know_their_category() {
        for g in Group::ALL {
            assert!(!g.pages().is_empty(), "{g:?}");
            for p in g.pages() {
                assert_eq!(p.group(), Some(g));
            }
            assert_eq!(g.landing(), g.pages()[0]);
        }
        for p in Page::GLOBAL {
            assert_eq!(p.group(), None);
        }
        // Category ids are unique (they are saved in settings).
        let ids: std::collections::HashSet<_> = Group::ALL.iter().map(|g| g.id()).collect();
        assert_eq!(ids.len(), Group::ALL.len());
    }
}
