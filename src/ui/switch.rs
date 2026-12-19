//! Reusable animated pill switch.
//!
//! A compact, fully rounded on/off switch whose colours come exclusively from
//! the active [`Theme`] (so it follows all built-in themes and custom accents).
//!
//! * The thumb slides with a ~170 ms cubic ease-out; the track cross-fades.
//!   Settings > Motion decides whether it animates: "Follow Windows" (default)
//!   uses Windows' "Show animations" setting (SPI_GETCLIENTAREAANIMATION),
//!   "On" always animates, "Reduced" never does. Without animation the switch
//!   jumps instantly and the pending pulse becomes static.
//! * `pending` never shows success optimistically: the thumb stays on the side
//!   of the currently *verified* state, the track dims and the thumb pulses
//!   until the caller reports the new verified state.
//! * Keyboard: the widget senses clicks and is focusable, so egui turns
//!   Space / Enter on the focused switch into a click (`Response::clicked`).
//! * Accessibility: exposed as a checkbox with the given label and on state.

use std::sync::OnceLock;

use eframe::egui::{
    self, pos2, vec2, Color32, CornerRadius, Id, Painter, Pos2, Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use super::theme::{mix, Theme};
use crate::settings::Motion;

/// Track size in points.
pub(in crate::ui) const TRACK_SIZE: Vec2 = vec2(36.0, 20.0);
/// Thumb diameter in points.
const THUMB_DIAMETER: f32 = 14.0;
/// Slide / cross-fade duration in seconds.
const ANIM_SECS: f32 = 0.17;
/// Fade time of hover and error outlines.
const FADE_SECS: f32 = 0.12;
/// Period of the pending pulse in seconds.
const PULSE_PERIOD: f64 = 1.2;
/// Opacity multiplier for a disabled switch.
const DISABLED_OPACITY: f32 = 0.45;
/// Opacity multiplier for the track while an operation is pending.
const PENDING_TRACK_OPACITY: f32 = 0.6;

/// Builder for [`pill_switch`].
#[derive(Clone, Copy, Debug)]
pub(in crate::ui) struct PillSwitch<'a> {
    on: bool,
    pending: Option<bool>,
    enabled: bool,
    label: &'a str,
    error: bool,
}

impl<'a> PillSwitch<'a> {
    /// `on` is the current *verified* state; `label` is the accessible name.
    pub(in crate::ui) fn new(on: bool, label: &'a str) -> Self {
        PillSwitch { on, pending: None, enabled: true, label, error: false }
    }

    /// Target state of an operation that is still running (`None` = idle).
    pub(in crate::ui) fn pending(mut self, target: Option<bool>) -> Self {
        self.pending = target;
        self
    }

    pub(in crate::ui) fn enabled(mut self, enabled: bool) -> Self {
        self.enabled = enabled;
        self
    }

    /// Draws a danger-coloured outline (fades in/out as the flag changes).
    pub(in crate::ui) fn error(mut self, error: bool) -> Self {
        self.error = error;
        self
    }
}

/// Renders the switch. Check `.clicked()` on the result to toggle.
pub(in crate::ui) fn pill_switch(ui: &mut Ui, t: &Theme, s: PillSwitch<'_>) -> Response {
    ui.scope(|ui| {
        if !s.enabled {
            // Denies interaction and enables `on_disabled_hover_text`. Painting
            // below uses a fresh painter so the dimming is our own, not egui's
            // grey fade.
            ui.disable();
        }
        let (rect, response) = ui.allocate_exact_size(TRACK_SIZE, Sense::click());
        response.widget_info(|| egui::WidgetInfo::selected(egui::WidgetType::Checkbox, s.enabled, s.on, s.label));
        if ui.is_rect_visible(rect) {
            paint(ui, t, &s, rect, &response);
        }
        if s.enabled {
            response.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            response
        }
    })
    .inner
}

