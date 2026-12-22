//! Reusable, theme-driven building blocks. Every function takes the active
//! [`Theme`]; no colours are defined here.

use eframe::egui::{
    self, pos2, vec2, Align, Align2, Color32, CornerRadius, FontId, Frame, Layout, Margin, Rect, Response, RichText,
    Sense, Stroke, StrokeKind, Ui,
};

use super::surface;
use super::switch;
use super::theme::{mix, semibold, tokens, Theme};
use crate::tweaks::{Status, TweakClass};

/// Card padding: horizontal, vertical.
pub const CARD_PADDING: (i8, i8) = (14, 12);
/// Space above and below the rule that ends a section.
pub const SECTION_GAP: f32 = tokens::SP_M;
/// Distance from the end of a section's content to the next item (two gaps
/// and the 1 pt rule), used where the tour outlines a section.
pub const CARD_GAP: f32 = 2.0 * SECTION_GAP + 1.0;
pub const BUTTON_HEIGHT: f32 = 28.0;
/// Chips and small inline buttons.
pub const SMALL_HEIGHT: f32 = 24.0;

/// Type scale (body text is the theme's 14 pt `TextStyle::Body`).
/// Card titles and the names of tweak / adapter cards (semibold).
pub const TITLE_SIZE: f32 = tokens::TITLE;
/// Secondary text: notes, row details, "Label: text" lines.
pub const NOTE_SIZE: f32 = tokens::NOTE;
/// Table column headers and pill labels.
pub const CAPTION_SIZE: f32 = tokens::CAPTION;
/// Every loading spinner.
pub const SPINNER_SIZE: f32 = 14.0;

/// Overline text: section labels, metric captions, column headers.
pub fn overline_text(t: &Theme, text: &str) -> RichText {
    RichText::new(text.to_uppercase())
        .font(semibold(tokens::OVERLINE))
        .extra_letter_spacing(tokens::OVERLINE_TRACKING)
        .color(t.text_muted)
}

// ---------------------------------------------------------------------------
// Containers / text
// ---------------------------------------------------------------------------

/// A section of a page: open content (no box) followed by a hairline rule.
/// Hierarchy comes from type and spacing; boxes are kept for content that
/// really needs its own frame (see [`panel`]). Kept under its old name so
/// every page moved to the open layout at once.
pub fn card<R>(ui: &mut Ui, t: &Theme, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    let r = ui
        .vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 6.0;
            add_contents(ui)
        })
        .inner;
    ui.add_space(SECTION_GAP - ui.spacing().item_spacing.y);
    divider(ui, t);
    ui.add_space(SECTION_GAP - ui.spacing().item_spacing.y);
    r
}

/// Full-width hairline in the separator colour.
pub fn divider(ui: &mut Ui, t: &Theme) {
    divider_color(ui, t.separator());
}

/// Full-width hairline in `color` (for rules outside the content sheet).
pub fn divider_color(ui: &mut Ui, color: Color32) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 1.0), Sense::hover());
    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0_f32, color));
}

/// A framed inset well for content that genuinely needs its own container
/// (graphs, logs, result tables, editors): recessed fill, hairline border,
/// small radius. No shadow: it sits *in* the sheet, not above it.
pub fn panel<R>(ui: &mut Ui, t: &Theme, add_contents: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(t.well())
        .stroke(Stroke::new(1.0_f32, t.separator()))
        .corner_radius(tokens::R_PANEL)
        .inner_margin(Margin::symmetric(CARD_PADDING.0, CARD_PADDING.1))
        .show(ui, |ui| {
            // A panel always stacks its contents top to bottom, even when it
            // is placed inside a horizontal row (e.g. indented under a
            // finding's glyph); otherwise each line becomes a column and the
            // last ones are squeezed to one character wide.
            ui.vertical(|ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 6.0;
                add_contents(ui)
            })
            .inner
        })
        .inner
}

/// Card title styling, for places that need the `RichText` (truncating labels,
/// collapsing headers).
pub fn title_text(t: &Theme, text: impl Into<String>) -> RichText {
    RichText::new(text.into()).font(semibold(TITLE_SIZE)).color(t.text)
}

/// Title line inside a card.
pub fn card_title(ui: &mut Ui, t: &Theme, text: &str) {
    ui.label(title_text(t, text));
}

/// Header row of a card: `left` (title, tags) on the left, `right` laid out
/// right-to-left (primary action outermost). Fixed to the button height so
/// headers with switches, pills or buttons all line up the same way.
pub fn header_row(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, BUTTON_HEIGHT), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_height(BUTTON_HEIGHT);
        ui.spacing_mut().item_spacing.x = 8.0;
        left(ui);
        ui.with_layout(Layout::right_to_left(Align::Center), right);
    });
}

/// A list row with text that can be long (names the user typed): the buttons
/// on the right are placed first, so they always stay on screen, and `left`
/// gets the space that remains.
pub fn list_row(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, BUTTON_HEIGHT), Layout::right_to_left(Align::Center), |ui| {
        ui.set_min_height(BUTTON_HEIGHT);
        ui.spacing_mut().item_spacing.x = 8.0;
        right(ui);
        ui.with_layout(Layout::left_to_right(Align::Center), left);
    });
}

/// A name the user typed, on one line: at most `share` of the free width,
/// shortened with "…" (all of it on hover).
pub fn user_name(ui: &mut Ui, name: RichText, share: f32) -> Response {
    let max = ui.available_width() * share;
    ui.scope(|ui| {
        ui.set_max_width(max);
        ui.add(egui::Label::new(name).truncate())
    })
    .inner
}

/// Muted body text.
pub fn muted(ui: &mut Ui, t: &Theme, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text.into()).color(t.text_muted))
}

/// Small muted note.
pub fn note(ui: &mut Ui, t: &Theme, text: impl Into<String>) -> Response {
    ui.label(RichText::new(text.into()).size(NOTE_SIZE).color(t.text_muted))
}

/// "Label: text" line in note size; renders nothing for empty text.
pub fn labelled_line(ui: &mut Ui, t: &Theme, label: &str, text: &str) {
    let text = text.trim();
    if text.is_empty() {
        return;
    }
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        ui.label(RichText::new(format!("{label}:")).font(semibold(NOTE_SIZE)).color(t.text));
        ui.label(RichText::new(text).size(NOTE_SIZE).color(t.text_muted));
    });
}

/// Muted column header of a table grid.
pub fn column_header(ui: &mut Ui, t: &Theme, text: &str) {
    ui.add(egui::Label::new(overline_text(t, text)).truncate());
}

/// The one loading spinner (same size and colour everywhere): a quiet track
/// with a turning arc. With motion it turns smoothly (repainting while it
/// shows); without motion or in Performance Mode it steps four times a
/// second, so a long read costs 4 repaints a second instead of 60.
pub fn spinner(ui: &mut Ui, t: &Theme) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(SPINNER_SIZE, SPINNER_SIZE), Sense::hover());
    if !ui.is_rect_visible(rect) {
        return resp;
    }
    let time = ui.input(|i| i.time);
    let turn = if switch::animations_enabled() {
        switch::animation_frame(ui.ctx());
        time * 1.1
    } else {
        switch::animation_frame(ui.ctx());
        (time * 4.0).floor() / 8.0
    };
    let c = rect.center();
    let r = SPINNER_SIZE / 2.0 - 1.5;
    let p = ui.painter();
    p.circle_stroke(c, r, Stroke::new(1.6_f32, mix(t.sheet_solid(), t.text_muted, 0.3)));
    let start = (turn.fract() as f32) * std::f32::consts::TAU;
    let pts: Vec<egui::Pos2> = (0..=16)
        .map(|i| {
            let a = start + i as f32 / 16.0 * std::f32::consts::FRAC_PI_2 * 1.3;
            c + vec2(a.cos(), a.sin()) * r
        })
        .collect();
    p.add(egui::Shape::line(pts, Stroke::new(1.6_f32, t.text_muted)));
    resp
}

