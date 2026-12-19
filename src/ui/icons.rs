//! Sidebar icons, drawn with egui strokes from Lucide geometry
//! (https://lucide.dev, ISC licence; see docs/THIRD_PARTY.md).
//!
//! Coordinates are Lucide's 24 x 24 viewBox, scaled to the target rect
//! (16 pt in the sidebar) with a 1.5 pt stroke. Arcs from the SVG paths are
//! written as centre + start/end angle (degrees, y down, increasing =
//! clockwise on screen). Used by the sidebar and the Overview stat cards.
//!
//! | Icon        | Lucide icon      |
//! |-------------|------------------|
//! | Overview    | layout-dashboard |
//! | Optimize    | layers           |
//! | Performance | gauge            |
//! | Network     | network          |
//! | Gaming      | gamepad          |
//! | System      | cpu              |
//! | History     | history          |
//! | Settings    | settings-2       |

use eframe::egui::epaint::{CircleShape, PathShape};
use eframe::egui::{Color32, Pos2, Rect, Shape, Stroke};

use crate::ui::pages::Group;

/// Sidebar icons: one per category, plus History and Settings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Icon {
    Overview,
    Optimize,
    Performance,
    Network,
    Gaming,
    System,
    History,
    Settings,
}

impl Icon {
    pub fn of_group(g: Group) -> Icon {
        match g {
            Group::Overview => Icon::Overview,
            Group::Optimize => Icon::Optimize,
            Group::Performance => Icon::Performance,
            Group::Network => Icon::Network,
            Group::Gaming => Icon::Gaming,
            Group::System => Icon::System,
        }
    }
}

/// Icon size in points.
pub const SIZE: f32 = 16.0;
/// Stroke width in points.
pub const STROKE: f32 = 1.5;
/// Lucide viewBox size.
const VIEW: f32 = 24.0;

/// Collects the shapes of one icon in viewBox coordinates.
struct Pen {
    origin: Pos2,
    scale: f32,
    stroke: Stroke,
    shapes: Vec<Shape>,
}

impl Pen {
    fn new(rect: Rect, color: Color32) -> Pen {
        Pen { origin: rect.min, scale: rect.width() / VIEW, stroke: Stroke::new(STROKE, color), shapes: Vec::new() }
    }

    fn p(&self, x: f32, y: f32) -> Pos2 {
        self.origin + eframe::egui::vec2(x, y) * self.scale
    }

    /// Points along an arc (viewBox units, degrees, either direction).
    fn arc(&self, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) -> Vec<Pos2> {
        // About one segment per 1.5 pt of arc length: smooth at 16 pt.
        let len = (a1 - a0).abs().to_radians() * r * self.scale;
        let n = ((len / 1.5).ceil() as usize).max(2);
        (0..=n)
            .map(|i| {
                let a = (a0 + (a1 - a0) * i as f32 / n as f32).to_radians();
                self.p(cx + r * a.cos(), cy + r * a.sin())
            })
            .collect()
    }

    /// Open polyline through viewBox points.
    fn line(&mut self, pts: &[(f32, f32)]) {
        let pts = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.open(pts);
    }

    fn open(&mut self, pts: Vec<Pos2>) {
        self.shapes.push(Shape::Path(PathShape::line(pts, self.stroke)));
    }

    /// Rounded rectangle outline (`rx` in viewBox units).
    fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32) {
        let mut pts = Vec::new();
        pts.extend(self.arc(x + w - r, y + r, r, -90.0, 0.0));
        pts.extend(self.arc(x + w - r, y + h - r, r, 0.0, 90.0));
        pts.extend(self.arc(x + r, y + h - r, r, 90.0, 180.0));
        pts.extend(self.arc(x + r, y + r, r, 180.0, 270.0));
        self.shapes.push(Shape::Path(PathShape::closed_line(pts, self.stroke)));
    }

    fn circle(&mut self, cx: f32, cy: f32, r: f32) {
        let c = self.p(cx, cy);
        self.shapes.push(Shape::Circle(CircleShape::stroke(c, r * self.scale, self.stroke)));
    }

    /// Lucide's zero-length round-capped segments ("dots").
    fn dot(&mut self, x: f32, y: f32) {
        let c = self.p(x, y);
        self.shapes.push(Shape::Circle(CircleShape::filled(c, self.stroke.width / 2.0, self.stroke.color)));
    }
}

