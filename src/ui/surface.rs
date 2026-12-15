//! Painted surfaces with a little depth: a restrained vertical gradient, a
//! one-pixel top highlight and a soft shadow. Colours come in as arguments, so
//! the setup window shares this file with the app (`#[path]` include).
//!
//! The gradients are two 1x64 ramps uploaded once as textures; a rounded rect
//! drawn with one of them multiplies the ramp by its fill colour. No extra
//! dependencies and nothing per frame beyond a textured rect.

use std::sync::OnceLock;

use eframe::egui::{
    self, epaint::RectShape, pos2, Color32, ColorImage, CornerRadius, Rect, Shape, Stroke, StrokeKind, TextureHandle,
    TextureId, TextureOptions,
};

static SHADE: OnceLock<TextureId> = OnceLock::new();
static FADE: OnceLock<TextureId> = OnceLock::new();
static GLOW: OnceLock<TextureId> = OnceLock::new();

const RAMP: usize = 64;
const GLOW_SIZE: usize = 256;
/// How much darker the bottom of a shaded surface is than its top.
const SHADE_DEPTH: f32 = 0.07;

/// Upload the ramps. Keep the returned handles alive for as long as the window
/// is open (dropping them frees the textures).
pub fn init(ctx: &egui::Context) -> [TextureHandle; 3] {
    let ramp = |f: &dyn Fn(f32) -> Color32| -> ColorImage {
        let pixels = (0..RAMP).map(|i| f(i as f32 / (RAMP - 1) as f32)).collect();
        ColorImage { size: [1, RAMP], pixels }
    };
    let shade = ramp(&|y| {
        let v = (255.0 * (1.0 - SHADE_DEPTH * y)).round() as u8;
        Color32::from_rgb(v, v, v)
    });
    // Ease-out: most of the wash sits near the top.
    let fade = ramp(&|y| Color32::from_white_alpha((255.0 * (1.0 - y).powi(2)).round() as u8));
    // Soft round light: a Gaussian falloff rescaled to reach exactly zero at
    // the rim, so no edge ever shows. 256x256 (once, 256 KB) so a light
    // stretched across the window stays smooth.
    let n = GLOW_SIZE;
    let glow = ColorImage {
        size: [n, n],
        pixels: (0..n * n)
            .map(|i| {
                let (x, y) = ((i % n) as f32 + 0.5, (i / n) as f32 + 0.5);
                let d = ((x / n as f32 - 0.5).hypot(y / n as f32 - 0.5) * 2.0).min(1.0);
                let a = ((-4.0 * d * d).exp() - (-4.0f32).exp()) / (1.0 - (-4.0f32).exp());
                Color32::from_white_alpha((255.0 * a).round() as u8)
            })
            .collect(),
    };
    let shade = ctx.load_texture("warden-shade", shade, TextureOptions::LINEAR);
    let fade = ctx.load_texture("warden-fade", fade, TextureOptions::LINEAR);
    let glow = ctx.load_texture("warden-glow", glow, TextureOptions::LINEAR);
    let _ = SHADE.set(shade.id());
    let _ = FADE.set(fade.id());
    let _ = GLOW.set(glow.id());
    [shade, fade, glow]
}

fn full_uv() -> Rect {
    Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0))
}

/// Rounded rect whose `fill` darkens slightly towards the bottom. Plain fill
/// if the ramps were never uploaded. The border is a separate untextured
/// shape: epaint puts a textured rect's stroke in the same mesh as plain
/// colour, which samples the ramp (and fails a debug assertion in epaint).
pub fn shaded_rect(rect: Rect, radius: u8, fill: Color32, stroke: Stroke) -> Shape {
    let Some(id) = SHADE.get() else {
        return flat_rect(rect, radius, fill, stroke);
    };
    let body = RectShape::new(rect, CornerRadius::same(radius), fill, Stroke::NONE, StrokeKind::Inside)
        .with_texture(*id, full_uv());
    if stroke.is_empty() {
        return Shape::Rect(body);
    }
    let border = RectShape::new(rect, CornerRadius::same(radius), Color32::TRANSPARENT, stroke, StrokeKind::Inside);
    Shape::Vec(vec![Shape::Rect(body), Shape::Rect(border)])
}

/// Flat rounded rect (for pressed states and anything that should sit flat).
pub fn flat_rect(rect: Rect, radius: u8, fill: Color32, stroke: Stroke) -> Shape {
    Shape::Rect(RectShape::new(rect, CornerRadius::same(radius), fill, stroke, StrokeKind::Inside))
}

/// One-pixel highlight just inside the top border, between the corner arcs.
pub fn top_highlight(rect: Rect, radius: u8, color: Color32) -> Shape {
    let r = radius as f32;
    let y = rect.top() + 1.5;
    Shape::line_segment([pos2(rect.left() + r, y), pos2(rect.right() - r, y)], Stroke::new(1.0_f32, color))
}

/// Rect filled with `color` fading to transparent towards the bottom, with
/// `corner` rounding (pass the rounding of the surface it lies on, so it never
/// shows a square corner past a rounded one).
pub fn fade_rect(rect: Rect, corner: CornerRadius, color: Color32) -> Shape {
    let mut s = RectShape::filled(rect, corner, color);
    match FADE.get() {
        Some(id) => s = s.with_texture(*id, full_uv()),
        None => return Shape::Noop,
    }
    Shape::Rect(s)
}

/// Soft round light of `color` (premultiplied) filling `rect` as an ellipse.
/// Nothing if the ramps were never uploaded.
pub fn glow_rect(rect: Rect, color: Color32) -> Shape {
    match GLOW.get() {
        Some(id) => Shape::Rect(RectShape::filled(rect, CornerRadius::ZERO, color).with_texture(*id, full_uv())),
        None => Shape::Noop,
    }
}

/// The window's ambient light: one wide, faint glow of `color` centred a
/// little above the middle of `screen` (below a title bar of `title_h`), larger
/// than the window so its fade never shows an edge. Shared by the splash, the
/// app's base layer and the installer so all three are lit the same way.
pub fn ambient_light(screen: Rect, title_h: f32, color: Color32) -> Shape {
    let (w, h) = (screen.width(), screen.height());
    let centre = screen.center() + egui::vec2(0.0, title_h / 2.0 - h * 0.06);
    glow_rect(Rect::from_center_size(centre, egui::vec2(w * 1.5, h * 1.6)), color.gamma_multiply(0.75))
}