/// Spinner + muted "Reading …" line for content that is still loading.
pub fn loading_line(ui: &mut Ui, t: &Theme, text: &str) {
    ui.horizontal(|ui| {
        spinner(ui, t);
        muted(ui, t, text);
    });
}

/// What went wrong (danger) followed by how to recover (muted), on a tinted
/// strip with a danger edge so it stands out from surrounding text.
pub fn error_line(ui: &mut Ui, t: &Theme, message: &str, recovery: &str) {
    callout_inner(ui, t, Tone::Danger, None, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.label(RichText::new(message).color(t.danger));
            if !recovery.is_empty() {
                ui.label(RichText::new(recovery).color(t.text_muted));
            }
        });
    });
}

/// A tinted panel with a coloured edge for something the user should read
/// before acting: `Info`, `Success`, `Warning` or `Danger`. `title` (semibold,
/// in the tone's colour) is optional; `body` is ordinary text. The one way to
/// set a message apart; pages don't build their own tinted boxes.
pub fn callout(ui: &mut Ui, t: &Theme, tone: Tone, title: Option<&str>, body: &str) {
    callout_inner(ui, t, tone, title, |ui| {
        ui.add(egui::Label::new(RichText::new(body).color(t.text)).wrap());
    });
}

/// [`callout`] with custom content below the title.
/// (Notices with their own buttons, such as a hardware-change notice.)
pub fn callout_with<R>(ui: &mut Ui, t: &Theme, tone: Tone, title: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    callout_inner(ui, t, tone, title, add)
}

fn callout_inner<R>(ui: &mut Ui, t: &Theme, tone: Tone, title: Option<&str>, add: impl FnOnce(&mut Ui) -> R) -> R {
    let color = tone_color(t, tone);
    let radius = tokens::R_PANEL;
    let shown = Frame::new()
        .fill(mix(t.sheet_solid(), color, if t.is_light { 0.08 } else { 0.10 }))
        .stroke(Stroke::new(1.0_f32, mix(t.sheet_solid(), color, if t.is_light { 0.28 } else { 0.24 })))
        .corner_radius(radius)
        .inner_margin(Margin { left: 14, right: 12, top: 9, bottom: 9 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 4.0;
            if let Some(title) = title {
                ui.label(RichText::new(title).font(semibold(tokens::BODY)).color(color));
            }
            add(ui)
        });
    let r = shown.response.rect;
    let edge = Rect::from_min_size(r.left_top() + vec2(0.0, 0.0), vec2(3.0, r.height()));
    ui.painter().rect_filled(edge, CornerRadius { nw: radius, sw: radius, ne: 0, se: 0 }, color);
    shown.inner
}

/// Placeholder bars where content is still being read (`lines` rows of
/// varying width). Static: it shows the shape of what is coming without
/// repainting.
pub fn skeleton(ui: &mut Ui, t: &Theme, lines: usize) {
    let fill = mix(t.sheet_solid(), t.text_muted, if t.is_light { 0.14 } else { 0.16 });
    let w = ui.available_width();
    for i in 0..lines {
        let frac = [0.62, 0.84, 0.48, 0.74, 0.56][i % 5];
        let (rect, _) = ui.allocate_exact_size(vec2(w, 14.0), Sense::hover());
        let bar = Rect::from_min_size(rect.min + vec2(0.0, 2.0), vec2(w * frac, 10.0));
        ui.painter().rect_filled(bar, CornerRadius::same(tokens::R_XS), fill);
    }
}

/// Placeholder for a list or card with nothing to show yet: a short title and
/// what to do about it, centred and quiet.
pub fn empty_state(ui: &mut Ui, t: &Theme, title: &str, hint: &str) {
    ui.vertical_centered(|ui| {
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add_space(tokens::SP_M);
        let (rect, _) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::hover());
        let c = rect.center();
        let p = ui.painter();
        p.circle_filled(c, 17.0, t.well());
        p.circle_stroke(c, 17.0, Stroke::new(1.0_f32, t.separator()));
        // An empty tray: an open box outline.
        let s = Stroke::new(1.4_f32, t.text_muted);
        p.line(vec![c + vec2(-7.0, -1.0), c + vec2(-7.0, 5.0), c + vec2(7.0, 5.0), c + vec2(7.0, -1.0)], s);
        p.line(vec![c + vec2(-7.0, -1.0), c + vec2(-3.0, -1.0), c + vec2(-2.0, 1.5), c + vec2(2.0, 1.5)], s);
        p.line(vec![c + vec2(2.0, 1.5), c + vec2(3.0, -1.0), c + vec2(7.0, -1.0)], s);
        p.line_segment([c + vec2(-4.5, -4.5), c + vec2(4.5, -4.5)], Stroke::new(1.4_f32, t.accent_ink));
        ui.add_space(4.0);
        ui.label(RichText::new(title).font(semibold(tokens::BODY)).color(t.text));
        if !hint.is_empty() {
            note(ui, t, hint);
        }
        ui.add_space(tokens::SP_M);
    });
}

/// Section label between groups of cards: a short accent tick and the title
/// in semibold, so sections read as a hierarchy rather than loose text.
fn section_label(ui: &mut Ui, t: &Theme, title: &str) -> Response {
    let mut job = egui::text::LayoutJob::default();
    job.append(
        &title.to_uppercase(),
        0.0,
        egui::TextFormat {
            font_id: semibold(tokens::OVERLINE),
            color: t.text_muted,
            extra_letter_spacing: tokens::OVERLINE_TRACKING,
            ..Default::default()
        },
    );
    let galley = ui.painter().layout_job(job);
    let h = galley.size().y.max(14.0);
    let (rect, resp) = ui.allocate_exact_size(vec2(galley.size().x + 9.0, h), Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, title));
    let tick = Rect::from_center_size(pos2(rect.left() + 1.5, rect.center().y), vec2(3.0, 10.0));
    ui.painter().rect_filled(tick, CornerRadius::same(2), t.accent_ink);
    ui.painter().galley(pos2(rect.left() + 9.0, rect.center().y - galley.size().y / 2.0), galley, t.text_muted);
    resp
}

/// Section header between groups of cards.
pub fn section_header(ui: &mut Ui, t: &Theme, title: &str, subtitle: Option<&str>) {
    ui.add_space(8.0);
    section_label(ui, t, title);
    if let Some(s) = subtitle {
        ui.add_space(-4.0);
        note(ui, t, s);
    }
}

/// Section header with a small info icon that explains the section on hover.
pub fn section_header_help(ui: &mut Ui, t: &Theme, title: &str, subtitle: Option<&str>, help: &str) {
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.spacing_mut().interact_size.y = 0.0;
        section_label(ui, t, title);
        info_icon(ui, t, help);
    });
    if let Some(s) = subtitle {
        ui.add_space(-4.0);
        note(ui, t, s);
    }
}

/// Small circled "i" that shows `help` on hover, or while it has keyboard
/// focus: it is a Tab stop, so the help can be read without a mouse.
pub fn info_icon(ui: &mut Ui, t: &Theme, help: &str) -> Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover() | Sense::FOCUSABLE);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Other, true, help));
    let focused = resp.has_focus();
    let c = if resp.hovered() || focused { t.text } else { t.text_muted };
    let p = ui.painter();
    p.circle_stroke(rect.center(), 6.5, Stroke::new(1.2_f32, c));
    p.text(rect.center() + vec2(0.0, 0.5), Align2::CENTER_CENTER, "i", FontId::proportional(10.5), c);
    if focused {
        p.circle_stroke(rect.center(), 9.0, Stroke::new(1.5_f32, t.accent_ink));
        resp.show_tooltip_text(help);
        return resp;
    }
    resp.on_hover_text(help)
}

