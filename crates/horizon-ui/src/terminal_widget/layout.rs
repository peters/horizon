use egui::{Pos2, Rect, Vec2};
use horizon_core::TerminalSide;

use crate::input;

pub(super) const SCROLLBAR_WIDTH: f32 = 12.0;
pub(super) const SCROLLBAR_GAP: f32 = 8.0;
/// Padding of the scrollbar response around its painted track.
pub(super) const SCROLLBAR_HIT_PADDING: f32 = 2.0;
const MIN_MIRROR_FONT_SIZE: f32 = 1.0;
const SCROLLBAR_EDGE_INSET: f32 = 4.0;
const SCROLLBAR_MIN_TRACK_HEIGHT: f32 = 24.0;

pub(super) struct GridMetrics {
    pub(super) char_width: f32,
    pub(super) line_height: f32,
    pub(super) font_id: egui::FontId,
}

#[derive(Clone, Copy)]
pub(crate) struct TerminalViewportSize {
    pub(crate) rows: u16,
    pub(crate) cols: u16,
    pub(crate) cell_width: u16,
    pub(crate) cell_height: u16,
}

#[derive(Clone, Copy)]
pub(super) struct TerminalLayout {
    pub(super) outer: Rect,
    pub(super) body: Rect,
    pub(super) scrollbar: Rect,
}

pub(super) struct TerminalInteraction {
    pub(super) layout: TerminalLayout,
    pub(super) body: egui::Response,
    pub(super) scrollbar: egui::Response,
}

impl TerminalInteraction {
    /// Clip-aware hit target for pointer events.
    ///
    /// `layout.body` is the full terminal grid and can extend under fixed
    /// overlays such as the settings YAML panel. Widget `interact_rect` is
    /// already intersected with the canvas clip.
    pub(super) fn body_hit_rect(&self) -> Rect {
        self.body.interact_rect
    }

    pub(super) fn scrollbar_hit_rect(&self) -> Rect {
        self.scrollbar.interact_rect
    }
}

/// `scrollbar_bottom_clearance` is the height, in canvas points, that the
/// scrollbar keeps free at the bottom of `available`, so another control can own
/// that corner.
pub(super) fn terminal_layout(
    available: Vec2,
    char_width: f32,
    line_height: f32,
    scrollbar_bottom_clearance: f32,
) -> TerminalLayout {
    let body_size = Vec2::new(
        (available.x - SCROLLBAR_WIDTH - SCROLLBAR_GAP).max(char_width),
        available.y.max(line_height),
    );
    let outer = Rect::from_min_size(
        Pos2::ZERO,
        Vec2::new(body_size.x + SCROLLBAR_WIDTH + SCROLLBAR_GAP, body_size.y),
    );
    let body = Rect::from_min_size(outer.min, body_size);
    let bottom_inset = scrollbar_bottom_inset(outer.height(), scrollbar_bottom_clearance);
    let scrollbar_height = (outer.height() - SCROLLBAR_EDGE_INSET - bottom_inset).max(0.0);
    let scrollbar = Rect::from_min_size(
        Pos2::new(body.max.x + SCROLLBAR_GAP, outer.min.y + SCROLLBAR_EDGE_INSET),
        Vec2::new(SCROLLBAR_WIDTH, scrollbar_height),
    );

    TerminalLayout { outer, body, scrollbar }
}

/// The scrollbar's bottom inset, including the response padding, so its whole
/// hit target stays `scrollbar_bottom_clearance` above the bottom edge. A panel
/// too short for that keeps a minimum track and gives the clearance up instead.
fn scrollbar_bottom_inset(outer_height: f32, scrollbar_bottom_clearance: f32) -> f32 {
    let wanted = (scrollbar_bottom_clearance + SCROLLBAR_HIT_PADDING).max(SCROLLBAR_EDGE_INSET);
    let largest = outer_height - SCROLLBAR_EDGE_INSET - SCROLLBAR_MIN_TRACK_HEIGHT;
    wanted.min(largest.max(SCROLLBAR_EDGE_INSET))
}

