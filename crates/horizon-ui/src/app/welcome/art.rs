//! The small drawing of each tile, made of plain shapes.
//!
//! Each drawing is static: it takes only the size of its band and theme tokens,
//! so both dark and light themes draw their own palette.

use egui::{CornerRadius, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};

use crate::theme;

use super::tiles::WelcomeTile;

/// The height of the band of a drawing.
pub(in crate::app) const ART_HEIGHT: f32 = 92.0;
/// The height of the drawing band of the compact form of the page: the tallest
/// band that keeps the four choices of a window of 1000 by 700 points whole.
pub(in crate::app) const ART_COMPACT_HEIGHT: f32 = 30.0;
/// The width that the drawings are drawn for.
pub(in crate::app) const ART_WIDTH: f32 = 210.0;
/// The corner radius of the band of a drawing.
pub(in crate::app) const BAND_RADIUS: u8 = 10;
/// The corner radius of a shape inside a drawing.
const SHAPE_RADIUS: u8 = 5;

/// The shapes of the drawing of `tile`, in the coordinates of its band: the
/// origin is the top-left corner of the band and it is `size` large.
pub(in crate::app) fn drawing(tile: WelcomeTile, size: Vec2) -> Vec<Shape> {
    let painter = Drawing {
        size,
        shapes: Vec::new(),
    };
    match tile {
        WelcomeTile::Agents => agents(painter),
        WelcomeTile::Folder => folder(painter),
        WelcomeTile::Machine => machine(painter),
        WelcomeTile::Browser => browser(&painter),
    }
}

/// One drawing in progress: the band that it draws in, and the shapes so far.
struct Drawing {
    size: Vec2,
    shapes: Vec<Shape>,
}

impl Drawing {
    /// The centre of the band, moved by `offset`.
    fn at(&self, offset: Vec2) -> Pos2 {
        let center = self.size * 0.5;
        pos2(center.x + offset.x, center.y + offset.y)
    }

    /// A rectangle of `size` centred on the band, moved by `offset`.
    fn rect(&self, offset: Vec2, size: Vec2) -> Rect {
        Rect::from_center_size(self.at(offset), size)
    }

    fn panel(&mut self, offset: Vec2, size: Vec2, outline: egui::Color32) {
        let rect = self.rect(offset, size);
        let radius = CornerRadius::same(SHAPE_RADIUS);
        self.shapes
            .push(Shape::rect_filled(rect, radius, theme::PANEL_BG_ALT()));
        self.shapes.push(Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, outline),
            StrokeKind::Inside,
        ));
        let strip = Rect::from_min_size(rect.min, vec2(rect.width(), 7.0));
        self.shapes.push(Shape::rect_filled(
            strip,
            CornerRadius::same(SHAPE_RADIUS),
            theme::PANEL_BG(),
        ));
    }

    fn line(&mut self, offset: Vec2, width: f32, color: egui::Color32) {
        let rect = self.rect(offset, vec2(width, 2.0));
        self.shapes.push(Shape::rect_filled(rect, CornerRadius::same(1), color));
    }

    fn outline_box(&mut self, offset: Vec2, size: Vec2, outline: egui::Color32, fill: egui::Color32, lines: u8) {
        let rect = self.rect(offset, size);
        let radius = CornerRadius::same(8);
        self.shapes.push(Shape::rect_filled(rect, radius, fill));
        self.shapes.push(Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, outline),
            StrokeKind::Inside,
        ));
        for index in 0..lines {
            let y = f32::from(index);
            let width = rect.width() - 20.0;
            let line = Rect::from_min_size(pos2(rect.min.x + 10.0, rect.min.y + 20.0 + y * 9.0), vec2(width, 2.0));
            self.shapes
                .push(Shape::rect_filled(line, CornerRadius::same(1), outline));
        }
    }
}

