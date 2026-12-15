//! Startup splash, drawn inside the main window below the title bar while the
//! initial read-only queries run, then faded out over the main UI.

use eframe::egui::{self, pos2, vec2, FontId, Frame, Id, LayerId, Order, Rect};

use super::chrome::TITLE_BAR_HEIGHT;
use super::theme::Theme;
use super::widgets::indeterminate_bar;
use super::{WardenApp, TAGLINE};

const LOGO_HEIGHT: f32 = 46.0;
/// Logo to tagline, and tagline to progress bar.
const LOGO_GAP: f32 = 22.0;
const BAR_GAP: f32 = 34.0;
const TAGLINE_SIZE: f32 = 14.5;
const BAR_WIDTH: f32 = 140.0;

/// Full splash (input goes nowhere but the title bar while it shows).
pub fn show(app: &WardenApp, ctx: &egui::Context) {
    let t = app.theme;
    // Transparent: the base layer and its light (chrome::backdrop) show through.
    egui::CentralPanel::default().frame(Frame::new()).show(ctx, |ui| {
        let rect = ui.max_rect();
        paint(ui.painter(), rect, &t, app.lockup.id(), 1.0, ui.input(|i| i.time));
    });
    // Animate the indeterminate bar (frame rate capped, see switch::animation_frame).
    super::switch::animation_frame(ctx);
}

/// The window's ambient light (same as chrome::backdrop), faded with the overlay.
fn light(painter: &egui::Painter, screen: Rect, t: &Theme, alpha: f32) {
    if t.glass {
        painter.add(super::surface::ambient_light(screen, TITLE_BAR_HEIGHT, t.glow().gamma_multiply(alpha)));
    }
}

/// Fading copy of the splash painted above the freshly shown main UI.
pub fn overlay(app: &WardenApp, ctx: &egui::Context, alpha: f32) {
    let t = app.theme;
    let screen = ctx.screen_rect();
    let rect = Rect::from_min_max(pos2(screen.left(), screen.top() + TITLE_BAR_HEIGHT), screen.max);
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("splash_fade")));
    painter.rect_filled(rect, 0.0, t.base().gamma_multiply(alpha));
    light(&painter, screen, &t, alpha);
    paint(&painter, rect, &t, app.lockup.id(), alpha, ctx.input(|i| i.time));
}

fn paint(painter: &egui::Painter, rect: Rect, t: &Theme, logo: egui::TextureId, alpha: f32, time: f64) {
    let [lw, lh] = crate::assets::LOCKUP_SIZE;
    let logo_w = LOGO_HEIGHT * lw as f32 / lh as f32;
    let block_h = LOGO_HEIGHT + LOGO_GAP + TAGLINE_SIZE + BAR_GAP + 2.0;
    // Optically centred: a little above the true centre.
    let top = rect.center().y - block_h / 2.0 - 12.0;
    let cx = rect.center().x;

    let logo_rect = Rect::from_min_size(pos2(cx - logo_w / 2.0, top), vec2(logo_w, LOGO_HEIGHT));
    painter.image(
        logo,
        logo_rect,
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)),
        t.logo_tint().gamma_multiply(alpha),
    );

    // A short accent rule between the mark and the tagline.
    let rule_y = logo_rect.bottom() + LOGO_GAP / 2.0;
    painter.hline((cx - 12.0)..=(cx + 12.0), rule_y, egui::Stroke::new(1.0_f32, t.accent.gamma_multiply(0.7 * alpha)));
    let tagline_y = logo_rect.bottom() + LOGO_GAP + TAGLINE_SIZE / 2.0;
    let mut job = egui::text::LayoutJob::default();
    job.append(
        TAGLINE,
        0.0,
        egui::TextFormat {
            font_id: FontId::proportional(TAGLINE_SIZE),
            color: t.text_muted.gamma_multiply(alpha),
            extra_letter_spacing: 0.4,
            ..Default::default()
        },
    );
    let g = painter.layout_job(job);
    painter.galley(pos2(cx - g.size().x / 2.0, tagline_y - g.size().y / 2.0), g, t.text_muted);

    let bar =
        Rect::from_min_size(pos2(cx - BAR_WIDTH / 2.0, tagline_y + TAGLINE_SIZE / 2.0 + BAR_GAP), vec2(BAR_WIDTH, 2.0));
    indeterminate_bar(painter, bar, t, time, alpha);
}