/// A bullet line with a small painted dot (no font glyph dependency). Wrapped
/// lines hang under the first word, not under the dot.
pub fn bullet(ui: &mut Ui, t: &Theme, text: &str, dot: Color32) {
    bullet_text(ui, RichText::new(text).color(t.text_muted), dot);
}

/// [`bullet`] with styled text.
pub fn bullet_text(ui: &mut Ui, text: RichText, dot: Color32) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        let h = ui.text_style_height(&egui::TextStyle::Body);
        let (rect, _) = ui.allocate_exact_size(vec2(6.0, h), Sense::hover());
        ui.painter().circle_filled(rect.center(), 2.5, dot);
        ui.add(egui::Label::new(text).wrap());
    });
}

// ---------------------------------------------------------------------------
// Pills / tags
// ---------------------------------------------------------------------------

/// Small rounded label. `outline` draws a 1 px stroke.
pub fn pill(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, outline: Option<Color32>) -> Response {
    Frame::new()
        .fill(bg)
        .stroke(outline.map(|c| Stroke::new(1.0_f32, c)).unwrap_or(Stroke::NONE))
        .corner_radius(5)
        .inner_margin(Margin::symmetric(7, 1))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(CAPTION_SIZE).color(fg));
        })
        .response
}

/// Pill tinted with a semantic colour (success / warning / danger / info).
pub fn semantic_pill(ui: &mut Ui, t: &Theme, text: &str, color: Color32) -> Response {
    badge(ui, text, color, t.tint(color), true)
}

/// The status badge shape: a soft tinted capsule, optionally with a status dot
/// before the label.
fn badge(ui: &mut Ui, text: &str, fg: Color32, bg: Color32, dot: bool) -> Response {
    let font = FontId::proportional(CAPTION_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, fg);
    let pad = 8.0;
    let dot_w = if dot { 11.0 } else { 0.0 };
    let size = vec2(galley.size().x + 2.0 * pad + dot_w, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    // Painted text: name it for screen readers.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
    let p = ui.painter();
    p.rect_filled(rect, CornerRadius::same(11), bg);
    let mut x = rect.left() + pad;
    if dot {
        p.circle_filled(pos2(x + 3.0, rect.center().y), 3.0, fg);
        x += dot_w;
    }
    p.galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, fg);
    resp
}

/// The badge shape as an outline in `color` (no fill): a state that is not a
/// verdict, such as a provisional score.
pub fn outline_badge(ui: &mut Ui, text: &str, color: Color32) -> Response {
    let font = FontId::proportional(CAPTION_SIZE);
    let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
    let size = vec2(galley.size().x + 16.0, 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, text));
    let p = ui.painter();
    p.rect_stroke(rect.shrink(0.5), CornerRadius::same(11), Stroke::new(1.0_f32, color), StrokeKind::Inside);
    p.galley(pos2(rect.left() + 8.0, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// Meaning of a status badge. One mapping for every page:
///
/// * `Success`: Optimized / Fine / Optimal / Applied / Enabled
/// * `Warning`: Needs attention / Review / Partial / Reboot
/// * `Info`: Informational / Info / Active (history)
/// * `Danger`: Restore failed / Missing file
/// * `Neutral`: a known "off" state: Not applied / Restored / Disabled
/// * `Muted`: nothing to judge: Not checked / Unavailable / Not applicable /
///   Unknown / Inactive / Checking…
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Success,
    Warning,
    Info,
    Danger,
    Neutral,
    Muted,
}

/// Foreground colour of a tone (theme tokens only).
pub fn tone_color(t: &Theme, tone: Tone) -> Color32 {
    match tone {
        Tone::Success => t.success,
        Tone::Warning => t.warning,
        Tone::Info => t.info,
        Tone::Danger => t.danger,
        Tone::Neutral | Tone::Muted => t.text_muted,
    }
}

/// The shared status mark: a dot and the word, no capsule. Semantic tones
/// colour both; `Neutral` is a muted filled dot, `Muted` a hollow one (nothing
/// to judge). The word always carries the meaning, never the colour alone.
pub fn status_badge(ui: &mut Ui, t: &Theme, label: &str, tone: Tone) -> Response {
    status_badge_w(ui, t, label, tone, 0.0)
}

/// [`status_badge`] at least `min_w` wide, for a column of rows.
pub fn status_badge_w(ui: &mut Ui, t: &Theme, label: &str, tone: Tone, min_w: f32) -> Response {
    let color = tone_color(t, tone);
    let font = FontId::proportional(CAPTION_SIZE);
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let size = vec2((galley.size().x + 12.0).max(min_w), 22.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    // Painted text: name it for assistive tools.
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Label, true, label));
    let p = ui.painter();
    let dot = pos2(rect.left() + 3.5, rect.center().y);
    if tone == Tone::Muted {
        p.circle_stroke(dot, 3.0, Stroke::new(1.0_f32, color));
    } else {
        p.circle_filled(dot, 3.5, color);
    }
    p.galley(pos2(rect.left() + 12.0, rect.center().y - galley.size().y / 2.0), galley, color);
    resp
}

/// Neutral tag (impact, "Admin", ...).
pub fn tag(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    pill(ui, text, t.text_muted, t.elevated, None)
}

/// Accent-tinted capsule ("best", "Primary", "Selected"): a soft accent tint
/// with `accent_ink` text, so it marks without shouting.
pub fn accent_pill(ui: &mut Ui, t: &Theme, text: &str) -> Response {
    let bg = mix(t.sheet_solid(), t.accent, if t.is_light { 0.14 } else { 0.18 });
    badge(ui, text, t.accent_ink, bg, false)
}

/// Capsule with a status dot: the admin badge, "live", graph legends. The dot
/// always comes first, whatever the direction of the surrounding layout.
pub fn dot_pill(ui: &mut Ui, t: &Theme, text: &str, color: Color32) -> Response {
    badge(ui, text, color, t.tint(color), true)
}

/// Tweak status pill.
pub fn status_pill(ui: &mut Ui, t: &Theme, status: Status, loading: bool) {
    let (label, tone) = status_label(status, loading);
    status_badge(ui, t, label, tone);
}

/// Fits the Tweaks page's status column (`performance::STATUS_COL`).
pub fn status_label(status: Status, loading: bool) -> (&'static str, Tone) {
    if loading {
        ("Checking…", Tone::Muted)
    } else {
        match status {
            Status::Applied => ("Applied", Tone::Success),
            Status::Partial => ("Partial", Tone::Warning),
            Status::NotApplied => ("Not applied", Tone::Neutral),
            Status::Unknown => ("Unknown", Tone::Muted),
            Status::WindowsDefault => ("Windows default", Tone::Muted),
            Status::Unsupported => ("Not supported", Tone::Muted),
        }
    }
}

/// Verified benefit / Situational / Experimental / Not recommended, each with its own subtle style.
pub fn class_pill(ui: &mut Ui, t: &Theme, class: TweakClass) -> Response {
    let label = class.label();
    match class {
        TweakClass::VerifiedBenefit => pill(ui, label, t.success, t.tint(t.success), None),
        TweakClass::Situational => pill(ui, label, t.info, Color32::TRANSPARENT, Some(mix(t.card, t.info, 0.4))),
        TweakClass::Experimental => pill(ui, label, t.warning, Color32::TRANSPARENT, Some(mix(t.card, t.warning, 0.4))),
        TweakClass::NotRecommended => pill(ui, label, t.danger, Color32::TRANSPARENT, Some(mix(t.card, t.danger, 0.4))),
    }
}