/// Three agent panels side by side; the middle one waits for the person.
fn agents(mut drawing: Drawing) -> Vec<Shape> {
    let width = 46.0;
    let height = 58.0;
    for (index, offset) in [-56.0_f32, 0.0, 56.0].iter().enumerate() {
        let waiting = index == 1;
        let outline = if waiting {
            theme::PALETTE_YELLOW()
        } else {
            theme::BORDER_STRONG()
        };
        drawing.panel(vec2(*offset, 0.0), vec2(width, height), outline);
        if waiting {
            let rect = drawing.rect(vec2(*offset, 0.0), vec2(width, height));
            let strip = Rect::from_min_size(rect.min, vec2(rect.width(), 7.0));
            drawing.shapes.push(Shape::rect_filled(
                strip,
                CornerRadius::same(SHAPE_RADIUS),
                theme::alpha(theme::PALETTE_YELLOW(), 90),
            ));
        }
    }
    drawing.shapes
}

/// A project folder frame holding two workspace panels side by side.
fn folder(mut drawing: Drawing) -> Vec<Shape> {
    let body = drawing.rect(vec2(0.0, 4.0), vec2(124.0, 54.0));
    let tab = Rect::from_min_size(pos2(body.min.x, body.min.y - 8.0), vec2(44.0, 10.0));
    let tab_radius = CornerRadius {
        nw: 5,
        ne: 5,
        sw: 0,
        se: 0,
    };
    drawing.shapes.push(Shape::rect_filled(
        tab,
        tab_radius,
        theme::alpha(theme::PALETTE_GREEN(), 36),
    ));
    drawing.shapes.push(Shape::rect_stroke(
        tab,
        tab_radius,
        Stroke::new(1.0, theme::PALETTE_GREEN()),
        StrokeKind::Inside,
    ));
    let body_radius = CornerRadius {
        nw: 0,
        ne: 8,
        sw: 8,
        se: 8,
    };
    drawing.shapes.push(Shape::rect_filled(
        body,
        body_radius,
        theme::alpha(theme::PALETTE_GREEN(), 18),
    ));
    drawing.shapes.push(Shape::rect_stroke(
        body,
        body_radius,
        Stroke::new(1.0, theme::PALETTE_GREEN()),
        StrokeKind::Inside,
    ));
    drawing.panel(vec2(-28.0, 4.0), vec2(48.0, 34.0), theme::BORDER_STRONG());
    drawing.panel(vec2(28.0, 4.0), vec2(48.0, 34.0), theme::BORDER_STRONG());
    drawing.shapes
}

/// A small panel, a line to a bigger machine, and its lines of text.
fn machine(mut drawing: Drawing) -> Vec<Shape> {
    drawing.panel(vec2(-84.0, 0.0), vec2(34.0, 26.0), theme::BORDER_STRONG());
    drawing.line(vec2(-56.0, 0.0), 20.0, theme::BORDER_STRONG());
    drawing.outline_box(
        vec2(14.0, 0.0),
        vec2(62.0, 62.0),
        theme::ACCENT(),
        theme::alpha(theme::ACCENT(), 30),
        3,
    );
    drawing.shapes
}

/// A browser window with its title strip, signed-in dot, and two page lines.
fn browser(drawing: &Drawing) -> Vec<Shape> {
    let size = vec2(132.0, 66.0);
    let rect = drawing.rect(Vec2::ZERO, size);
    let radius = CornerRadius::same(7);
    let mut shapes = Vec::new();
    shapes.push(Shape::rect_filled(rect, radius, theme::PANEL_BG_ALT()));
    shapes.push(Shape::rect_stroke(
        rect,
        radius,
        Stroke::new(1.0, theme::BORDER_STRONG()),
        StrokeKind::Inside,
    ));
    let title = Rect::from_min_size(rect.min, vec2(rect.width(), 16.0));
    shapes.push(Shape::rect_filled(
        title,
        CornerRadius {
            nw: 7,
            ne: 7,
            sw: 0,
            se: 0,
        },
        theme::PANEL_BG(),
    ));
    shapes.push(Shape::circle_filled(
        pos2(title.min.x + 9.0, title.center().y),
        3.0,
        theme::PALETTE_GREEN(),
    ));
    let address = Rect::from_min_size(pos2(title.min.x + 16.0, title.center().y - 2.5), vec2(60.0, 5.0));
    shapes.push(Shape::rect_filled(
        address,
        CornerRadius::same(3),
        theme::BORDER_STRONG(),
    ));
    for (index, width) in [(0_u8, 0.7_f32), (1_u8, 0.45_f32)] {
        let y = f32::from(index);
        let line = Rect::from_min_size(
            pos2(rect.min.x + 10.0, rect.min.y + 28.0 + y * 12.0),
            vec2((rect.width() - 20.0) * width, 2.0),
        );
        shapes.push(Shape::rect_filled(line, CornerRadius::same(1), theme::BORDER_STRONG()));
    }
    shapes
}

