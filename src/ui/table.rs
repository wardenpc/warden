//! Fixed-layout table rows (v0.5).
//!
//! egui's `Grid` sizes columns from their content, so a truncating label
//! collapses to "W…" and long text pushes the table past its card. These rows
//! give every column a width computed from the space actually available:
//! fixed columns keep their width, flexible ones share the rest by weight
//! (never below their minimum), and each cell is clipped to its own rectangle
//! so nothing can paint over a neighbour.

use eframe::egui::{self, Align, Layout, RichText, Ui};

use super::theme::Theme;
use super::widgets;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Col {
    /// Exactly this wide.
    Fixed(f32),
    /// Share of the remaining width by weight, never below `min`.
    Flex { weight: f32, min: f32 },
}

pub const fn flex(weight: f32, min: f32) -> Col {
    Col::Flex { weight, min }
}

/// Pure: column widths for `available` points with `gap` between columns.
pub fn widths(available: f32, gap: f32, cols: &[Col]) -> Vec<f32> {
    let gaps = gap * cols.len().saturating_sub(1) as f32;
    let fixed: f32 = cols.iter().map(|c| if let Col::Fixed(w) = c { *w } else { 0.0 }).sum();
    let free = (available - gaps - fixed).max(0.0);
    // A flex column raised to its minimum takes that width from the others:
    // pin it at its minimum and share what is left among the rest, until no
    // share falls below its minimum. Otherwise the row ends up wider than
    // the space it was given.
    let mut pinned = vec![false; cols.len()];
    loop {
        let pinned_w: f32 = cols
            .iter()
            .zip(&pinned)
            .filter(|(_, p)| **p)
            .map(|(c, _)| if let Col::Flex { min, .. } = c { *min } else { 0.0 })
            .sum();
        let left = (free - pinned_w).max(0.0);
        let weight: f32 = cols
            .iter()
            .zip(&pinned)
            .filter(|(_, p)| !**p)
            .map(|(c, _)| if let Col::Flex { weight, .. } = c { *weight } else { 0.0 })
            .sum();
        let mut changed = false;
        for (i, c) in cols.iter().enumerate() {
            if let Col::Flex { weight: w, min } = *c {
                if !pinned[i] && (weight <= 0.0 || left * w / weight < min) {
                    pinned[i] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            return cols
                .iter()
                .zip(&pinned)
                .map(|(c, p)| match *c {
                    Col::Fixed(w) => w,
                    Col::Flex { min, .. } if *p => min,
                    Col::Flex { weight: w, .. } => left * w / weight,
                })
                .collect();
        }
    }
}

/// Pure: like [`widths`], but when the columns can't fit at their minimum
/// sizes, hides columns in `drop_order` one by one (width 0 = hidden; rows
/// and headers skip it) until they do.
pub fn responsive(available: f32, gap: f32, cols: &[Col], drop_order: &[usize]) -> Vec<f32> {
    let mut shown: Vec<bool> = vec![true; cols.len()];
    let need = |shown: &[bool]| -> f32 {
        let n = shown.iter().filter(|s| **s).count();
        let mins: f32 = cols
            .iter()
            .zip(shown)
            .filter(|(_, s)| **s)
            .map(|(c, _)| match *c {
                Col::Fixed(w) => w,
                Col::Flex { min, .. } => min,
            })
            .sum();
        mins + gap * n.saturating_sub(1) as f32
    };
    for &i in drop_order {
        if need(&shown) <= available {
            break;
        }
        if let Some(s) = shown.get_mut(i) {
            *s = false;
        }
    }
    let visible: Vec<Col> = cols.iter().zip(&shown).filter(|(_, s)| **s).map(|(c, _)| *c).collect();
    let mut w = widths(available, gap, &visible).into_iter();
    shown.iter().map(|s| if *s { w.next().unwrap_or(0.0) } else { 0.0 }).collect()
}

/// Widths for the current `ui` (its available width and item spacing).
pub fn layout(ui: &Ui, cols: &[Col]) -> Vec<f32> {
    widths(ui.available_width(), ui.spacing().item_spacing.x, cols)
}

/// [`responsive`] for the current `ui`.
pub fn layout_dropping(ui: &Ui, cols: &[Col], drop_order: &[usize]) -> Vec<f32> {
    responsive(ui.available_width(), ui.spacing().item_spacing.x, cols, drop_order)
}

/// One cell: exactly `w` wide, vertically centred, clipped to itself. A
/// hidden column (width 0) adds nothing and returns None.
///
/// Content wider than the cell is clipped and never widens it: the content
/// goes in an inner `Ui`, and the cell then takes exactly `w` from the row
/// (and the content's height, so wrapped text still makes the row taller).
/// 0.8.0 let an overflowing cell (Admin and Restart side by side) push the
/// later columns right and widen every card below it.
pub fn cell<R>(ui: &mut Ui, w: f32, min_h: f32, add: impl FnOnce(&mut Ui) -> R) -> Option<R> {
    if w <= 0.0 {
        return None;
    }
    ui.allocate_ui_with_layout(egui::vec2(w, min_h), Layout::left_to_right(Align::Center), |ui| {
        ui.set_width(w);
        ui.set_min_height(min_h);
        let cell = ui.max_rect();
        let mut inner =
            ui.new_child(egui::UiBuilder::new().max_rect(cell).layout(Layout::left_to_right(Align::Center)));
        // Clip sideways only: wrapped text may make the row taller.
        let clip = inner.clip_rect();
        let x = cell.x_range().intersection(clip.x_range());
        inner.set_clip_rect(egui::Rect::from_x_y_ranges(x, clip.y_range()));
        let r = add(&mut inner);
        let used = inner.min_rect();
        let y = egui::Rangef::new(used.top().min(cell.top()), used.bottom().max(cell.bottom()));
        ui.advance_cursor_after_rect(egui::Rect::from_x_y_ranges(cell.x_range(), y));
        r
    })
    .inner
    .into()
}

/// One row; `f(column, ui)` fills each cell. The row is softly highlighted
/// under the pointer, which makes wide tables easier to follow.
pub fn row(ui: &mut Ui, widths: &[f32], min_h: f32, f: impl FnMut(usize, &mut Ui)) {
    row_impl(ui, widths, min_h, true, f);
}

fn row_impl(ui: &mut Ui, widths: &[f32], min_h: f32, hover: bool, mut f: impl FnMut(usize, &mut Ui)) {
    let bg = ui.painter().add(egui::Shape::Noop);
    let r = ui.horizontal(|ui| {
        for (i, w) in widths.iter().enumerate() {
            cell(ui, *w, min_h, |ui| f(i, ui));
        }
    });
    if hover && ui.rect_contains_pointer(r.response.rect) {
        let rect = r.response.rect.expand2(egui::vec2(6.0, 2.0));
        ui.painter().set(bg, egui::Shape::rect_filled(rect, 5, ui.visuals().faint_bg_color));
    }
}

/// Header row of muted column titles.
pub fn header(ui: &mut Ui, t: &Theme, widths: &[f32], titles: &[&str]) {
    row_impl(ui, widths, 18.0, false, |i, ui| widgets::column_header(ui, t, titles.get(i).copied().unwrap_or("")));
    let y = ui.cursor().top() - ui.spacing().item_spacing.y / 2.0;
    let x = ui.max_rect().x_range();
    ui.painter().hline(x, y, egui::Stroke::new(1.0_f32, t.separator()));
}

/// Single-line text with an ellipsis, and exactly one tooltip: `hover` if
/// given, otherwise the full text when it is cut. (egui's own truncating
/// `Label` adds a full-text tooltip by itself whenever it elides, so a
/// Label plus `on_hover_text` showed two boxes; this paints the text itself.)
pub fn text(ui: &mut Ui, text: RichText, hover: &str) -> egui::Response {
    text_sense(ui, text, hover, egui::Sense::hover())
}

/// [`text`] that can also be clicked.
pub fn text_sense(ui: &mut Ui, text: RichText, hover: &str, sense: egui::Sense) -> egui::Response {
    text_rows(ui, text, hover, sense, 1)
}

/// Like [`text_sense`], but wraps onto up to `max_rows` lines before the
/// ellipsis (the row grows only when a long name needs it).
pub fn text_rows(ui: &mut Ui, text: RichText, hover: &str, sense: egui::Sense, max_rows: usize) -> egui::Response {
    let mut job = egui::WidgetText::from(text).into_layout_job(ui.style(), egui::FontSelection::Default, Align::Center);
    job.wrap = egui::text::TextWrapping {
        max_width: ui.available_width(),
        max_rows: max_rows.max(1),
        // One line: cut anywhere (like a truncating Label); more: whole words.
        break_anywhere: max_rows <= 1,
        overflow_character: Some('…'),
    };
    let galley = ui.fonts(|f| f.layout_job(job));
    let (rect, resp) = ui.allocate_exact_size(galley.size(), sense);
    let kind = if sense.senses_click() { egui::WidgetType::Link } else { egui::WidgetType::Label };
    resp.widget_info(|| egui::WidgetInfo::labeled(kind, ui.is_enabled(), galley.text()));
    if ui.is_rect_visible(rect) {
        ui.painter().galley(rect.min, galley.clone(), ui.visuals().text_color());
        // A clickable cell is a Tab stop: show where focus is (the
        // hyperlink colour is the theme's accent ink, 3:1 on every surface).
        if resp.has_focus() {
            let ring = egui::Stroke::new(1.5_f32, ui.visuals().hyperlink_color);
            ui.painter().rect_stroke(rect.expand(2.0), 4, ring, egui::StrokeKind::Outside);
        }
    }
    let resp = if sense.senses_click() { resp.on_hover_cursor(egui::CursorIcon::PointingHand) } else { resp };
    if !hover.is_empty() {
        resp.on_hover_text(hover)
    } else if galley.elided {
        resp.on_hover_text(galley.text())
    } else {
        resp
    }
}

/// A cell's trailing controls, laid out right to left from the cell's right
/// edge (the first item added sits at the edge).
///
/// egui lets a label in a plain horizontal layout grow past the space it was
/// given, and in a right-to-left row it grows leftwards. The cell clips it,
/// so the *start* of the text went missing ("ckground recording off"). Here
/// any plain label is cut at its end with an ellipsis instead, and
/// [`caption`] keeps a fixed area; neither can be clipped from the left only.
pub fn trailing<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        add(ui)
    })
    .inner
}