/// Shapes of `icon`, fitted to the square `rect`.
pub fn shapes(icon: Icon, rect: Rect, color: Color32) -> Vec<Shape> {
    let mut pen = Pen::new(rect, color);
    match icon {
        Icon::Overview => {
            // layout-dashboard
            pen.rect(3.0, 3.0, 7.0, 9.0, 1.0);
            pen.rect(14.0, 3.0, 7.0, 5.0, 1.0);
            pen.rect(14.0, 12.0, 7.0, 9.0, 1.0);
            pen.rect(3.0, 16.0, 7.0, 5.0, 1.0);
        }
        Icon::Optimize => {
            // layers: three stacked rhombi
            pen.line(&[(12.0, 2.0), (2.0, 7.0), (12.0, 12.0), (22.0, 7.0), (12.0, 2.0)]);
            pen.line(&[(2.0, 12.0), (12.0, 17.0), (22.0, 12.0)]);
            pen.line(&[(2.0, 17.0), (12.0, 22.0), (22.0, 17.0)]);
        }
        Icon::Performance => {
            // gauge: m12 14 4-4; M3.34 19 a10 10 0 1 1 17.32 0
            pen.line(&[(12.0, 14.0), (16.0, 10.0)]);
            let dial = pen.arc(12.0, 14.0, 10.0, 150.0, 390.0);
            pen.open(dial);
        }
        Icon::Network => {
            // network
            pen.rect(16.0, 16.0, 6.0, 6.0, 1.0);
            pen.rect(2.0, 16.0, 6.0, 6.0, 1.0);
            pen.rect(9.0, 2.0, 6.0, 6.0, 1.0);
            // M5 16v-3a1 1 0 0 1 1-1h12a1 1 0 0 1 1 1v3
            let mut bus = vec![pen.p(5.0, 16.0)];
            bus.extend(pen.arc(6.0, 13.0, 1.0, 180.0, 270.0));
            bus.extend(pen.arc(18.0, 13.0, 1.0, 270.0, 360.0));
            bus.push(pen.p(19.0, 16.0));
            pen.open(bus);
            pen.line(&[(12.0, 12.0), (12.0, 8.0)]);
        }
        Icon::Gaming => {
            // gamepad
            pen.line(&[(6.0, 12.0), (10.0, 12.0)]);
            pen.line(&[(8.0, 10.0), (8.0, 14.0)]);
            pen.dot(15.0, 13.0);
            pen.dot(18.0, 11.0);
            pen.rect(2.0, 6.0, 20.0, 12.0, 2.0);
        }
        Icon::System => {
            // cpu
            pen.rect(4.0, 4.0, 16.0, 16.0, 2.0);
            pen.rect(9.0, 9.0, 6.0, 6.0, 1.0);
            for v in [9.0, 15.0] {
                pen.line(&[(v, 2.0), (v, 4.0)]);
                pen.line(&[(v, 20.0), (v, 22.0)]);
                pen.line(&[(2.0, v), (4.0, v)]);
                pen.line(&[(20.0, v), (22.0, v)]);
            }
        }
        Icon::History => {
            // history: M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8
            let mut ring = pen.arc(12.0, 12.0, 9.0, 180.0, -90.0);
            ring.extend(pen.arc(12.04, 12.75, 9.75, -90.2, -134.0));
            ring.push(pen.p(3.0, 8.0));
            pen.open(ring);
            pen.line(&[(3.0, 3.0), (3.0, 8.0), (8.0, 8.0)]);
            pen.line(&[(12.0, 7.0), (12.0, 12.0), (16.0, 14.0)]);
        }
        Icon::Settings => {
            // settings-2
            pen.line(&[(20.0, 7.0), (11.0, 7.0)]);
            pen.line(&[(14.0, 17.0), (5.0, 17.0)]);
            pen.circle(17.0, 17.0, 3.0);
            pen.circle(7.0, 7.0, 3.0);
        }
    }
    pen.shapes
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::pos2;

    const ALL: [Icon; 8] = [
        Icon::Overview,
        Icon::Optimize,
        Icon::Performance,
        Icon::Network,
        Icon::Gaming,
        Icon::System,
        Icon::History,
        Icon::Settings,
    ];

    #[test]
    fn every_page_has_an_icon_inside_its_box() {
        let rect = Rect::from_min_size(pos2(40.0, 100.0), eframe::egui::vec2(SIZE, SIZE));
        for page in ALL {
            let shapes = shapes(page, rect, Color32::WHITE);
            assert!(!shapes.is_empty(), "{page:?}");
            for s in &shapes {
                let b = s.visual_bounding_rect();
                // Strokes may reach half the stroke width past the viewBox edge.
                assert!(rect.expand(STROKE).contains_rect(b), "{page:?}: {b:?} outside {rect:?}");
            }
        }
        // Every category has its icon.
        for g in Group::ALL {
            assert!(ALL.contains(&Icon::of_group(g)));
        }
    }

    #[test]
    fn icons_use_the_given_colour_and_stroke() {
        let rect = Rect::from_min_size(Pos2::ZERO, eframe::egui::vec2(SIZE, SIZE));
        let c = Color32::from_rgb(1, 2, 3);
        for page in ALL {
            for s in shapes(page, rect, c) {
                match s {
                    Shape::Path(p) => {
                        assert_eq!(p.stroke.width, STROKE);
                        assert_eq!(p.stroke.color, eframe::egui::epaint::ColorMode::Solid(c));
                    }
                    Shape::Circle(ci) => assert!(ci.stroke.color == c || ci.fill == c, "{page:?}"),
                    other => panic!("{page:?}: unexpected shape {other:?}"),
                }
            }
        }
    }

    #[test]
    fn arcs_reach_their_end_points() {
        // gauge dial ends at Lucide's (3.34, 19) and (20.66, 19).
        let pen = Pen::new(Rect::from_min_size(Pos2::ZERO, eframe::egui::vec2(VIEW, VIEW)), Color32::WHITE);
        let dial = pen.arc(12.0, 14.0, 10.0, 150.0, 390.0);
        let (a, b) = (dial[0], *dial.last().unwrap());
        assert!((a.x - 3.34).abs() < 0.01 && (a.y - 19.0).abs() < 0.01, "{a:?}");
        assert!((b.x - 20.66).abs() < 0.01 && (b.y - 19.0).abs() < 0.01, "{b:?}");
        // Passes over the top (y = 4).
        assert!(dial.iter().any(|p| (p.y - 4.0).abs() < 0.05));
        // history: second arc ends at (5.26, 5.74).
        let tail = pen.arc(12.04, 12.75, 9.75, -90.2, -134.0);
        let e = *tail.last().unwrap();
        assert!((e.x - 5.26).abs() < 0.05 && (e.y - 5.74).abs() < 0.05, "{e:?}");
    }
}