pub(crate) fn terminal_viewport_size(available: Vec2, char_width: f32, line_height: f32) -> TerminalViewportSize {
    // Only the body size decides the rows and columns, and no clearance moves it.
    let layout = terminal_layout(available, char_width, line_height, 0.0);

    TerminalViewportSize {
        rows: quantize_dimension(layout.body.height() / line_height).max(1),
        cols: quantize_dimension(layout.body.width() / char_width).max(2),
        cell_width: quantize_dimension(char_width),
        cell_height: quantize_dimension(line_height),
    }
}

pub(super) fn mirror_body_size(available: Vec2) -> Vec2 {
    Vec2::new(
        (available.x - SCROLLBAR_WIDTH - SCROLLBAR_GAP).max(1.0),
        available.y.max(1.0),
    )
}

pub(super) fn mirror_scale_factor(
    body_size: Vec2,
    base_char_width: f32,
    base_line_height: f32,
    rows: u16,
    cols: u16,
) -> f32 {
    let natural_width = f32::from(cols.max(2)) * base_char_width.max(f32::EPSILON);
    let natural_height = f32::from(rows.max(1)) * base_line_height.max(f32::EPSILON);
    let scale_x = body_size.x.max(1.0) / natural_width;
    let scale_y = body_size.y.max(1.0) / natural_height;
    let raw = scale_x.min(scale_y);
    if raw.is_finite() && raw > 0.0 {
        raw.min(1.0)
    } else {
        1.0
    }
}

pub(super) fn quantize_mirror_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        return MIN_MIRROR_FONT_SIZE;
    }
    ((size * 4.0).floor() * 0.25).max(MIN_MIRROR_FONT_SIZE)
}

pub(super) fn scaled_grid_metrics(base: &GridMetrics, body_size: Vec2, rows: u16, cols: u16) -> GridMetrics {
    let scale = mirror_scale_factor(body_size, base.char_width, base.line_height, rows, cols);
    if (scale - 1.0).abs() <= f32::EPSILON {
        return GridMetrics {
            char_width: base.char_width,
            line_height: base.line_height,
            font_id: base.font_id.clone(),
        };
    }
    let font_size = quantize_mirror_font_size(base.font_id.size * scale);
    let max_char_width = body_size.x.max(1.0) / f32::from(cols.max(2));
    let max_line_height = body_size.y.max(1.0) / f32::from(rows.max(1));
    GridMetrics {
        char_width: (base.char_width * scale).min(max_char_width),
        line_height: (base.line_height * scale).min(max_line_height),
        font_id: egui::FontId::new(font_size, base.font_id.family.clone()),
    }
}

pub(super) fn terminal_interaction(
    ui: &mut egui::Ui,
    layout: TerminalLayout,
    panel_id: u64,
    interactive: bool,
) -> TerminalInteraction {
    let (allocated_rect, _) = ui.allocate_exact_size(layout.outer.size(), egui::Sense::hover());
    let layout = TerminalLayout {
        outer: allocated_rect,
        body: layout.body.translate(allocated_rect.min.to_vec2()),
        scrollbar: layout.scrollbar.translate(allocated_rect.min.to_vec2()),
    };
    let body_sense = if interactive {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let scrollbar_sense = if interactive {
        egui::Sense::click_and_drag()
    } else {
        egui::Sense::hover()
    };
    let body = ui.interact(
        layout.body,
        ui.make_persistent_id(("terminal_body", panel_id)),
        body_sense,
    );
    let scrollbar = ui.interact(
        layout.scrollbar.expand2(Vec2::new(2.0, 2.0)),
        ui.make_persistent_id(("terminal_scrollbar", panel_id)),
        scrollbar_sense,
    );

    TerminalInteraction {
        layout,
        body,
        scrollbar,
    }
}

pub(super) fn cell_side(pos: Pos2, body_rect: Rect, metrics: &GridMetrics, point: input::GridPoint) -> TerminalSide {
    let cell_x = body_rect.min.x + usize_to_f32(point.column) * metrics.char_width;
    let mid = cell_x + metrics.char_width / 2.0;
    if pos.x < mid {
        TerminalSide::Left
    } else {
        TerminalSide::Right
    }
}

pub(super) fn grid_point_from_position(
    rect: Rect,
    position: Pos2,
    metrics: &GridMetrics,
    visible_rows: u16,
    visible_cols: u16,
) -> Option<input::GridPoint> {
    if !rect.contains(position) {
        return None;
    }

    let relative = position - rect.min;
    let row = (relative.y / metrics.line_height).floor().max(0.0);
    let column = (relative.x / metrics.char_width).floor().max(0.0);

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        Some(input::GridPoint {
            line: (row as usize).min(usize::from(visible_rows.saturating_sub(1))),
            column: (column as usize).min(usize::from(visible_cols.saturating_sub(1))),
        })
    }
}