/// Muted note-size text beside a control in a [`trailing`] cell: the shared
/// switch caption ([`super::switch::caption`]). It takes the width that is
/// left as a fixed area. Text that doesn't fit rests with an ellipsis and
/// scrolls slowly only while the pointer is over it (never with animations
/// off); the full text is in a tooltip.
pub fn caption(ui: &mut Ui, t: &Theme, text: &str) -> egui::Response {
    super::switch::caption(ui, t, text)
}

/// Text that wraps inside its cell (the row grows instead of overflowing).
pub fn wrapped(ui: &mut Ui, text: RichText) -> egui::Response {
    let w = ui.available_width();
    ui.vertical(|ui| {
        ui.set_width(w);
        ui.add(egui::Label::new(text).wrap())
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_space_exactly_when_it_fits() {
        let cols = [Col::Fixed(100.0), flex(1.0, 50.0), flex(3.0, 50.0)];
        let w = widths(1000.0, 10.0, &cols);
        assert_eq!(w[0], 100.0);
        let total: f32 = w.iter().sum::<f32>() + 20.0;
        assert!((total - 1000.0).abs() < 0.01, "{total}");
        assert!((w[2] / w[1] - 3.0).abs() < 0.01, "shared by weight");
    }

    #[test]
    fn flexible_columns_never_collapse() {
        let cols = [Col::Fixed(400.0), flex(1.0, 140.0), flex(2.0, 120.0)];
        let w = widths(300.0, 8.0, &cols);
        assert_eq!(w[1], 140.0);
        assert_eq!(w[2], 120.0);
        assert_eq!(widths(0.0, 0.0, &[]), Vec::<f32>::new());
    }

    #[test]
    fn a_column_held_at_its_minimum_takes_width_from_the_others() {
        // 592 pt: the 2:1 share would give the first column 149 pt, under
        // its 170 pt minimum; the row must still fit the space exactly.
        let cols = [flex(1.0, 170.0), Col::Fixed(130.0), flex(2.0, 160.0)];
        let w = widths(592.0, 8.0, &cols);
        assert_eq!(w[0], 170.0);
        let total: f32 = w.iter().sum::<f32>() + 16.0;
        assert!((total - 592.0).abs() < 0.01, "{total}");
    }
}

#[cfg(test)]
mod trailing_tests {
    use super::super::theme::ThemeId;
    use super::*;

    /// Lays out one control cell `cell_w` wide (a 36 x 20 switch, then the
    /// text from `add`) and returns (cell rect, text rect).
    fn lay_out(cell_w: f32, add: impl Fn(&mut Ui, &Theme) -> egui::Response) -> (egui::Rect, egui::Rect) {
        let ctx = egui::Context::default();
        let t = Theme::build(ThemeId::default(), None);
        let mut got = None;
        // Two passes: the first one loads the fonts.
        for _ in 0..2 {
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    row(ui, &[cell_w], 30.0, |_, ui| {
                        let cell = ui.max_rect();
                        trailing(ui, |ui| {
                            ui.allocate_exact_size(egui::vec2(36.0, 20.0), egui::Sense::click());
                            got = Some((cell, add(ui, &t).rect));
                        });
                    });
                });
            });
        }
        got.expect("laid out")
    }

    const LONG: &str = "A caption far longer than any control cell could hold on one or even two lines of text";

    /// 0.8.0 showed "ckground recording off": a right-aligned caption that
    /// didn't fit grew leftwards out of its cell and lost its start.
    #[test]
    fn a_caption_beside_a_switch_stays_inside_its_cell() {
        let (_, short) = lay_out(172.0, |ui, t| caption(ui, t, "On"));
        for text in ["Background recording off", "GPU scheduling on", "On", LONG] {
            let (cell, cap) = lay_out(172.0, |ui, t| caption(ui, t, text));
            assert!(cap.left() >= cell.left() - 0.5, "{text}: starts left of its cell ({cap:?} in {cell:?})");
            assert!(cap.right() <= cell.right() + 0.5, "{text}: ends right of its cell");
            assert!((cap.height() - short.height()).abs() < 0.5, "{text}: one line");
        }
    }

    /// A cell whose content is wider than the cell (Admin and Restart side by
    /// side) never moves the next column or widens the row.
    #[test]
    fn an_overflowing_cell_keeps_its_width() {
        let ctx = egui::Context::default();
        let mut lefts = Vec::new();
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let start = ui.cursor().left();
                ui.spacing_mut().item_spacing.x = 8.0;
                row(ui, &[114.0, 24.0, 30.0], 30.0, |i, ui| {
                    lefts.push(ui.max_rect().left() - start);
                    if i == 0 {
                        ui.allocate_exact_size(egui::vec2(60.0, 20.0), egui::Sense::hover());
                        ui.allocate_exact_size(egui::vec2(60.0, 20.0), egui::Sense::hover());
                    }
                });
            });
        });
        assert_eq!(lefts, vec![0.0, 122.0, 154.0], "the later columns start where they should");
    }

    /// The same rule for any plain label in a trailing cell: cut at its end.
    #[test]
    fn a_plain_label_in_a_trailing_cell_is_cut_at_its_end() {
        let (cell, label) = lay_out(172.0, |ui, _| ui.label(LONG));
        assert!(label.left() >= cell.left() - 0.5, "{label:?} in {cell:?}");
        assert!(label.right() <= cell.right() + 0.5);
    }
}

#[cfg(test)]
mod responsive_tests {
    use super::*;

    #[test]
    fn narrow_space_hides_columns_in_order_and_then_fits() {
        let cols = [flex(1.0, 150.0), Col::Fixed(112.0), Col::Fixed(128.0), Col::Fixed(112.0), Col::Fixed(190.0)];
        let wide = responsive(1200.0, 8.0, &cols, &[2, 3]);
        assert!(wide.iter().all(|w| *w > 0.0), "everything shown when it fits");
        let narrow = responsive(620.0, 8.0, &cols, &[2, 3]);
        assert_eq!(narrow[2], 0.0, "first to go");
        assert!(narrow[3] > 0.0, "only as many as needed are hidden");
        let used: f32 = narrow.iter().sum::<f32>() + 8.0 * (narrow.iter().filter(|w| **w > 0.0).count() - 1) as f32;
        assert!(used <= 620.01, "{used}");
        let tiny = responsive(300.0, 8.0, &cols, &[2, 3]);
        assert_eq!((tiny[2], tiny[3]), (0.0, 0.0));
        assert!(tiny[0] >= 150.0 && tiny[4] == 190.0, "never-dropped columns keep their size");
    }
}