// ---------------------------------------------------------------------------
// Buttons
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Primary,
    Secondary,
    Danger,
    /// Compact inline action; the colour is its label colour.
    Small(Color32),
    /// Compact inline action with no surface until hovered (Details, Hide,
    /// Undo, Rename). Never for anything that deletes.
    Quiet,
    /// Compact inline action that deletes or removes: danger label and outline.
    SmallDanger,
    /// Selectable filter / preset chip.
    Chip(bool),
}

/// Warden's one button widget. Every state is drawn from theme tokens:
/// hover lifts the fill, press flattens it, focus draws an accent ring and a
/// disabled button fades with its `Ui`.
pub struct WButton {
    text: String,
    kind: Kind,
    t: Theme,
    min_size: egui::Vec2,
}

impl WButton {
    fn new(t: &Theme, text: &str, kind: Kind) -> Self {
        WButton { text: text.to_owned(), kind, t: *t, min_size: egui::Vec2::ZERO }
    }

    pub fn min_size(mut self, size: egui::Vec2) -> Self {
        self.min_size = size;
        self
    }

    /// (fill, label, border, raised) for the current interaction state.
    fn colors(&self, hovered: bool, pressed: bool) -> (Color32, Color32, Color32, bool) {
        let t = &self.t;
        let lift = |c: Color32, toward: Color32| {
            if pressed {
                mix(c, toward, 0.16)
            } else if hovered {
                mix(c, toward, 0.08)
            } else {
                c
            }
        };
        match self.kind {
            Kind::Primary => (lift(t.accent, t.on_accent), t.on_accent, Color32::TRANSPARENT, !pressed),
            Kind::Secondary => {
                let border = if hovered { mix(t.control_border(), t.text, 0.22) } else { t.control_border() };
                (lift(t.elevated, t.text), t.text, border, !pressed)
            }
            Kind::Danger => {
                let fill = if pressed {
                    mix(t.card, t.danger, 0.30)
                } else if hovered {
                    mix(t.card, t.danger, 0.22)
                } else {
                    t.tint(t.danger)
                };
                (fill, t.danger, mix(t.card, t.danger, 0.5), false)
            }
            // Tonal: the row's main action, tinted with the accent.
            Kind::Small(c) if c == t.accent => {
                let base = mix(t.sheet_solid(), t.accent, if t.is_light { 0.12 } else { 0.16 });
                (lift(base, t.accent), t.accent_ink, Color32::TRANSPARENT, false)
            }
            // Quiet: no surface until hovered (Details, Hide, Undo).
            Kind::Quiet => {
                let fill = if pressed {
                    t.pressed()
                } else if hovered {
                    t.hover()
                } else {
                    Color32::TRANSPARENT
                };
                (fill, if hovered { t.text } else { t.text_muted }, Color32::TRANSPARENT, false)
            }
            // Deletes something: the danger colour on the label and outline,
            // like the full-size danger button, tinted fill on hover.
            Kind::SmallDanger => {
                let fill = if pressed {
                    mix(t.card, t.danger, 0.30)
                } else if hovered {
                    mix(t.card, t.danger, 0.20)
                } else {
                    Color32::TRANSPARENT
                };
                (fill, t.danger, mix(t.card, t.danger, 0.55), false)
            }
            Kind::Small(c) => {
                let border = if hovered { mix(t.separator(), t.text, 0.22) } else { t.separator() };
                (lift(t.elevated, t.text), c, border, false)
            }
            Kind::Chip(true) => (t.accent_soft(t.elevated), t.text, mix(t.border, t.accent, 0.7), false),
            Kind::Chip(false) => {
                let fg = if hovered { t.text } else { t.text_muted };
                let border = if hovered { mix(t.control_border(), t.text, 0.22) } else { t.control_border() };
                (lift(t.elevated, t.text), fg, border, false)
            }
        }
    }
}

/// Pure: whether a button gets the raised look (gradient fill and the
/// one-pixel top highlight). Only an enabled, raised kind, and never in
/// Performance Mode.
fn paints_raised(raised: bool, enabled: bool, lite: bool) -> bool {
    raised && enabled && !lite
}

/// Pure: whether a raised button draws the one-pixel highlight along its top
/// edge. Not on the accent-filled primary button: on a solid accent fill it
/// read as a stray light line (Apply, Add…), and the gradient alone already
/// lifts it. Neutral raised buttons keep the subtle theme highlight that
/// cards use.
fn has_top_highlight(kind: Kind) -> bool {
    kind != Kind::Primary
}

impl egui::Widget for WButton {
    fn ui(self, ui: &mut Ui) -> Response {
        let (font, pad_x, height, radius) = match self.kind {
            Kind::Primary => (semibold(tokens::BUTTON), 14.0, BUTTON_HEIGHT, tokens::R_CONTROL),
            Kind::Secondary => (FontId::proportional(tokens::BUTTON), 12.0, BUTTON_HEIGHT, tokens::R_CONTROL),
            Kind::Danger => (semibold(tokens::BUTTON), 12.0, BUTTON_HEIGHT, tokens::R_CONTROL),
            Kind::Small(_) | Kind::Quiet | Kind::SmallDanger => {
                (FontId::proportional(tokens::NOTE), 9.0, SMALL_HEIGHT, tokens::R_SM)
            }
            Kind::Chip(sel) => (if sel { semibold(12.5) } else { FontId::proportional(12.5) }, 10.0, SMALL_HEIGHT, 12),
        };
        let galley = ui.painter().layout_no_wrap(self.text.clone(), font, Color32::PLACEHOLDER);
        let size = vec2(galley.size().x + 2.0 * pad_x, height).max(self.min_size);
        let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
        let enabled = ui.is_enabled();
        resp.widget_info(|| match self.kind {
            // A chip is a choice: screen readers also say whether it is the selected one.
            Kind::Chip(sel) => egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, enabled, sel, &self.text),
            _ => egui::WidgetInfo::labeled(egui::WidgetType::Button, enabled, &self.text),
        });
        if ui.is_rect_visible(rect) {
            let hovered = enabled && (resp.hovered() || resp.has_focus());
            let pressed = enabled && resp.is_pointer_button_down_on();
            let (fill, fg, border, raised) = self.colors(hovered, pressed);
            let p = ui.painter();
            let stroke = if border == Color32::TRANSPARENT { Stroke::NONE } else { Stroke::new(1.0_f32, border) };
            // Performance Mode: flat fills, no gradient texture or highlight.
            // Disabled: flat too. The faded fill let the top highlight show as
            // a light line along the top edge, as if the button were raised.
            if paints_raised(raised, enabled, self.t.lite) {
                p.add(surface::shaded_rect(rect, radius, fill, stroke));
                if has_top_highlight(self.kind) {
                    p.add(surface::top_highlight(rect, radius, self.t.surface_highlight()));
                }
            } else {
                p.add(surface::flat_rect(rect, radius, fill, stroke));
            }
            let pos = pos2(rect.center().x - galley.size().x / 2.0, rect.center().y - galley.size().y / 2.0);
            p.galley(pos, galley, fg);
            if resp.has_focus() {
                p.rect_stroke(
                    rect.expand(2.0),
                    CornerRadius::same(radius + 2),
                    Stroke::new(1.5_f32, self.t.accent_ink),
                    StrokeKind::Outside,
                );
            }
        }
        if enabled {
            resp.on_hover_cursor(egui::CursorIcon::PointingHand)
        } else {
            resp
        }
    }
}

pub fn primary_button(t: &Theme, text: &str) -> WButton {
    WButton::new(t, text, Kind::Primary)
}

pub fn secondary_button(t: &Theme, text: &str) -> WButton {
    WButton::new(t, text, Kind::Secondary)
}