fn paint(ui: &Ui, t: &Theme, s: &PillSwitch<'_>, rect: Rect, response: &Response) {
    let ctx = ui.ctx();
    let id = response.id;
    let motion = animations_enabled();
    let anim = |secs: f32| if motion { secs } else { 0.0 };

    let (target, busy) = visual_state(s.on, s.pending);
    let pos = ctx.animate_bool_with_time_and_easing(id.with("pos"), target, anim(ANIM_SECS), ease_out_cubic);
    let interactive = s.enabled && !busy;
    let hover = ctx.animate_bool_with_time(id.with("hover"), interactive && response.hovered(), anim(FADE_SECS));
    let error = ctx.animate_bool_with_time(id.with("error"), s.error, anim(FADE_SECS));

    let c = colors(t, pos, hover);

    // Overall opacity: disabled dims everything; pending dims the track and
    // pulses the thumb.
    let (track_alpha, thumb_alpha) = if busy {
        let pulse = if motion {
            animation_frame(ctx);
            pulse_alpha(ui.input(|i| i.time))
        } else {
            0.6
        };
        (PENDING_TRACK_OPACITY, pulse)
    } else if !s.enabled {
        (DISABLED_OPACITY, DISABLED_OPACITY)
    } else {
        (1.0, 1.0)
    };

    let painter = Painter::new(ctx.clone(), ui.layer_id(), ui.clip_rect());
    let radius = CornerRadius::same((rect.height() / 2.0).round() as u8);

    let mut outline = c.outline;
    if error > 0.0 {
        outline = mix(outline, t.danger, error);
    }
    painter.rect(
        rect,
        radius,
        c.track.gamma_multiply(track_alpha),
        Stroke::new(1.0_f32, outline.gamma_multiply(track_alpha.max(error))),
        StrokeKind::Inside,
    );

    // A soft contact shadow under the thumb. (No highlight line on the track:
    // on a capsule it read as a stray line along the top edge.)
    let center = thumb_center(rect, pos);
    let shadow = Color32::from_black_alpha(if t.is_light { 40 } else { 70 }).gamma_multiply(thumb_alpha);
    painter.circle_filled(center + egui::vec2(0.0, 0.8), THUMB_DIAMETER / 2.0 + 0.6, shadow);
    painter.circle_filled(center, THUMB_DIAMETER / 2.0, c.thumb.gamma_multiply(thumb_alpha));

    if response.has_focus() {
        let ring = rect.expand(2.5);
        let ring_radius = CornerRadius::same((ring.height() / 2.0).round() as u8);
        painter.rect_stroke(ring, ring_radius, Stroke::new(1.5_f32, t.accent_ink), StrokeKind::Outside);
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Cubic ease-out: fast start, gentle stop, no overshoot.
pub(in crate::ui) fn ease_out_cubic(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

/// Where the thumb should rest and whether the switch is busy.
///
/// While an operation is pending the thumb stays on the side of the *current
/// verified* state (never optimistic); the caller flips `on` only once the new
/// state has been confirmed.
pub(in crate::ui) fn visual_state(on: bool, pending: Option<bool>) -> (bool, bool) {
    (on, pending.is_some())
}

/// Centre of the thumb for an animated position `pos` (0 = off, 1 = on).
pub(in crate::ui) fn thumb_center(track: Rect, pos: f32) -> Pos2 {
    let inset = (track.height() - THUMB_DIAMETER) / 2.0 + THUMB_DIAMETER / 2.0;
    let left = track.left() + inset;
    let right = track.right() - inset;
    pos2(left + (right - left) * pos.clamp(0.0, 1.0), track.center().y)
}

/// Opacity of the pulsing thumb while pending: smooth 0.45..=1.0 cycle.
pub(in crate::ui) fn pulse_alpha(time: f64) -> f32 {
    let phase = (time / PULSE_PERIOD).fract() as f32 * std::f32::consts::TAU;
    0.45 + 0.55 * (0.5 + 0.5 * phase.cos())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(in crate::ui) struct SwitchColors {
    pub track: Color32,
    pub outline: Color32,
    pub thumb: Color32,
}

/// Track / outline / thumb colours for animated position `pos` and hover
/// amount `hover` (both 0..=1). Theme tokens only.
pub(in crate::ui) fn colors(t: &Theme, pos: f32, hover: f32) -> SwitchColors {
    let pos = pos.clamp(0.0, 1.0);
    let hover = hover.clamp(0.0, 1.0);
    // Hover nudges surfaces slightly towards the text colour (lighter on dark
    // themes, darker on Light): subtle, no glow.
    let off_track = mix(t.elevated, t.text, 0.06 * hover);
    let off_outline = mix(t.control_border(), t.text, 0.25 * hover);
    let on_track = mix(t.accent, t.text, 0.10 * hover);
    SwitchColors {
        track: mix(off_track, on_track, pos),
        outline: mix(off_outline, on_track, pos),
        thumb: mix(t.text_muted, t.on_accent, pos),
    }
}

/// Where the Motion and Performance Mode preferences live: process-wide in the
/// app. Tests run in parallel and the headless UI tests build whole apps, which
/// set both at start-up, so in a test build each thread has its own.
#[cfg(not(test))]
mod prefs {
    use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
    static MOTION: AtomicU8 = AtomicU8::new(0);
    static PERFORMANCE: AtomicBool = AtomicBool::new(false);
    pub fn set_motion(code: u8) {
        MOTION.store(code, Ordering::Relaxed);
    }
    pub fn motion() -> u8 {
        MOTION.load(Ordering::Relaxed)
    }
    pub fn set_performance(on: bool) {
        PERFORMANCE.store(on, Ordering::Relaxed);
    }
    pub fn performance() -> bool {
        PERFORMANCE.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod prefs {
    use std::cell::Cell;
    thread_local! {
        static MOTION: Cell<u8> = const { Cell::new(0) };
        static PERFORMANCE: Cell<bool> = const { Cell::new(false) };
    }
    pub fn set_motion(code: u8) {
        MOTION.with(|c| c.set(code));
    }
    pub fn motion() -> u8 {
        MOTION.with(|c| c.get())
    }
    pub fn set_performance(on: bool) {
        PERFORMANCE.with(|c| c.set(on));
    }
    pub fn performance() -> bool {
        PERFORMANCE.with(|c| c.get())
    }
}

fn motion_code(m: Motion) -> u8 {
    match m {
        Motion::FollowWindows => 0,
        Motion::On => 1,
        Motion::Reduced => 2,
    }
}

/// Apply the Motion preference to every switch (call at start-up and when
/// the setting changes).
pub(in crate::ui) fn set_motion(m: Motion) {
    prefs::set_motion(motion_code(m));
}

/// Current Motion preference.
pub(in crate::ui) fn motion() -> Motion {
    match prefs::motion() {
        1 => Motion::On,
        2 => Motion::Reduced,
        _ => Motion::FollowWindows,
    }
}

/// Apply Performance Mode (Settings > Appearance) to every animated control
/// (start-up and on change).
pub(in crate::ui) fn set_performance_mode(on: bool) {
    prefs::set_performance(on);
}

/// Performance Mode is on: no animation and as few repaints as possible.
pub(in crate::ui) fn performance_mode() -> bool {
    prefs::performance()
}

/// Whether anything animates: off in Performance Mode, otherwise the Motion
/// preference, resolved against Windows' "Show animations" setting for
/// "Follow Windows".
pub(in crate::ui) fn animations_enabled() -> bool {
    !performance_mode() && motion().animate(windows_animations())
}

/// Ask for the next frame of a running animation. Capped at about 60 frames
/// a second: on a high-refresh display an uncapped request repaints at the
/// display rate (500 times a second on a 500 Hz monitor) for no visible gain.
/// Without motion, a slow 4 Hz tick for indicators that must still move.
pub(in crate::ui) fn animation_frame(ctx: &egui::Context) {
    let ms = if animations_enabled() { 16 } else { 250 };
    ctx.request_repaint_after(std::time::Duration::from_millis(ms));
}

/// Whether Windows "Show animations in Windows" is on. Read once.
fn windows_animations() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(read_client_area_animation)
}

#[cfg(windows)]
fn read_client_area_animation() -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};
    let mut value: windows_sys::Win32::Foundation::BOOL = 1;
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes a single BOOL to pvParam.
    let ok = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, (&mut value as *mut i32).cast(), 0) };
    // If the query fails, keep animations (the egui default).
    ok == 0 || value != 0
}

#[cfg(not(windows))]
fn read_client_area_animation() -> bool {
    true
}

/// Stable id helper for callers that want per-switch state in egui memory.
pub(in crate::ui) fn switch_state_id(key: &str) -> Id {
    Id::new(("warden_switch_state", key))
}

// ---------------------------------------------------------------------------
// Caption beside a switch
// ---------------------------------------------------------------------------

/// How a switch caption is shown in its fixed area.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum CaptionMode {
    /// Fits: drawn as is, never animated.
    Static,
    /// Too long, pointer over it, animations on: clipped at both edges and
    /// scrolled slowly while the pointer stays.
    Scroll,
    /// Too long and at rest (no pointer, or Motion reduced or Performance
    /// Mode): cut with an ellipsis and never repainted; the full text is in a
    /// tooltip.
    Ellipsis,
}