/// The band of a drawing: the quiet plate that every drawing stands on.
pub(in crate::app) fn band(rect: Rect) -> Vec<Shape> {
    let radius = CornerRadius::same(BAND_RADIUS);
    vec![
        Shape::rect_filled(rect, radius, theme::PANEL_BG()),
        Shape::rect_stroke(
            rect,
            radius,
            Stroke::new(1.0, theme::BORDER_SUBTLE()),
            StrokeKind::Inside,
        ),
    ]
}

/// The band of a drawing and its shapes, in the coordinates of the band.
pub(in crate::app) fn local(tile: WelcomeTile, size: Vec2) -> Vec<Shape> {
    let mut shapes = band(Rect::from_min_size(Pos2::ZERO, size));
    let mut drawing = drawing(tile, Vec2::new(ART_WIDTH, ART_HEIGHT));
    let scale = (size.x / ART_WIDTH).min(size.y / ART_HEIGHT).clamp(0.0, 1.0);
    if (scale - 1.0).abs() > f32::EPSILON {
        let middle = Vec2::new((size.x - ART_WIDTH * scale) * 0.5, (size.y - ART_HEIGHT * scale) * 0.5);
        for shape in &mut drawing {
            shape.scale(scale);
            shape.translate(middle);
        }
    } else {
        let middle = Vec2::new((size.x - ART_WIDTH) * 0.5, 0.0);
        for shape in &mut drawing {
            shape.translate(middle);
        }
    }
    shapes.extend(drawing);
    shapes
}

#[cfg(test)]
mod tests {
    use egui::{Vec2, vec2};

    use super::{ART_HEIGHT, ART_WIDTH, WelcomeTile, drawing, local};

    #[test]
    fn every_tile_draws_shapes_inside_its_band() {
        let size = Vec2::new(240.0, ART_HEIGHT);
        for tile in WelcomeTile::ALL {
            let shapes = drawing(tile, size);
            assert!(!shapes.is_empty(), "{tile:?} draws something");
            for shape in &shapes {
                let bounds = shape.visual_bounding_rect();
                assert!(
                    bounds.min.x >= -1.0 && bounds.max.x <= size.x + 1.0,
                    "{tile:?} stays inside its band: {bounds:?}"
                );
                assert!(
                    bounds.min.y >= -1.0 && bounds.max.y <= size.y + 1.0,
                    "{tile:?} stays inside its band: {bounds:?}"
                );
            }
        }
    }

    #[test]
    fn the_band_moves_the_drawing_to_its_place() {
        let rect = egui::Rect::from_min_size(egui::pos2(30.0, 40.0), vec2(240.0, ART_HEIGHT));
        let mut shapes = local(WelcomeTile::Browser, rect.size());
        for shape in &mut shapes {
            shape.translate(rect.min.to_vec2());
        }
        assert!(!shapes.is_empty());
        let moved = shapes
            .iter()
            .map(egui::Shape::visual_bounding_rect)
            .reduce(egui::Rect::union)
            .expect("a drawing");
        assert!(
            moved.min.x >= rect.min.x - 1.0 && moved.max.x <= rect.max.x + 1.0,
            "the drawing is inside its band: {moved:?}"
        );
    }

    #[test]
    fn a_band_that_is_too_small_draws_the_drawing_smaller() {
        for (width, height) in [(ART_WIDTH, ART_HEIGHT), (150.0, ART_HEIGHT), (240.0, 46.0)] {
            let size = vec2(width, height);
            for tile in WelcomeTile::ALL {
                let shapes = local(tile, size);
                for shape in &shapes {
                    let bounds = shape.visual_bounding_rect();
                    assert!(
                        bounds.min.x >= -1.0 && bounds.max.x <= size.x + 1.0,
                        "{tile:?} of {size:?} stays inside it: {bounds:?}"
                    );
                    assert!(
                        bounds.min.y >= -1.0 && bounds.max.y <= size.y + 1.0,
                        "{tile:?} of {size:?} stays inside it: {bounds:?}"
                    );
                }
            }
        }
    }
}