pub fn danger_button(t: &Theme, text: &str) -> WButton {
    WButton::new(t, text, Kind::Danger)
}

/// Compact selectable chip (filters, presets, profiles).
pub fn chip(t: &Theme, text: &str, selected: bool) -> WButton {
    WButton::new(t, text, Kind::Chip(selected))
}

/// Small inline action ("Remove", "Use", "Open folder").
pub fn small_button(t: &Theme, text: &str, color: Color32) -> WButton {
    WButton::new(t, text, Kind::Small(color))
}

/// Small action with no surface until hovered ("Details", "Hide", "Undo").
/// Never for something that deletes: use [`small_danger_button`].
pub fn quiet_button(t: &Theme, text: &str) -> WButton {
    WButton::new(t, text, Kind::Quiet)
}

/// Small action that deletes, removes or forgets something.
pub fn small_danger_button(t: &Theme, text: &str) -> WButton {
    WButton::new(t, text, Kind::SmallDanger)
}

/// Seconds after the first click before "Yes, delete" accepts a click, so a
/// double-click on Delete never deletes.
pub const CONFIRM_DELAY: f64 = 0.4;

/// Pure: whether the confirm step accepts a click yet.
pub fn confirm_ready(armed_at: f64, now: f64) -> bool {
    now - armed_at >= CONFIRM_DELAY
}

/// A small destructive action that asks once more: the first click turns it
/// into `confirm` and "Cancel" in place. True only on the confirming click,
/// and never within [`CONFIRM_DELAY`] of the first. `id` names the row (its
/// saved item), so only that row asks. `hover` is the first button's tooltip.
pub fn delete_with_confirm(
    ui: &mut Ui,
    t: &Theme,
    id: impl std::hash::Hash,
    label: &str,
    confirm: &str,
    hover: Option<&str>,
) -> bool {
    confirm_twice(ui, t, id, TwoStep { label, confirm, hover, danger: true, enabled: Ok(()) })
}

/// The text and look of a [`confirm_twice`] action.
pub struct TwoStep<'a> {
    /// The first button.
    pub label: &'a str,
    /// The confirming button, which says plainly what it does.
    pub confirm: &'a str,
    /// The first button's tooltip.
    pub hover: Option<&'a str>,
    /// Small danger buttons (deletes) or full-size neutral ones (a choice
    /// that changes nothing on the PC but can't be taken back).
    pub danger: bool,
    /// Err(why) disables both steps and says why on hover.
    pub enabled: Result<(), &'a str>,
}

/// Any action that asks once more: the first click turns it into
/// `s.confirm` and "Cancel" in place. True only on the confirming click, and
/// never within [`CONFIRM_DELAY`] of the first. `id` names the row.
pub fn confirm_twice(ui: &mut Ui, t: &Theme, id: impl std::hash::Hash, s: TwoStep) -> bool {
    let key = egui::Id::new(("warden.confirm_delete", id));
    let now = ui.input(|i| i.time);
    let enabled = s.enabled.is_ok();
    let why = s.enabled.err().unwrap_or("");
    let button = |text: &str| if s.danger { small_danger_button(t, text) } else { secondary_button(t, text) };
    let armed_at = ui.data(|d| d.get_temp::<f64>(key));
    let Some(armed_at) = armed_at else {
        let mut r = ui.add_enabled(enabled, button(s.label));
        if !why.is_empty() {
            r = r.on_disabled_hover_text(why);
        }
        if let Some(h) = s.hover {
            r = r.on_hover_text(h);
        }
        if r.clicked() {
            ui.data_mut(|d| d.insert_temp(key, now));
        }
        return false;
    };
    // The confirm appears where the button was, so it only accepts a click
    // once a double-click on the first button can no longer reach it.
    let ready = confirm_ready(armed_at, now);
    if !ready {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(CONFIRM_DELAY));
    }
    let mut yes = ui.add_enabled(ready && enabled, button(s.confirm));
    if !enabled && !why.is_empty() {
        yes = yes.on_disabled_hover_text(why);
    }
    let confirmed = yes.clicked();
    let cancelled = ui.add(quiet_button(t, "Cancel")).clicked();
    if confirmed || cancelled {
        ui.data_mut(|d| d.remove::<f64>(key));
    }
    confirmed
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

/// A metric card with a small icon before its caption (Overview).
pub fn stat_tile_icon(ui: &mut Ui, t: &Theme, icon: crate::ui::icons::Icon, caption: &str, value: &str, sub: &str) {
    metric_card_with(ui, t, Some(icon), caption, value, None, sub, |_| {});
}

/// Caption of a metric card: sentence case, muted.
fn metric_caption(t: &Theme, text: &str) -> RichText {
    RichText::new(text).size(tokens::CAPTION).color(t.text_muted)
}

/// A raised card for one number: overline caption, the value large, a muted
/// detail line, then anything `below` adds (a graph). `value_color` tints the
/// number (a count of problems, say); None = text colour.
pub fn metric_card<R>(
    ui: &mut Ui,
    t: &Theme,
    caption: &str,
    value: &str,
    value_color: Option<Color32>,
    sub: &str,
    below: impl FnOnce(&mut Ui) -> R,
) -> R {
    metric_card_with(ui, t, None, caption, value, value_color, sub, below)
}

#[allow(clippy::too_many_arguments)]
fn metric_card_with<R>(
    ui: &mut Ui,
    t: &Theme,
    icon: Option<crate::ui::icons::Icon>,
    caption: &str,
    value: &str,
    value_color: Option<Color32>,
    sub: &str,
    below: impl FnOnce(&mut Ui) -> R,
) -> R {
    raised(ui, t, Margin { left: 14, right: 14, top: 11, bottom: 12 }, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(icon) = icon {
                let (rect, _) = ui.allocate_exact_size(vec2(14.0, 14.0), Sense::hover());
                ui.painter().extend(crate::ui::icons::shapes(icon, rect, t.text_muted));
            }
            ui.add(egui::Label::new(metric_caption(t, caption)).truncate());
        });
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(value).font(semibold(tokens::METRIC_LARGE)).color(value_color.unwrap_or(t.text)),
            )
            .truncate(),
        );
        ui.add(egui::Label::new(RichText::new(sub).size(tokens::CAPTION).color(t.text_muted)).truncate());
        below(ui)
    })
}

/// Drop-down arrow for every `ComboBox` (`.icon(widgets::combo_icon)`): it
/// points down while closed. egui's own arrow points up whenever the list
/// would open above, which read as "open" in a short window.
pub fn combo_icon(ui: &Ui, rect: Rect, visuals: &egui::style::WidgetVisuals, open: bool, side: egui::AboveOrBelow) {
    let r = Rect::from_center_size(rect.center(), egui::vec2(rect.width() * 0.7, rect.height() * 0.45));
    let points = if open && side == egui::AboveOrBelow::Above {
        vec![r.left_bottom(), r.right_bottom(), r.center_top()]
    } else {
        vec![r.left_top(), r.right_top(), r.center_bottom()]
    };
    ui.painter().add(egui::Shape::convex_polygon(points, visuals.fg_stroke.color, Stroke::NONE));
}

/// How many [`metric_card`]s with these captions go across one row: as many
/// as fit with every caption whole, in even rows (four is four across or two
/// by two, never three and an orphan).
pub fn metric_cards_per_row(ui: &Ui, t: &Theme, captions: &[&str]) -> usize {
    let n = captions.len().max(1);
    let widest = captions
        .iter()
        .map(|c| {
            egui::WidgetText::from(metric_caption(t, c))
                .into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::FontSelection::Default)
                .size()
                .x
        })
        .fold(0.0_f32, f32::max);
    // Card margins (14 + 14), its hairline and a little slack.
    let card = widest.max(84.0) + 32.0;
    let gap = ui.spacing().item_spacing.x;
    let fit = (((ui.available_width() + gap) / (card + gap)).floor() as usize).clamp(1, n);
    let rows = n.div_ceil(fit);
    n.div_ceil(rows)
}