/// Pure: how a caption `text_w` wide is shown in an area `area_w` wide. Only
/// a hovered caption with animations on ever moves.
pub(in crate::ui) fn caption_mode(text_w: f32, area_w: f32, animate: bool, hovered: bool) -> CaptionMode {
    if text_w <= area_w + 0.5 {
        CaptionMode::Static
    } else if animate && hovered {
        CaptionMode::Scroll
    } else {
        CaptionMode::Ellipsis
    }
}

/// Seconds the caption rests at each end before it moves.
const CAPTION_PAUSE: f64 = 1.6;
/// Scroll speed in points per second (slow enough to read).
const CAPTION_SPEED: f64 = 24.0;
/// Repaint interval while a caption moves (25 frames per second).
const CAPTION_FRAME: f64 = 0.04;

/// Pure: how far a caption that is `overflow` points too wide is scrolled at
/// `time` seconds, and how long until it next needs a repaint. One cycle:
/// rest at the start, scroll to show the end, rest, scroll back.
pub(in crate::ui) fn caption_offset(overflow: f32, time: f64) -> (f32, f64) {
    let travel = overflow.max(0.0) as f64 / CAPTION_SPEED;
    let cycle = 2.0 * (CAPTION_PAUSE + travel);
    let t = time.rem_euclid(cycle);
    let o = overflow as f64;
    let (offset, wait) = if t < CAPTION_PAUSE {
        (0.0, CAPTION_PAUSE - t)
    } else if t < CAPTION_PAUSE + travel {
        ((t - CAPTION_PAUSE) * CAPTION_SPEED, CAPTION_FRAME)
    } else if t < 2.0 * CAPTION_PAUSE + travel {
        (o, 2.0 * CAPTION_PAUSE + travel - t)
    } else {
        (o - (t - 2.0 * CAPTION_PAUSE - travel) * CAPTION_SPEED, CAPTION_FRAME)
    };
    (offset.clamp(0.0, o) as f32, wait.max(CAPTION_FRAME))
}