pub(super) fn quantize_dimension(value: f32) -> u16 {
    let clamped = if value.is_finite() {
        value.floor().clamp(1.0, f32::from(u16::MAX))
    } else {
        1.0
    };

    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        clamped as u16
    }
}

pub(super) fn quantize_visible_rows(value: usize) -> u16 {
    u16::try_from(value).unwrap_or(u16::MAX)
}

pub(super) fn usize_to_f32(value: usize) -> f32 {
    f32::from(u16::try_from(value).unwrap_or(u16::MAX))
}

pub(super) fn f32_to_usize(value: f32) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    {
        value as usize
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GridMetrics, SCROLLBAR_GAP, SCROLLBAR_HIT_PADDING, SCROLLBAR_MIN_TRACK_HEIGHT, SCROLLBAR_WIDTH, cell_side,
        grid_point_from_position, mirror_body_size, mirror_scale_factor, quantize_dimension, scaled_grid_metrics,
        terminal_layout,
    };
    use egui::{FontId, Pos2, Rect, Vec2};
    use horizon_core::TerminalSide;

    fn metrics() -> GridMetrics {
        GridMetrics {
            char_width: 8.0,
            line_height: 16.0,
            font_id: FontId::monospace(13.0),
        }
    }

    #[test]
    fn terminal_layout_reserves_space_for_scrollbar() {
        let layout = terminal_layout(Vec2::new(400.0, 240.0), 8.0, 16.0, 0.0);

        assert!((layout.body.width() - (400.0 - SCROLLBAR_WIDTH - SCROLLBAR_GAP)).abs() <= f32::EPSILON);
        assert!((layout.outer.width() - 400.0).abs() <= f32::EPSILON);
        assert!(layout.scrollbar.left() >= layout.body.right() + SCROLLBAR_GAP);
    }

    #[test]
    fn scrollbar_bottom_clearance_lifts_the_whole_hit_target() {
        let available = Vec2::new(400.0, 240.0);
        let clearance = 24.0;
        let layout = terminal_layout(available, 8.0, 16.0, clearance);

        let hit_bottom = layout.scrollbar.max.y + SCROLLBAR_HIT_PADDING;
        assert!((hit_bottom - (available.y - clearance)).abs() <= f32::EPSILON);
        assert!(
            (layout.scrollbar.min.y - 4.0).abs() <= f32::EPSILON,
            "the top inset is unchanged"
        );

        let without_clearance = terminal_layout(available, 8.0, 16.0, 0.0);
        assert!(without_clearance.scrollbar.height() > layout.scrollbar.height());
    }

    #[test]
    fn a_short_panel_keeps_a_usable_track_instead_of_the_clearance() {
        let layout = terminal_layout(Vec2::new(400.0, 40.0), 8.0, 16.0, 120.0);

        assert!(layout.scrollbar.height() >= SCROLLBAR_MIN_TRACK_HEIGHT);
        assert!(layout.scrollbar.max.y <= layout.outer.max.y);
    }

    #[test]
    fn grid_points_are_clamped_to_visible_terminal_bounds() {
        let rect = Rect::from_min_size(Pos2::new(100.0, 80.0), Vec2::new(80.0, 48.0));
        let point = grid_point_from_position(rect, Pos2::new(179.0, 127.0), &metrics(), 3, 10)
            .expect("point inside terminal grid");

        assert_eq!(point.line, 2);
        assert_eq!(point.column, 9);
    }

    #[test]
    fn cell_side_tracks_pointer_half_within_a_cell() {
        let rect = Rect::from_min_size(Pos2::new(100.0, 80.0), Vec2::new(80.0, 48.0));
        let point = grid_point_from_position(rect, Pos2::new(104.0, 88.0), &metrics(), 3, 10)
            .expect("point inside terminal grid");

        assert_eq!(
            cell_side(Pos2::new(103.0, 88.0), rect, &metrics(), point),
            TerminalSide::Left
        );
        assert_eq!(
            cell_side(Pos2::new(107.0, 88.0), rect, &metrics(), point),
            TerminalSide::Right
        );
    }

    #[test]
    fn quantize_dimension_handles_non_finite_values() {
        assert_eq!(quantize_dimension(f32::NAN), 1);
        assert_eq!(quantize_dimension(f32::INFINITY), 1);
        assert_eq!(quantize_dimension(f32::from(u16::MAX) + 100.0), u16::MAX);
        assert_eq!(quantize_dimension(7.9), 7);
    }

    #[test]
    fn mirror_scaling_fits_273x71_source_inside_520x340_panel_without_clipping() {
        let base = GridMetrics {
            char_width: 7.8,
            line_height: 16.9,
            font_id: FontId::monospace(13.0),
        };
        // Inner body of a 520x340 default panel (titlebar 34px + padding 8px each side).
        let available = Vec2::new(504.0, 290.0);
        let body_size = mirror_body_size(available);
        let (rows, cols) = (71, 273);
        let scaled = scaled_grid_metrics(&base, body_size, rows, cols);
        let layout = terminal_layout(available, scaled.char_width, scaled.line_height, 0.0);

        let total_w = f32::from(cols) * scaled.char_width;
        let total_h = f32::from(rows) * scaled.line_height;
        assert!(
            total_w <= layout.body.width() + 1e-3,
            "all 273 columns must fit inside body width ({total_w} <= {})",
            layout.body.width()
        );
        assert!(
            total_h <= layout.body.height() + 1e-3,
            "all 71 rows including newest row must fit inside body height ({total_h} <= {})",
            layout.body.height()
        );
        assert!(scaled.font_id.size < base.font_id.size);
        assert!(((scaled.font_id.size * 4.0) - (scaled.font_id.size * 4.0).round()).abs() <= f32::EPSILON);

        // Hit-testing with scaled metrics reaches both top-left and bottom-right cells.
        let top_left = grid_point_from_position(
            layout.body,
            Pos2::new(layout.body.min.x + 0.1, layout.body.min.y + 0.1),
            &scaled,
            rows,
            cols,
        )
        .expect("top-left cell");
        assert_eq!((top_left.line, top_left.column), (0, 0));

        let bottom_right_pos = Pos2::new(
            layout.body.min.x + f32::from(cols - 1) * scaled.char_width + scaled.char_width * 0.5,
            layout.body.min.y + f32::from(rows - 1) * scaled.line_height + scaled.line_height * 0.5,
        );
        assert!(layout.body.contains(bottom_right_pos));
        let bottom_right =
            grid_point_from_position(layout.body, bottom_right_pos, &scaled, rows, cols).expect("bottom-right cell");
        assert_eq!((bottom_right.line, bottom_right.column), (70, 272));
    }

    #[test]
    fn mirror_scaling_does_not_upscale_small_source_terminal() {
        let base = metrics();
        let body_size = mirror_body_size(Vec2::new(504.0, 290.0));
        assert!((mirror_scale_factor(body_size, base.char_width, base.line_height, 8, 46) - 1.0).abs() <= f32::EPSILON);
        let scaled = scaled_grid_metrics(&base, body_size, 8, 46);
        assert!((scaled.char_width - base.char_width).abs() <= f32::EPSILON);
        assert!((scaled.line_height - base.line_height).abs() <= f32::EPSILON);
        assert!((scaled.font_id.size - base.font_id.size).abs() <= f32::EPSILON);
    }
}