/// A raised surface on the sheet: filled (outlined only on light themes),
/// card radius, and a soft shadow (none in Performance Mode). Used by metric
/// cards and groups.
pub fn raised<R>(ui: &mut Ui, t: &Theme, margin: Margin, add: impl FnOnce(&mut Ui) -> R) -> R {
    Frame::new()
        .fill(t.raised())
        .stroke(t.raised_stroke())
        .corner_radius(tokens::R_CARD)
        .shadow(t.raised_shadow())
        .inner_margin(margin)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

/// A group of list rows on one raised surface (readiness checks, findings).
/// Rows separate themselves with [`group_rule`]; the first row skips it.
pub fn group<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    raised(ui, t, Margin { left: 14, right: 10, top: 4, bottom: 4 }, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        add(ui)
    })
}

/// A titled section whose content sits on one raised surface (Settings,
/// lists of controls): the title, the group, then section spacing. No
/// trailing rule: the surface's own edge ends it.
pub fn grouped<R>(ui: &mut Ui, t: &Theme, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    card_title(ui, t, title);
    ui.add_space(2.0);
    let r = raised(ui, t, Margin { left: 16, right: 14, top: 10, bottom: 10 }, |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        add(ui)
    });
    ui.add_space(tokens::SP_XL - ui.spacing().item_spacing.y);
    r
}

/// Hairline between rows of a [`group`], full width of the group.
pub fn group_rule(ui: &mut Ui, t: &Theme) {
    ui.add_space(2.0);
    divider(ui, t);
    ui.add_space(2.0);
}

/// One number in a [`stat_strip`]: overline caption, value, optional hover help.
pub struct Stat<'a> {
    pub caption: &'a str,
    pub value: String,
    pub help: Option<String>,
}

impl<'a> Stat<'a> {
    pub fn new(caption: &'a str, value: impl Into<String>) -> Self {
        Stat { caption, value: value.into(), help: None }
    }

    pub fn help(mut self, help: impl Into<String>) -> Self {
        self.help = Some(help.into());
        self
    }
}

/// A row of small numbers on one raised surface (live ping statistics, an
/// investigation's averages): overline captions over 20 pt values, hairlines
/// between cells. Cells keep at least `MIN` points and wrap onto more rows on
/// narrow windows instead of squeezing.
pub fn stat_strip(ui: &mut Ui, t: &Theme, stats: &[Stat<'_>]) {
    const MIN: f32 = 92.0;
    if stats.is_empty() {
        return;
    }
    raised(ui, t, Margin { left: 0, right: 0, top: 10, bottom: 10 }, |ui| {
        let width = ui.available_width();
        let per_row = ((width / MIN).floor() as usize).clamp(1, stats.len());
        let rows = stats.len().div_ceil(per_row);
        // Even rows: 7 stats on a narrow window are 4 + 3, not 6 + 1.
        let per_row = stats.len().div_ceil(rows);
        let cell_w = width / per_row as f32;
        for (r, chunk) in stats.chunks(per_row).enumerate() {
            if r > 0 {
                ui.add_space(4.0);
                divider(ui, t);
                ui.add_space(4.0);
            }
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                for (i, s) in chunk.iter().enumerate() {
                    let resp = ui
                        .allocate_ui_with_layout(vec2(cell_w, 0.0), Layout::top_down(Align::Min), |ui| {
                            ui.set_width(cell_w);
                            Frame::new().inner_margin(Margin { left: 14, right: 8, top: 0, bottom: 0 }).show(
                                ui,
                                |ui| {
                                    ui.spacing_mut().item_spacing.y = 2.0;
                                    ui.add(egui::Label::new(overline_text(t, s.caption)).truncate());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&s.value).font(semibold(tokens::METRIC - 2.0)).color(t.text),
                                        )
                                        .truncate(),
                                    );
                                },
                            );
                        })
                        .response;
                    if i > 0 {
                        let x = resp.rect.left();
                        ui.painter().vline(x, resp.rect.y_range(), Stroke::new(1.0_f32, t.separator()));
                    }
                    if let Some(h) = &s.help {
                        resp.on_hover_text(h);
                    }
                }
            });
        }
    });
}

/// Rows of label / value pairs on one raised surface with hairlines between
/// them (hardware facts, a display's properties). `add` draws the rows with
/// [`prop_row`] and separates them with [`group_rule`].
pub fn prop_group<R>(ui: &mut Ui, t: &Theme, add: impl FnOnce(&mut Ui) -> R) -> R {
    raised(ui, t, Margin { left: 14, right: 12, top: 7, bottom: 7 }, |ui| {
        ui.spacing_mut().item_spacing.y = 4.0;
        add(ui)
    })
}

/// One row of a property list: a muted label in a fixed-width column and the
/// value (any widgets) beside it, top-aligned so multi-line values read well.
pub fn prop_row(ui: &mut Ui, t: &Theme, label: &str, label_w: f32, value: impl FnOnce(&mut Ui)) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.allocate_ui_with_layout(vec2(label_w, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(label_w);
            ui.add(egui::Label::new(RichText::new(label).color(t.text_muted)).wrap());
        });
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 2.0;
            value(ui);
        });
    });
}

// ---------------------------------------------------------------------------
// Navigation
// ---------------------------------------------------------------------------

/// Thin indeterminate progress track (splash / loading).
pub fn indeterminate_bar(painter: &egui::Painter, rect: Rect, t: &Theme, time: f64, alpha: f32) {
    painter.rect_filled(rect, CornerRadius::same(1), t.border.gamma_multiply(alpha));
    let w = rect.width() * 0.32;
    let phase = (time * 0.75).fract() as f32; // 0..1
    let x0 = rect.left() - w + phase * (rect.width() + w);
    let seg =
        Rect::from_min_max(pos2(x0.max(rect.left()), rect.top()), pos2((x0 + w).min(rect.right()), rect.bottom()));
    if seg.width() > 0.0 {
        painter.rect_filled(seg, CornerRadius::same(1), t.accent.gamma_multiply(alpha));
    }
}

// ---------------------------------------------------------------------------
// Line graph
// ---------------------------------------------------------------------------

/// One series of a [`LineGraph`]. `None` values are gaps (e.g. lost pings).
pub struct Series<'a> {
    pub values: &'a [Option<f64>],
    pub color: Color32,
    /// Draw a small danger tick at the bottom for every `None` sample.
    pub loss_ticks: bool,
}

/// Generic time-series graph: newest sample on the right, fixed slot count.
/// Used by the latency monitor; resource / bufferbloat graphs can reuse it.
pub struct LineGraph<'a> {
    pub series: Vec<Series<'a>>,
    /// Number of horizontal slots (samples shown when full).
    pub slots: usize,
    pub height: f32,
    /// Unit appended to the y-max label, e.g. "ms" or "%".
    pub unit: &'a str,
    /// Lower bound for the auto-scaled y maximum.
    pub min_y_max: f64,
    /// Fixed y maximum (e.g. 100 for percentages); overrides auto-scaling.
    pub fixed_y_max: Option<f64>,
    /// Caption on the top right, e.g. "last 120 samples".
    pub caption: Option<String>,
    pub empty_text: &'a str,
    /// Draw the graph's own well (off inside a card that already frames it).
    pub framed: bool,
}

impl<'a> LineGraph<'a> {
    pub fn new(series: Vec<Series<'a>>, slots: usize) -> Self {
        LineGraph {
            series,
            slots: slots.max(2),
            height: 170.0,
            unit: "",
            min_y_max: 1.0,
            fixed_y_max: None,
            caption: None,
            empty_text: "Waiting for samples…",
            framed: true,
        }
    }
}