/// The muted caption beside a switch ("Background recording off"). It takes
/// all the width left in its cell, a fixed area the table allocates, so the
/// columns stay aligned. Text that fits sits next to the switch and never
/// moves. Longer text rests cut with an ellipsis and costs no frames. While
/// the pointer is over it, it scrolls slowly (rest, scroll to the end, rest,
/// back), starting again from the rest each time the pointer arrives; with
/// animations off it keeps the ellipsis. The full text is always on hover
/// when it doesn't fit.
pub(in crate::ui) fn caption(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    let font = egui::FontId::proportional(super::widgets::NOTE_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font.clone(), t.text_muted);
    let area_w = ui.available_width().max(0.0);
    let h = galley.size().y;
    let (rect, resp) = ui.allocate_exact_size(vec2(area_w, h), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
    // When the pointer arrived: the scroll is timed from then, so it always
    // starts with the rest at the start. Forgotten when the pointer leaves.
    let since_id = resp.id.with("caption_hover_since");
    let scrolling = ui.data(|d| d.get_temp::<f64>(since_id).is_some());
    // A scroll starts on a real hover (nothing on top of the caption). Once it
    // runs, it lasts while the pointer stays inside, so the caption's own
    // tooltip appearing over the pointer doesn't restart it.
    let hovered =
        resp.hovered() || (scrolling && ui.input(|i| i.pointer.hover_pos()).is_some_and(|p| rect.contains(p)));
    let mode = caption_mode(galley.size().x, area_w, animations_enabled(), hovered);
    let now = ui.input(|i| i.time);
    let since = if mode == CaptionMode::Scroll {
        ui.data_mut(|d| *d.get_temp_mut_or(since_id, now))
    } else {
        ui.data_mut(|d| d.remove::<f64>(since_id));
        now
    };
    if ui.is_rect_visible(rect) {
        let p = ui.painter_at(rect);
        let y = rect.top();
        match mode {
            CaptionMode::Static => {
                p.galley(pos2(rect.right() - galley.size().x, y), galley, t.text_muted);
            }
            CaptionMode::Scroll => {
                let overflow = galley.size().x - area_w;
                let (offset, wait) = caption_offset(overflow, now - since);
                p.galley(pos2(rect.left() - offset, y), galley, t.text_muted);
                ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait));
            }
            CaptionMode::Ellipsis => {
                let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, t.text_muted);
                job.wrap = egui::text::TextWrapping {
                    max_width: area_w,
                    max_rows: 1,
                    break_anywhere: true,
                    overflow_character: Some('…'),
                };
                let cut = ui.fonts(|f| f.layout_job(job));
                p.galley(pos2(rect.right() - cut.size().x, y), cut, t.text_muted);
            }
        }
    }
    if mode == CaptionMode::Static {
        resp
    } else {
        resp.on_hover_text(text)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::{contrast_ratio, ThemeId, ACCENT_PRESETS};

    #[test]
    fn caption_is_static_or_ellipsis_and_scrolls_only_on_hover() {
        for (animate, hovered) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(caption_mode(80.0, 120.0, animate, hovered), CaptionMode::Static, "fits: never moves");
        }
        assert_eq!(caption_mode(120.3, 120.0, true, true), CaptionMode::Static, "sub-pixel rounding still fits");
        assert_eq!(caption_mode(150.0, 120.0, true, false), CaptionMode::Ellipsis, "too long, no hover");
        assert_eq!(caption_mode(150.0, 120.0, false, false), CaptionMode::Ellipsis, "too long, no hover, motion off");
        assert_eq!(caption_mode(150.0, 120.0, true, true), CaptionMode::Scroll, "too long, hover, motion on");
        assert_eq!(caption_mode(150.0, 120.0, false, true), CaptionMode::Ellipsis, "too long, hover, motion off");
    }

    const LONG_CAPTION: &str = "Background recording off, and then a good many more words";

    /// One headless frame of a caption in a 60 pt area at `time`, with the
    /// pointer moved to `pointer` (None: no input, the pointer stays where it
    /// was). Returns (the painted glyphs, their left x, whether the frame
    /// asked for another one soon).
    fn caption_frame(ctx: &egui::Context, time: f64, pointer: Option<Pos2>) -> (String, f32, bool) {
        let t = Theme::build(ThemeId::Oled, None);
        let mut input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
            ..Default::default()
        };
        if let Some(p) = pointer {
            input.events.push(egui::Event::PointerMoved(p));
        }
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.allocate_ui(vec2(60.0, 30.0), |ui| {
                    ui.set_width(60.0);
                    caption(ui, &t, LONG_CAPTION);
                });
            });
        });
        let (text, x) = out
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Text(s) => {
                    Some((s.galley.rows.iter().flat_map(|r| r.glyphs.iter().map(|g| g.chr)).collect(), s.pos.x))
                }
                _ => None,
            })
            .expect("caption painted");
        let soon = out.viewport_output.values().any(|v| v.repaint_delay < std::time::Duration::from_secs(5));
        (text, x, soon)
    }

    /// Inside the caption's area at the panel's top-left corner.
    const OVER_CAPTION: Pos2 = Pos2::new(30.0, 14.0);

    /// What a long caption does with the current Motion setting.
    struct HoverRun {
        /// Painted glyphs at rest, before the pointer arrives.
        rest: String,
        /// Painted glyphs while hovered.
        hovered: String,
        /// How far the text moved left between the start of the hover and
        /// two seconds later (past the 1.6 s rest).
        moved: f32,
        /// Whether a hovered frame with no new input asked for another.
        hover_soon: bool,
        /// Painted glyphs after the pointer leaves.
        after: String,
    }

    fn caption_hover_run() -> HoverRun {
        let ctx = egui::Context::default();
        for k in 0..3 {
            caption_frame(&ctx, k as f64 * 0.1, None);
        }
        let (rest, _, rest_soon) = caption_frame(&ctx, 0.3, None);
        assert!(!rest_soon, "a caption at rest must not ask for frames");
        let (_, x0, _) = caption_frame(&ctx, 0.4, Some(OVER_CAPTION));
        let (hovered, _, hover_soon) = caption_frame(&ctx, 0.5, None);
        let (_, x1, _) = caption_frame(&ctx, 2.4, None);
        let (after, _, _) = caption_frame(&ctx, 2.5, Some(Pos2::new(300.0, 150.0)));
        HoverRun { rest, hovered, moved: x0 - x1, hover_soon, after }
    }

    #[test]
    fn long_caption_at_rest_is_an_ellipsis_and_never_repaints() {
        let ctx = egui::Context::default();
        for k in 0..6 {
            let (text, _, soon) = caption_frame(&ctx, k as f64 * 0.5, None);
            assert!(text.ends_with('…'), "cut with an ellipsis: {text}");
            if k >= 2 {
                assert!(!soon, "frame {k}: a resting caption must not ask for frames");
            }
        }
    }

    #[test]
    fn caption_scroll_rests_at_both_ends_and_repaints_slowly() {
        let overflow = 24.0; // one second of travel
                             // Rests at the start: no frames until the pause ends.
        let (o, wait) = caption_offset(overflow, 0.5);
        assert_eq!(o, 0.0);
        assert!((wait - (CAPTION_PAUSE - 0.5)).abs() < 1e-6, "{wait}");
        // Moving: at most 25 frames per second.
        let (o, wait) = caption_offset(overflow, CAPTION_PAUSE + 0.5);
        assert!((o - 12.0).abs() < 0.01, "{o}");
        assert!(wait >= 0.04 - 1e-9);
        // Rests at the end, showing the end of the text.
        let (o, _) = caption_offset(overflow, CAPTION_PAUSE + 1.0 + 0.3);
        assert_eq!(o, overflow);
        // Back to the start, then the cycle repeats.
        let (o, _) = caption_offset(overflow, 2.0 * CAPTION_PAUSE + 1.5);
        assert!((o - 12.0).abs() < 0.01, "{o}");
        let cycle = 2.0 * (CAPTION_PAUSE + 1.0);
        assert_eq!(caption_offset(overflow, cycle + 0.2).0, 0.0);
        for i in 0..400 {
            let (o, w) = caption_offset(overflow, i as f64 * 0.037);
            assert!((0.0..=overflow).contains(&o) && w >= CAPTION_FRAME - 1e-9);
        }
    }

    #[test]
    fn easing_endpoints_and_monotonic() {
        assert_eq!(ease_out_cubic(0.0), 0.0);
        assert_eq!(ease_out_cubic(1.0), 1.0);
        assert_eq!(ease_out_cubic(-1.0), 0.0);
        assert_eq!(ease_out_cubic(2.0), 1.0);
        let mut prev = 0.0;
        for i in 1..=100 {
            let v = ease_out_cubic(i as f32 / 100.0);
            assert!(v >= prev, "not monotonic at {i}");
            assert!(v <= 1.0, "overshoot at {i}");
            prev = v;
        }
        // Ease-out: ahead of linear in the middle.
        assert!(ease_out_cubic(0.5) > 0.5);
    }

    #[test]
    fn pending_never_moves_thumb_to_target() {
        assert_eq!(visual_state(false, None), (false, false));
        assert_eq!(visual_state(true, None), (true, false));
        assert_eq!(visual_state(false, Some(true)), (false, true));
        assert_eq!(visual_state(true, Some(false)), (true, true));
    }

    #[test]
    fn thumb_geometry() {
        let track = Rect::from_min_size(pos2(100.0, 50.0), TRACK_SIZE);
        let off = thumb_center(track, 0.0);
        let on = thumb_center(track, 1.0);
        let r = THUMB_DIAMETER / 2.0;
        assert_eq!(off.y, track.center().y);
        // Same 3 pt inset on every side.
        assert!((off.x - r - track.left() - 3.0).abs() < 1e-4);
        assert!((track.right() - (on.x + r) - 3.0).abs() < 1e-4);
        let mid = thumb_center(track, 0.5);
        assert!((mid.x - track.center().x).abs() < 1e-4);
        assert_eq!(thumb_center(track, 5.0), on);
        assert_eq!(thumb_center(track, -1.0), off);
    }

    #[test]
    fn colours_come_from_tokens() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            let off = colors(&t, 0.0, 0.0);
            assert_eq!(off.track, t.elevated);
            assert_eq!(off.outline, t.control_border());
            assert_eq!(off.thumb, t.text_muted);
            let on = colors(&t, 1.0, 0.0);
            assert_eq!(on.track, t.accent);
            assert_eq!(on.thumb, t.on_accent);
            // Hover changes the surface but stays close to it.
            let hov = colors(&t, 0.0, 1.0);
            assert_ne!(hov.track, off.track);
        }
    }

    #[test]
    fn on_thumb_is_visible_for_all_accents() {
        for id in ThemeId::ALL {
            for (name, accent) in ACCENT_PRESETS {
                let t = Theme::build(id, Some(accent));
                let on = colors(&t, 1.0, 0.0);
                let c = contrast_ratio(on.thumb, on.track);
                assert!(c >= 4.5, "{} / {name}: thumb contrast {c:.2}", t.name);
            }
        }
    }

    /// One headless frame at `time` with the switch's verified state `on`;
    /// returns the x of the painted thumb centre.
    fn thumb_x(ctx: &egui::Context, time: f64, on: bool) -> f32 {
        let t = Theme::build(ThemeId::Oled, None);
        let input = egui::RawInput {
            time: Some(time),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(400.0, 200.0))),
            ..Default::default()
        };
        let out = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                pill_switch(ui, &t, PillSwitch::new(on, "Test switch"));
            });
        });
        out.shapes
            .iter()
            .find_map(|c| match &c.shape {
                egui::Shape::Circle(s) if (s.radius - THUMB_DIAMETER / 2.0).abs() < 1e-3 => Some(s.center.x),
                _ => None,
            })
            .expect("thumb painted")
    }

    /// Thumb x over time: two frames off, Windows confirms "on" at t = 0.1,
    /// then a frame every 20 ms, then one long after the animation.
    fn slide(m: Motion) -> Vec<f32> {
        set_motion(m);
        let ctx = egui::Context::default();
        let mut xs = vec![thumb_x(&ctx, 0.0, false), thumb_x(&ctx, 0.05, false)];
        for k in 0..=12 {
            xs.push(thumb_x(&ctx, 0.1 + k as f64 * 0.02, true));
        }
        xs.push(thumb_x(&ctx, 1.0, true));
        xs
    }

    // The only test that changes the process-wide Motion setting.
    #[test]
    fn motion_setting_controls_the_slide() {
        let on = slide(Motion::On);
        let reduced = slide(Motion::Reduced);
        // Long switch captions: scroll on hover with motion on only.
        set_motion(Motion::On);
        let caption_on = caption_hover_run();
        set_motion(Motion::Reduced);
        let caption_reduced = caption_hover_run();
        set_motion(Motion::FollowWindows);

        let c = caption_on;
        assert!(c.rest.ends_with('…'), "at rest: ellipsis ({})", c.rest);
        assert_eq!(c.hovered, LONG_CAPTION, "hovered, motion on: the whole text");
        assert!(c.moved > 5.0, "hovered, motion on: scrolls ({})", c.moved);
        assert!(c.hover_soon, "hovered, motion on: asks for the next scroll frame");
        assert!(c.after.ends_with('…'), "pointer left: back to the ellipsis ({})", c.after);
        let c = caption_reduced;
        assert!(c.rest.ends_with('…'), "reduced, at rest: ellipsis ({})", c.rest);
        assert!(c.hovered.ends_with('…'), "reduced, hovered: keeps the ellipsis ({})", c.hovered);
        assert_eq!(c.moved, 0.0, "reduced, hovered: never moves");

        let (off_x, on_x) = (on[0], *on.last().unwrap());
        assert!(on_x > off_x + 10.0, "thumb travels: {on:?}");
        assert_eq!(on[1], off_x, "no movement before confirmation");
        // Frames 20..140 ms after the toggle (inside the 170 ms): strictly
        // between the ends and moving forward.
        let during = &on[3..10];
        for (i, x) in during.iter().enumerate() {
            assert!(*x > off_x && *x < on_x, "frame {i} not mid-slide: {on:?}");
        }
        assert!(during.windows(2).all(|w| w[1] > w[0]), "monotonic: {on:?}");

        // Reduced: jumps straight to the confirmed side.
        assert_eq!(reduced[0], off_x);
        assert_eq!(reduced[1], off_x);
        assert!(reduced[2..].iter().all(|x| *x == on_x), "{reduced:?}");
    }

    #[test]
    fn motion_codes_round_trip() {
        // Pure mapping (does not touch the process-wide value).
        for m in Motion::ALL {
            assert_eq!(
                match motion_code(m) {
                    1 => Motion::On,
                    2 => Motion::Reduced,
                    _ => Motion::FollowWindows,
                },
                m
            );
        }
    }

    #[test]
    fn pulse_stays_in_range() {
        for i in 0..240 {
            let a = pulse_alpha(i as f64 * 0.01);
            assert!((0.45..=1.0).contains(&a), "{a}");
        }
    }
}