pub fn line_graph(ui: &mut Ui, t: &Theme, g: &LineGraph<'_>) -> Response {
    let (resp, painter) = ui.allocate_painter(vec2(ui.available_width(), g.height), Sense::hover());
    let rect = resp.rect;
    if g.framed {
        painter.rect(
            rect,
            CornerRadius::same(tokens::R_PANEL),
            t.graph_bg(),
            Stroke::new(1.0_f32, t.separator()),
            StrokeKind::Inside,
        );
    }
    let dot_ring = if g.framed { t.graph_bg() } else { t.raised() };

    let plot = Rect::from_min_max(rect.min + vec2(10.0, 24.0), rect.max - vec2(10.0, 8.0));
    let max_v = g
        .series
        .iter()
        .flat_map(|s| s.values.iter().flatten().copied())
        .filter(|v| v.is_finite())
        .fold(0.0_f64, f64::max);
    let y_max = g.fixed_y_max.unwrap_or_else(|| nice_ceil((max_v * 1.15).max(g.min_y_max)));

    // Quiet grid: quarters, with the baseline a step stronger.
    for i in 0..=4 {
        let y = plot.bottom() - plot.height() * i as f32 / 4.0;
        let c = if i == 0 { t.graph_grid } else { t.graph_grid.gamma_multiply(0.55) };
        painter.hline(plot.x_range(), y, Stroke::new(1.0_f32, c));
    }
    let label_font = FontId::proportional(11.0);
    let y_label = if g.unit.is_empty() { format!("{y_max:.0}") } else { format!("{y_max:.0} {}", g.unit) };
    painter.text(rect.left_top() + vec2(10.0, 6.0), Align2::LEFT_TOP, y_label, label_font.clone(), t.text_muted);
    if let Some(c) = &g.caption {
        painter.text(rect.right_top() + vec2(-10.0, 6.0), Align2::RIGHT_TOP, c, label_font, t.text_muted);
    }

    if g.series.iter().all(|s| s.values.is_empty()) {
        painter.text(plot.center(), Align2::CENTER_CENTER, g.empty_text, FontId::proportional(13.0), t.text_muted);
        return resp;
    }

    let step = plot.width() / (g.slots - 1) as f32;
    for (k, s) in g.series.iter().enumerate() {
        let n = s.values.len().min(g.slots);
        let values = &s.values[s.values.len() - n..];
        let offset = g.slots - n;
        let x_at = |i: usize| plot.left() + (offset + i) as f32 * step;
        let y_at = |v: f64| plot.bottom() - ((v / y_max).clamp(0.0, 1.0) as f32) * plot.height();
        let stroke = Stroke::new(1.8_f32, s.color);
        // The first series gets a soft area under its line (not in
        // Performance Mode: it is one more mesh per graph and frame).
        let area = k == 0 && !t.lite;

        let mut run: Vec<egui::Pos2> = Vec::new();
        let flush = |run: &mut Vec<egui::Pos2>| {
            match run.len() {
                0 => {}
                1 => {
                    painter.circle_filled(run[0], 2.0, s.color);
                }
                _ => {
                    // A short run (the first few samples) gets no area: a
                    // narrow one read as a grey block at the graph's edge.
                    let wide = run[run.len() - 1].x - run[0].x >= AREA_MIN_WIDTH;
                    if area && wide {
                        painter.add(area_mesh(run, plot.bottom(), s.color, t.is_light));
                    }
                    painter.line(std::mem::take(run), stroke);
                }
            }
            run.clear();
        };
        for (i, v) in values.iter().enumerate() {
            match v {
                Some(v) if v.is_finite() => run.push(pos2(x_at(i), y_at(*v))),
                _ => {
                    flush(&mut run);
                    if s.loss_ticks {
                        let x = x_at(i);
                        painter.line_segment(
                            [pos2(x, plot.bottom()), pos2(x, plot.bottom() - 12.0)],
                            Stroke::new(2.0_f32, t.danger),
                        );
                    }
                }
            }
        }
        flush(&mut run);
        // The newest value, marked so the eye finds "now".
        if let Some(Some(v)) = values.last().filter(|v| v.is_some_and(f64::is_finite)) {
            let p = pos2(x_at(values.len() - 1), y_at(*v));
            painter.circle_filled(p, 3.5, dot_ring);
            painter.circle_filled(p, 2.5, s.color);
        }
    }
    resp
}

/// Narrowest run of samples, in points, that gets the area under its line.
const AREA_MIN_WIDTH: f32 = 48.0;

/// Area under a line: the series colour fading from about a fifth of its
/// strength at the line to nothing at the baseline.
fn area_mesh(points: &[egui::Pos2], bottom: f32, color: Color32, light: bool) -> egui::Shape {
    let top = color.gamma_multiply(if light { 0.16 } else { 0.22 });
    let mut mesh = egui::Mesh::default();
    for (i, p) in points.iter().enumerate() {
        mesh.colored_vertex(*p, top);
        mesh.colored_vertex(pos2(p.x, bottom), Color32::TRANSPARENT);
        if i > 0 {
            let b = (2 * i) as u32;
            mesh.add_triangle(b - 2, b - 1, b);
            mesh.add_triangle(b - 1, b + 1, b);
        }
    }
    egui::Shape::mesh(mesh)
}

/// Round up to a "nice" axis maximum.
pub fn nice_ceil(v: f64) -> f64 {
    for step in [1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 150.0, 200.0, 300.0, 500.0, 750.0, 1000.0] {
        if v <= step {
            return step;
        }
    }
    (v / 500.0).ceil() * 500.0
}

// ---------------------------------------------------------------------------
// Status glyphs (shape as well as colour)
// ---------------------------------------------------------------------------

fn glyph_rect(ui: &mut Ui) -> Rect {
    let h = ui.text_style_height(&egui::TextStyle::Body);
    let (r, _) = ui.allocate_exact_size(vec2(16.0, h), Sense::hover());
    Rect::from_center_size(r.center(), vec2(16.0, 16.0))
}

/// Small tinted circle with a tick: something finished well.
pub fn ok_glyph(ui: &mut Ui, t: &Theme, color: Color32) {
    let r = glyph_rect(ui);
    let c = r.center();
    let p = ui.painter();
    p.circle_filled(c, 8.0, mix(t.floating(), color, 0.22));
    let s = 3.4;
    p.add(egui::Shape::line(
        vec![c + vec2(-s, 0.2), c + vec2(-0.9, s - 0.6), c + vec2(s, -s + 0.6)],
        Stroke::new(1.6_f32, color),
    ));
}

/// Small tinted circle with "!": a problem or a risky action.
pub fn alert_glyph(ui: &mut Ui, t: &Theme, color: Color32) {
    let r = glyph_rect(ui);
    let c = r.center();
    let p = ui.painter();
    p.circle_filled(c, 8.0, mix(t.floating(), color, 0.22));
    p.line_segment([c + vec2(0.0, -4.2), c + vec2(0.0, 1.2)], Stroke::new(1.8_f32, color));
    p.circle_filled(c + vec2(0.0, 4.0), 1.1, color);
}

/// Small tinted circle with "i": information.
pub fn info_glyph(ui: &mut Ui, t: &Theme, color: Color32) {
    let r = glyph_rect(ui);
    let c = r.center();
    let p = ui.painter();
    p.circle_filled(c, 8.0, mix(t.floating(), color, 0.22));
    p.circle_filled(c + vec2(0.0, -3.6), 1.1, color);
    p.line_segment([c + vec2(0.0, -1.0), c + vec2(0.0, 4.4)], Stroke::new(1.8_f32, color));
}

/// Hollow ring: something that couldn't be read or verified.
pub fn unknown_glyph(ui: &mut Ui, t: &Theme, color: Color32) {
    let r = glyph_rect(ui);
    let c = r.center();
    let p = ui.painter();
    p.circle_filled(c, 8.0, mix(t.floating(), color, 0.12));
    p.circle_stroke(c, 4.0, Stroke::new(1.4_f32, color));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::ThemeId;

    // Regression (0.8.0 Diagnostics and Investigate): a panel placed in a
    // horizontal row laid its lines out side by side, squeezing the last ones
    // to one character wide.
    #[test]
    fn a_panel_in_a_horizontal_row_stacks_its_lines() {
        let t = Theme::build(ThemeId::Oled, None);
        let ctx = egui::Context::default();
        let mut rects = Vec::new();
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal_top(|ui| {
                    ui.add_space(20.0);
                    panel(ui, &t, |ui| {
                        for label in ["Evidence", "Confidence", "Why it matters"] {
                            rects.push(ui.label(label).rect);
                        }
                    });
                });
            });
        });
        assert_eq!(rects.len(), 3);
        for w in rects.windows(2) {
            assert!(w[1].top() >= w[0].bottom(), "lines must stack: {:?} then {:?}", w[0], w[1]);
            assert!((w[1].left() - w[0].left()).abs() < 0.5, "lines must share a left edge");
        }
    }

    /// 0.8.0 drew the top highlight on a disabled primary button ("Add…" on
    /// Per-game), a light line along its faded top edge.
    #[test]
    fn a_disabled_button_is_drawn_flat() {
        assert!(paints_raised(true, true, false));
        assert!(!paints_raised(true, false, false), "disabled: no highlight");
        assert!(!paints_raised(true, true, true), "Performance Mode");
        assert!(!paints_raised(false, true, false));
        // The accent-filled primary button never draws the top line.
        assert!(!has_top_highlight(Kind::Primary));
        assert!(has_top_highlight(Kind::Secondary));
    }

    // A double-click on Delete must never reach "Yes, delete", which appears
    // in the same place.
    #[test]
    fn the_confirm_step_ignores_a_double_click() {
        assert!(!confirm_ready(10.0, 10.0));
        assert!(!confirm_ready(10.0, 10.25), "a fast second click");
        assert!(!confirm_ready(10.0, 10.39));
        assert!(confirm_ready(10.0, 10.4));
        assert!(confirm_ready(10.0, 12.0));
    }

    /// Runs one frame of a two-step action at `time` with `events`; returns
    /// whether it confirmed and the first widget's top-left.
    fn two_step_frame(
        ctx: &egui::Context,
        s: &dyn Fn() -> TwoStep<'static>,
        time: f64,
        events: Vec<egui::Event>,
    ) -> (bool, egui::Pos2) {
        let t = Theme::build(ThemeId::Oled, None);
        let mut got = (false, egui::Pos2::ZERO);
        let input = egui::RawInput {
            time: Some(time),
            events,
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let at = ui.cursor().min;
                    got = (confirm_twice(ui, &t, "row", s()), at);
                });
            });
        });
        got
    }

    /// One click (press, then release 50 ms later) at `p` at `time`:
    /// whether either frame confirmed.
    fn two_step_click(ctx: &egui::Context, s: &dyn Fn() -> TwoStep<'static>, p: egui::Pos2, time: f64) -> bool {
        let press = |pressed| egui::Event::PointerButton {
            pos: p,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        // The pointer arrives a frame before it presses, as a real one does.
        let hover = two_step_frame(ctx, s, time - 0.02, vec![egui::Event::PointerMoved(p)]).0;
        let a = two_step_frame(ctx, s, time, vec![press(true)]).0;
        let b = two_step_frame(ctx, s, time + 0.05, vec![press(false)]).0;
        hover || a || b
    }

    /// "Leave as it is" on the older-settings screen: the first click only
    /// asks, a double-click never confirms, and a later click does.
    #[test]
    fn a_neutral_two_step_needs_a_second_deliberate_click() {
        let s = || TwoStep {
            label: "Leave as it is",
            confirm: "Yes, keep the current value",
            hover: None,
            danger: false,
            enabled: Ok(()),
        };
        let ctx = egui::Context::default();
        let (_, at) = two_step_frame(&ctx, &s, 0.0, vec![]);
        let _ = two_step_frame(&ctx, &s, 0.01, vec![]);
        let p = at + egui::vec2(6.0, 6.0);
        assert!(!two_step_click(&ctx, &s, p, 0.1), "the first click only asks");
        assert!(!two_step_click(&ctx, &s, p, 0.2), "the second click of a double-click");
        assert!(two_step_click(&ctx, &s, p, 1.0), "a deliberate second click confirms");
        // Confirming disarms: the next click asks again.
        assert!(!two_step_click(&ctx, &s, p, 2.0));
        assert!(two_step_click(&ctx, &s, p, 3.0));
    }

    #[test]
    fn a_disabled_two_step_never_confirms() {
        let s = || TwoStep {
            label: "Leave as it is",
            confirm: "Yes, keep the current value",
            hover: None,
            danger: false,
            enabled: Err("Another action is running"),
        };
        let ctx = egui::Context::default();
        let (_, at) = two_step_frame(&ctx, &s, 0.0, vec![]);
        let p = at + egui::vec2(6.0, 6.0);
        for k in 0..4 {
            assert!(!two_step_click(&ctx, &s, p, 1.0 + k as f64));
        }
    }
    #[test]
    fn tones_use_semantic_tokens() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            assert_eq!(tone_color(&t, Tone::Success), t.success);
            assert_eq!(tone_color(&t, Tone::Warning), t.warning);
            assert_eq!(tone_color(&t, Tone::Info), t.info);
            assert_eq!(tone_color(&t, Tone::Danger), t.danger);
            // Neutral / muted never borrow the accent or a semantic colour.
            assert_eq!(tone_color(&t, Tone::Neutral), t.text_muted);
            assert_eq!(tone_color(&t, Tone::Muted), t.text_muted);
        }
    }

    /// Review M2: the quiet style is a role, not a colour, and a deleting
    /// button always shows the danger colour and an outline.
    #[test]
    fn delete_buttons_never_look_like_text() {
        for id in ThemeId::ALL {
            let t = Theme::build(id, None);
            let (fill, fg, border, _) = small_danger_button(&t, "Delete").colors(false, false);
            assert_eq!(fg, t.danger);
            assert_ne!(border, Color32::TRANSPARENT);
            assert_eq!(fill, Color32::TRANSPARENT);
            // A muted small button keeps its outline; only quiet_button drops it.
            let (_, _, border, _) = small_button(&t, "Rename", t.text_muted).colors(false, false);
            assert_ne!(border, Color32::TRANSPARENT);
            let (_, _, border, _) = quiet_button(&t, "Hide").colors(false, false);
            assert_eq!(border, Color32::TRANSPARENT);
        }
        // No page draws a delete, remove, forget or clear action without the danger role.
        let pages = [
            include_str!("pages/trial.rs"),
            include_str!("pages/resolution.rs"),
            include_str!("pages/nethistory.rs"),
            include_str!("pages/expectations.rs"),
            include_str!("pages/sensors.rs"),
            include_str!("pages/games.rs"),
            include_str!("pages/bench.rs"),
            include_str!("pages/history.rs"),
        ];
        for src in pages {
            for word in ["\"Delete", "\"Remove", "\"Forget", "\"Clear all"] {
                for pat in ["small_button(&t, ", "small_button(t, ", "quiet_button(&t, ", "quiet_button(t, "] {
                    assert!(!src.contains(&format!("{pat}{word}")), "{pat}{word}");
                }
            }
        }
    }
}
