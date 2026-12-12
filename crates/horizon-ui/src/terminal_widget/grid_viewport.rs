use egui::{FontId, Pos2, Rect, Vec2};
use horizon_core::{TerminalGridSize, TerminalSide};

use crate::input::GridPoint;

use super::layout::{quantize_dimension, usize_to_f32};

const MIN_FIT_BOTH_FONT_SIZE: f32 = 1.0;
pub(super) const FIXED_GRID_SCALE_FLOOR: f32 = 0.50;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum GridFit {
    /// Grid matches panel cells (shell panels, panels >= 120x30, `follow_panel`).
    Exact,
    /// Away mirror, remote Fit lease, or resize-budget fallback.
    FitBoth,
    /// Local fixed grid wider than the panel: scale by width down to `floor`,
    /// then scroll horizontally in whole cells.
    FitWidthThenScroll { floor: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct CellMetrics {
    pub font_size: f32,
    pub char_width: f32,
    pub line_height: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GridOffsets {
    pub row0: u16,
    pub col0: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct GridCell {
    pub row0: u16,
    pub col0: u16,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GridViewportInput {
    /// Body size in layer points, after scrollbar reserves.
    pub body: Vec2,
    /// Unscaled base font metrics (13.0 pt, measured char width, 16.9 pt line height).
    pub base: CellMetrics,
    /// Terminal PTY grid dimensions (rows, cols).
    pub grid: TerminalGridSize,
    pub fit: GridFit,
    /// Stored viewport offsets; clamped by [`grid_viewport`].
    pub offsets: GridOffsets,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GridViewport {
    pub font_size: f32,
    /// Scaled cell dimensions in layer points (`x` = column advance, `y` = line height).
    pub cell: Vec2,
    /// `font_size / base.font_size`, in `(0.0, 1.0]`.
    pub scale: f32,
    /// Clamped first visible grid cell.
    pub first: GridCell,
    /// Rows and columns fully or partly shown.
    pub visible: TerminalGridSize,
    /// Maximum horizontal scroll offset (`0` = no horizontal bar).
    pub max_col0: u16,
    /// Maximum vertical grid-window offset (`0` = no vertical grid overflow).
    pub max_row0: u16,
}

#[must_use]
pub(super) fn grid_viewport(input: &GridViewportInput, mut measure: impl FnMut(f32) -> Vec2) -> GridViewport {
    let grid = TerminalGridSize::new(input.grid.rows.max(1), input.grid.cols.max(2));
    let (font_size, cell, visible) = match input.fit {
        GridFit::Exact => (
            input.base.font_size,
            Vec2::new(input.base.char_width, input.base.line_height),
            grid,
        ),
        GridFit::FitBoth => {
            let (size, cell) = fit_both_cell(input.body, input.base, grid, &mut measure);
            (size, cell, grid)
        }
        GridFit::FitWidthThenScroll { floor } => {
            fit_width_then_scroll(input.body, input.base, grid, floor, &mut measure)
        }
    };
    let scale = if input.base.font_size.is_finite() && input.base.font_size > 0.0 {
        (font_size / input.base.font_size).clamp(f32::EPSILON, 1.0)
    } else {
        1.0
    };
    let max_row0 = grid.rows.saturating_sub(visible.rows);
    let max_col0 = grid.cols.saturating_sub(visible.cols);
    let first = GridCell {
        row0: input.offsets.row0.min(max_row0),
        col0: input.offsets.col0.min(max_col0),
    };

    GridViewport {
        font_size,
        cell,
        scale,
        first,
        visible,
        max_col0,
        max_row0,
    }
}

impl GridViewport {
    #[inline]
    #[must_use]
    pub(super) fn font_id(&self) -> FontId {
        FontId::monospace(self.font_size)
    }

    #[inline]
    #[must_use]
    pub(super) fn is_visible(&self, row: usize, col: usize, width_cells: usize) -> bool {
        let width_cells = width_cells.max(1);
        let row0 = usize::from(self.first.row0);
        let col0 = usize::from(self.first.col0);
        let row_end = row0.saturating_add(usize::from(self.visible.rows));
        let col_end = col0.saturating_add(usize::from(self.visible.cols));
        row >= row0 && row < row_end && col < col_end && col.saturating_add(width_cells) > col0
    }

    #[inline]
    #[must_use]
    pub(super) fn cell_rect(&self, body: Rect, row: usize, col: usize) -> Option<Rect> {
        if !self.is_visible(row, col, 1) {
            return None;
        }
        let rel_row = row - usize::from(self.first.row0);
        let rel_col = col - usize::from(self.first.col0);
        let origin = Pos2::new(
            body.min.x + usize_to_f32(rel_col) * self.cell.x,
            body.min.y + usize_to_f32(rel_row) * self.cell.y,
        );
        Some(Rect::from_min_size(origin, self.cell))
    }

    #[inline]
    #[must_use]
    pub(super) fn cell_span_rect(&self, body: Rect, row: usize, col: usize, width_cells: usize) -> Option<Rect> {
        let width_cells = width_cells.max(1);
        if !self.is_visible(row, col, width_cells) {
            return None;
        }
        let rel_row = row - usize::from(self.first.row0);
        let col0 = usize::from(self.first.col0);
        let rel_col = if col >= col0 {
            usize_to_f32(col - col0)
        } else {
            -usize_to_f32(col0 - col)
        };
        let width = if width_cells == 1 {
            self.cell.x
        } else {
            self.cell.x * usize_to_f32(width_cells)
        };
        let origin = Pos2::new(
            body.min.x + rel_col * self.cell.x,
            body.min.y + usize_to_f32(rel_row) * self.cell.y,
        );
        Some(Rect::from_min_size(origin, Vec2::new(width, self.cell.y)))
    }

    #[inline]
    #[must_use]
    pub(super) fn cell_at(&self, body: Rect, pos: Pos2) -> Option<GridPoint> {
        if !body.contains(pos) {
            return None;
        }
        Some(self.cell_at_in_body(body, pos))
    }

    #[inline]
    #[must_use]
    pub(super) fn cell_at_clamped(&self, body: Rect, pos: Pos2) -> GridPoint {
        self.cell_at_in_body(body, body.clamp(pos))
    }

    #[inline]
    fn cell_at_in_body(&self, body: Rect, pos: Pos2) -> GridPoint {
        let relative = pos - body.min;
        let row = (relative.y / self.cell.y).floor().max(0.0);
        let column = (relative.x / self.cell.x).floor().max(0.0);

        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rel_row = (row as usize).min(usize::from(self.visible.rows.saturating_sub(1)));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let rel_col = (column as usize).min(usize::from(self.visible.cols.saturating_sub(1)));

        GridPoint {
            line: usize::from(self.first.row0) + rel_row,
            column: usize::from(self.first.col0) + rel_col,
        }
    }

    #[inline]
    #[must_use]
    pub(super) fn side_at(&self, body: Rect, pos: Pos2, point: GridPoint) -> TerminalSide {
        let rel_col = point.column.saturating_sub(usize::from(self.first.col0));
        let cell_x = body.min.x + usize_to_f32(rel_col) * self.cell.x;
        let mid = cell_x + self.cell.x / 2.0;
        if pos.x < mid {
            TerminalSide::Left
        } else {
            TerminalSide::Right
        }
    }

    #[inline]
    #[must_use]
    pub(super) fn with_col0(mut self, col0: u16) -> Self {
        self.first.col0 = col0.min(self.max_col0);
        self
    }

    #[inline]
    #[must_use]
    pub(super) fn with_row0(mut self, row0: u16) -> Self {
        self.first.row0 = row0.min(self.max_row0);
        self
    }

    #[inline]
    #[must_use]
    pub(super) fn overshoot_rows(&self, overshoot: f32) -> i32 {
        let lines = (overshoot / self.cell.y).ceil().max(1.0);
        #[allow(clippy::cast_possible_truncation)]
        {
            (lines as i32).min(5)
        }
    }

    #[inline]
    #[must_use]
    pub(super) fn overshoot_cols(&self, overshoot: f32) -> u16 {
        let cols = (overshoot / self.cell.x).ceil().max(1.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            (cols as u16).min(5)
        }
    }

    #[inline]
    #[must_use]
    pub(super) fn first_visible_cell(&self) -> (usize, usize) {
        (usize::from(self.first.row0), usize::from(self.first.col0))
    }

    #[inline]
    #[must_use]
    pub(super) fn last_visible_cell(&self) -> (usize, usize) {
        (
            usize::from(self.first.row0) + usize::from(self.visible.rows.saturating_sub(1)),
            usize::from(self.first.col0) + usize::from(self.visible.cols.saturating_sub(1)),
        )
    }

    #[inline]
    #[must_use]
    pub(super) fn vertical_scroll_limit(&self, history_size: usize) -> usize {
        history_size.saturating_add(usize::from(self.max_row0))
    }
}

fn sanitize_extent(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 { value } else { 1.0 }
}

fn sanitize_cell(measured: Vec2) -> Vec2 {
    Vec2::new(sanitize_extent(measured.x), sanitize_extent(measured.y))
}

pub(super) fn quantize_font_size(size: f32) -> f32 {
    if !size.is_finite() {
        return MIN_FIT_BOTH_FONT_SIZE;
    }
    ((size * 4.0).floor() * 0.25).max(MIN_FIT_BOTH_FONT_SIZE)
}

fn visible_rows_for_height(body_h: f32, line_height: f32, grid_rows: u16) -> u16 {
    let lh = line_height.max(f32::EPSILON);
    if f32::from(grid_rows) * lh <= body_h {
        return grid_rows;
    }
    quantize_dimension(body_h / lh).clamp(1, grid_rows)
}

fn fit_width_then_scroll(
    body: Vec2,
    base: CellMetrics,
    grid: TerminalGridSize,
    floor: f32,
    measure: &mut impl FnMut(f32) -> Vec2,
) -> (f32, Vec2, TerminalGridSize) {
    let body_w = sanitize_extent(body.x);
    let body_h = sanitize_extent(body.y);
    let cols = f32::from(grid.cols);
    let base_cw = base.char_width.max(f32::EPSILON);
    let natural_width = cols * base_cw;
    if natural_width <= body_w {
        let cell = Vec2::new(base.char_width, base.line_height);
        let visible_rows = visible_rows_for_height(body_h, cell.y, grid.rows);
        return (base.font_size, cell, TerminalGridSize::new(visible_rows, grid.cols));
    }

    let floor = if floor.is_finite() {
        floor.clamp(f32::EPSILON, 1.0)
    } else {
        FIXED_GRID_SCALE_FLOOR
    };
    let floor_font_size = quantize_font_size(base.font_size * floor).min(base.font_size);
    let scale_x = body_w / natural_width;

    if scale_x >= floor {
        let mut font_size = quantize_font_size(base.font_size * scale_x).clamp(floor_font_size, base.font_size);
        let mut cell = sanitize_cell(measure(font_size));
        if cols * cell.x > body_w && font_size > floor_font_size {
            font_size = (font_size - 0.25).max(floor_font_size);
            cell = sanitize_cell(measure(font_size));
        }
        let visible_rows = visible_rows_for_height(body_h, cell.y, grid.rows);
        (font_size, cell, TerminalGridSize::new(visible_rows, grid.cols))
    } else {
        let font_size = floor_font_size;
        let cell = sanitize_cell(measure(font_size));
        let visible_cols = quantize_dimension(body_w / cell.x).clamp(1, grid.cols);
        let visible_rows = visible_rows_for_height(body_h, cell.y, grid.rows);
        (font_size, cell, TerminalGridSize::new(visible_rows, visible_cols))
    }
}

fn fit_both_cell(
    body: Vec2,
    base: CellMetrics,
    grid: TerminalGridSize,
    measure: &mut impl FnMut(f32) -> Vec2,
) -> (f32, Vec2) {
    let body_w = sanitize_extent(body.x).max(1.0);
    let body_h = sanitize_extent(body.y).max(1.0);
    let cols = f32::from(grid.cols);
    let rows = f32::from(grid.rows);
    let natural_width = cols * base.char_width.max(f32::EPSILON);
    let natural_height = rows * base.line_height.max(f32::EPSILON);
    let scale_x = body_w / natural_width;
    let scale_y = body_h / natural_height;
    let raw = scale_x.min(scale_y);
    let scale = if raw.is_finite() && raw > 0.0 {
        raw.min(1.0)
    } else {
        1.0
    };
    if (scale - 1.0).abs() <= f32::EPSILON {
        return (base.font_size, Vec2::new(base.char_width, base.line_height));
    }

    let mut font_size = quantize_font_size(base.font_size * scale);
    let max_char_width = body_w / cols;
    let max_line_height = body_h / rows;
    if font_size < base.font_size {
        let mut measured = measure(font_size);
        if measured.x > max_char_width && measured.x > f32::EPSILON {
            font_size = quantize_font_size(font_size * (max_char_width / measured.x));
            measured = measure(font_size);
        }
        let char_width = measured.x.min(max_char_width).max(f32::EPSILON);
        let line_height = measured.y.min(max_line_height).max(f32::EPSILON);
        (font_size, Vec2::new(char_width, line_height))
    } else {
        let char_width = (base.char_width * scale).min(max_char_width);
        let line_height = (base.line_height * scale).min(max_line_height);
        (font_size, Vec2::new(char_width, line_height))
    }
}

#[cfg(test)]
pub(crate) use self::tests::forbidden_grid_mapping_lines;

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use egui::{FontId, Pos2, Rect, Vec2};
    use horizon_core::{TerminalGridSize, TerminalSide};

    use super::{
        CellMetrics, FIXED_GRID_SCALE_FLOOR, GridCell, GridFit, GridOffsets, GridViewport, GridViewportInput,
        MIN_FIT_BOTH_FONT_SIZE, grid_viewport,
    };
    use crate::input::GridPoint;
    use crate::terminal_widget::layout::{mirror_body_size, terminal_layout, usize_to_f32};
    use crate::terminal_widget::{FONT_SIZE, LINE_HEIGHT_FACTOR};

    // --- Test-only oracle preserved verbatim from main before grid_viewport ---

    #[derive(Clone, Debug)]
    struct OracleGridMetrics {
        char_width: f32,
        line_height: f32,
        font_id: FontId,
    }

    fn oracle_mirror_scale_factor(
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

    fn oracle_quantize_mirror_font_size(size: f32) -> f32 {
        if !size.is_finite() {
            return MIN_FIT_BOTH_FONT_SIZE;
        }
        ((size * 4.0).floor() * 0.25).max(MIN_FIT_BOTH_FONT_SIZE)
    }

    fn oracle_scaled_grid_metrics(
        base: &OracleGridMetrics,
        body_size: Vec2,
        rows: u16,
        cols: u16,
    ) -> OracleGridMetrics {
        let scale = oracle_mirror_scale_factor(body_size, base.char_width, base.line_height, rows, cols);
        if (scale - 1.0).abs() <= f32::EPSILON {
            return base.clone();
        }
        let font_size = oracle_quantize_mirror_font_size(base.font_id.size * scale);
        let max_char_width = body_size.x.max(1.0) / f32::from(cols.max(2));
        let max_line_height = body_size.y.max(1.0) / f32::from(rows.max(1));
        OracleGridMetrics {
            char_width: (base.char_width * scale).min(max_char_width),
            line_height: (base.line_height * scale).min(max_line_height),
            font_id: FontId::new(font_size, base.font_id.family.clone()),
        }
    }

    fn oracle_mirror_grid_metrics_from_base(
        base: &OracleGridMetrics,
        available: Vec2,
        rows: u16,
        cols: u16,
        measure_char_width: impl Fn(f32) -> f32,
    ) -> OracleGridMetrics {
        let body_size = mirror_body_size(available);
        let mut metrics = oracle_scaled_grid_metrics(base, body_size, rows, cols);
        if metrics.font_id.size < base.font_id.size {
            let max_char_width = body_size.x / f32::from(cols.max(2));
            let max_line_height = body_size.y / f32::from(rows.max(1));
            let mut font_id = metrics.font_id.clone();
            let mut measured_width = measure_char_width(font_id.size);
            if measured_width > max_char_width && measured_width > f32::EPSILON {
                let adjusted = oracle_quantize_mirror_font_size(font_id.size * (max_char_width / measured_width));
                font_id = FontId::monospace(adjusted);
                measured_width = measure_char_width(font_id.size);
            }
            metrics.char_width = measured_width.min(max_char_width).max(f32::EPSILON);
            metrics.line_height = (font_id.size * LINE_HEIGHT_FACTOR)
                .min(max_line_height)
                .max(f32::EPSILON);
            metrics.font_id = font_id;
        }
        metrics
    }

    fn oracle_grid_point_from_position(
        rect: Rect,
        position: Pos2,
        metrics: &OracleGridMetrics,
        visible_rows: u16,
        visible_cols: u16,
    ) -> Option<GridPoint> {
        if !rect.contains(position) {
            return None;
        }
        let relative = position - rect.min;
        let row = (relative.y / metrics.line_height).floor().max(0.0);
        let column = (relative.x / metrics.char_width).floor().max(0.0);
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        {
            Some(GridPoint {
                line: (row as usize).min(usize::from(visible_rows.saturating_sub(1))),
                column: (column as usize).min(usize::from(visible_cols.saturating_sub(1))),
            })
        }
    }

    fn oracle_cell_side(pos: Pos2, body_rect: Rect, metrics: &OracleGridMetrics, point: GridPoint) -> TerminalSide {
        let cell_x = body_rect.min.x + usize_to_f32(point.column) * metrics.char_width;
        let mid = cell_x + metrics.char_width / 2.0;
        if pos.x < mid {
            TerminalSide::Left
        } else {
            TerminalSide::Right
        }
    }

    fn oracle_cell_rect(body_rect: Rect, metrics: &OracleGridMetrics, row: usize, col: usize, wide: bool) -> Rect {
        let x = body_rect.min.x + usize_to_f32(col) * metrics.char_width;
        let y = body_rect.min.y + usize_to_f32(row) * metrics.line_height;
        let width = if wide {
            metrics.char_width * 2.0
        } else {
            metrics.char_width
        };
        Rect::from_min_size(Pos2::new(x, y), Vec2::new(width, metrics.line_height))
    }

    fn oracle_selection_scroll_lines(overshoot: f32, line_height: f32) -> i32 {
        let lines = (overshoot / line_height).ceil().max(1.0);
        #[allow(clippy::cast_possible_truncation)]
        {
            (lines as i32).min(5)
        }
    }

    struct SplitMix64(u64);

    impl SplitMix64 {
        fn next_u64(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        }

        fn range_u16(&mut self, low: u16, high: u16) -> u16 {
            let span = u64::from(high - low) + 1;
            #[allow(clippy::cast_possible_truncation)]
            let offset = (self.next_u64() % span) as u16;
            low + offset
        }

        fn range_f32(&mut self, low: f32, high: f32) -> f32 {
            #[allow(clippy::cast_precision_loss)]
            let unit = ((self.next_u64() >> 40) as f32) / ((1u32 << 24) as f32);
            low + unit * (high - low)
        }
    }

    fn pt_key(pt: GridPoint) -> (usize, usize) {
        (pt.line, pt.column)
    }

    fn default_base() -> CellMetrics {
        CellMetrics {
            font_size: FONT_SIZE,
            char_width: 7.8,
            line_height: FONT_SIZE * LINE_HEIGHT_FACTOR,
        }
    }

    fn linear_measure(font_size: f32) -> Vec2 {
        Vec2::new(font_size * 0.6, font_size * LINE_HEIGHT_FACTOR)
    }

    fn assert_bad_body_sizes_stay_finite(base: CellMetrics) {
        for bad_body in [
            Vec2::ZERO,
            Vec2::new(-10.0, -20.0),
            Vec2::new(f32::NAN, 100.0),
            Vec2::new(100.0, f32::NAN),
            Vec2::new(f32::INFINITY, f32::NEG_INFINITY),
        ] {
            for fit in [
                GridFit::Exact,
                GridFit::FitBoth,
                GridFit::FitWidthThenScroll {
                    floor: FIXED_GRID_SCALE_FLOOR,
                },
            ] {
                let vp = grid_viewport(
                    &GridViewportInput {
                        body: bad_body,
                        base,
                        grid: TerminalGridSize::new(0, 1),
                        fit,
                        offsets: GridOffsets::default(),
                    },
                    linear_measure,
                );
                assert!(vp.font_size.is_finite() && vp.font_size >= MIN_FIT_BOTH_FONT_SIZE);
                assert!(vp.cell.x.is_finite() && vp.cell.x > 0.0);
                assert!(vp.cell.y.is_finite() && vp.cell.y > 0.0);
                assert!(vp.scale.is_finite() && vp.scale > 0.0 && vp.scale <= 1.0);
                assert_eq!(vp.visible.rows, 1);
                assert!(vp.visible.cols >= 1 && vp.visible.cols <= 2);
            }
        }
    }

    #[test]
    fn grid_viewport_table() {
        let base = default_base();

        // Case A: Exact never calls measure and keeps base metrics bit-equal.
        let calls = Cell::new(0usize);
        for (cols, rows) in [(59, 29), (60, 30), (61, 30), (119, 29), (120, 30), (121, 31)] {
            let vp = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(f32::from(cols) * base.char_width, f32::from(rows) * base.line_height),
                    base,
                    grid: TerminalGridSize::new(rows, cols),
                    fit: GridFit::Exact,
                    offsets: GridOffsets { row0: 7, col0: 11 },
                },
                |size| {
                    calls.set(calls.get() + 1);
                    linear_measure(size)
                },
            );
            assert_eq!(calls.get(), 0, "Exact must never invoke measure");
            assert_eq!(vp.font_size.to_bits(), base.font_size.to_bits());
            assert_eq!(vp.cell.x.to_bits(), base.char_width.to_bits());
            assert_eq!(vp.cell.y.to_bits(), base.line_height.to_bits());
            assert_eq!(vp.scale.to_bits(), 1.0f32.to_bits());
            assert_eq!(vp.visible, TerminalGridSize::new(rows, cols));
            assert_eq!(vp.first, GridCell { row0: 0, col0: 0 });
            assert_eq!((vp.max_row0, vp.max_col0), (0, 0));
        }

        // Case B: FitBoth at exact natural size (scale == 1.0) does not upscale or call measure.
        let natural = Vec2::new(80.0 * base.char_width, 24.0 * base.line_height);
        let vp_exact_fit = grid_viewport(
            &GridViewportInput {
                body: natural,
                base,
                grid: TerminalGridSize::new(24, 80),
                fit: GridFit::FitBoth,
                offsets: GridOffsets::default(),
            },
            |size| {
                calls.set(calls.get() + 1);
                linear_measure(size)
            },
        );
        assert_eq!(calls.get(), 0);
        assert_eq!(vp_exact_fit.font_size.to_bits(), base.font_size.to_bits());
        assert_eq!(vp_exact_fit.cell.x.to_bits(), base.char_width.to_bits());
        assert_eq!(vp_exact_fit.cell.y.to_bits(), base.line_height.to_bits());

        // Case B: FitBoth for 273x71 mirror inside 504x290 panel fits without clipping.
        let body = mirror_body_size(Vec2::new(504.0, 290.0));
        let vp_mirror = grid_viewport(
            &GridViewportInput {
                body,
                base,
                grid: TerminalGridSize::new(71, 273),
                fit: GridFit::FitBoth,
                offsets: GridOffsets { row0: 9, col0: 15 },
            },
            |size| {
                calls.set(calls.get() + 1);
                linear_measure(size)
            },
        );
        assert!(calls.get() <= 2);
        assert!(vp_mirror.font_size < base.font_size);
        assert!(273.0 * vp_mirror.cell.x <= body.x + 1e-3);
        assert!(71.0 * vp_mirror.cell.y <= body.y + 1e-3);
        assert_eq!(vp_mirror.visible, TerminalGridSize::new(71, 273));
        assert_eq!(vp_mirror.first, GridCell { row0: 0, col0: 0 });
        assert_eq!((vp_mirror.max_row0, vp_mirror.max_col0), (0, 0));

        // Non-linear wider measure forces the second adjustment step (still <= 2 measure calls).
        calls.set(0);
        let wide_measure = |size: f32| Vec2::new(size * 0.72, size * LINE_HEIGHT_FACTOR);
        let vp_adjusted = grid_viewport(
            &GridViewportInput {
                body: Vec2::new(400.0, 400.0),
                base,
                grid: TerminalGridSize::new(30, 120),
                fit: GridFit::FitBoth,
                offsets: GridOffsets::default(),
            },
            |size| {
                calls.set(calls.get() + 1);
                wide_measure(size)
            },
        );
        assert_eq!(calls.get(), 2, "wider glyph advance triggers the adjustment step");
        assert!(120.0 * vp_adjusted.cell.x <= 400.0 + 1e-3);
        assert_bad_body_sizes_stay_finite(base);
    }

    #[test]
    fn grid_viewport_fit_width_then_scroll_table() {
        let base = default_base();
        let calls = Cell::new(0usize);
        // FitWidthThenScroll: width-only scaling, boundaries 59/60/61 and 119/120/121 cols, 29/30 rows.
        let fixed_fit = GridFit::FitWidthThenScroll {
            floor: FIXED_GRID_SCALE_FLOOR,
        };
        let grid_floor = TerminalGridSize::new(30, 120);

        // At 120 and 121 panel columns with height >= 30 rows (Case A inside FitWidthThenScroll),
        // base metrics stay exact with zero measure calls and zero overflow.
        for (panel_cols, panel_rows) in [(120_u16, 30_u16), (121, 30), (120, 31)] {
            calls.set(0);
            let grid = TerminalGridSize::new(panel_rows.max(30), panel_cols.max(120));
            let vp = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(
                        f32::from(panel_cols) * base.char_width,
                        f32::from(panel_rows) * base.line_height,
                    ),
                    base,
                    grid,
                    fit: fixed_fit,
                    offsets: GridOffsets { row0: 4, col0: 9 },
                },
                |size| {
                    calls.set(calls.get() + 1);
                    linear_measure(size)
                },
            );
            assert_eq!(calls.get(), 0, "width >= natural width must not call measure");
            assert_eq!(vp.font_size.to_bits(), base.font_size.to_bits());
            assert_eq!(vp.cell.x.to_bits(), base.char_width.to_bits());
            assert_eq!(vp.cell.y.to_bits(), base.line_height.to_bits());
            assert_eq!(vp.visible, grid);
            assert_eq!(vp.max_col0, 0);
            assert_eq!(vp.max_row0, 0);
            assert_eq!(vp.first, GridCell { row0: 0, col0: 0 });
        }

        assert_fit_width_then_scroll_case_e(base, fixed_fit, grid_floor);
        assert_fit_width_then_scroll_case_c(base, fixed_fit, grid_floor);
        assert_fit_width_then_scroll_floor_cases(base, fixed_fit, grid_floor);
    }

    fn assert_fit_width_then_scroll_case_e(base: CellMetrics, fixed_fit: GridFit, grid_floor: TerminalGridSize) {
        let calls = Cell::new(0usize);
        // Case E: wide (>= 120 cols) and short (< 30 rows): base 13.0 pt, zero measure calls,
        // vertical overflow only across visible row counts 1, 12, 29.
        for (panel_rows, expected_vis, expected_max_row0) in [(1_u16, 1_u16, 29_u16), (12, 12, 18), (29, 29, 1)] {
            calls.set(0);
            let vp = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(120.0 * base.char_width, f32::from(panel_rows) * base.line_height),
                    base,
                    grid: grid_floor,
                    fit: fixed_fit,
                    offsets: GridOffsets { row0: 25, col0: 9 },
                },
                |size| {
                    calls.set(calls.get() + 1);
                    linear_measure(size)
                },
            );
            assert_eq!(calls.get(), 0, "Case E must not invoke measure");
            assert_eq!(vp.font_size.to_bits(), base.font_size.to_bits());
            assert_eq!(vp.cell.x.to_bits(), base.char_width.to_bits());
            assert_eq!(vp.cell.y.to_bits(), base.line_height.to_bits());
            assert_eq!(vp.visible, TerminalGridSize::new(expected_vis, 120));
            assert_eq!(vp.max_col0, 0);
            assert_eq!(vp.max_row0, expected_max_row0);
            assert_eq!(
                vp.first,
                GridCell {
                    row0: 25_u16.min(expected_max_row0),
                    col0: 0,
                }
            );
            assert_eq!(vp.with_row0(1).first.row0, 1_u16.min(expected_max_row0));
        }
    }

    fn assert_fit_width_then_scroll_case_c(base: CellMetrics, fixed_fit: GridFit, grid_floor: TerminalGridSize) {
        let calls = Cell::new(0usize);
        // Case C: 60, 61, 80, 119 panel columns (0.50 <= s < 1.0): full 120 cols fit, max_col0 == 0,
        // height never changes font_size.
        for panel_cols in [60_u16, 61, 80, 119] {
            calls.set(0);
            let body_w = f32::from(panel_cols) * base.char_width;
            let tall = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(body_w, 800.0),
                    base,
                    grid: grid_floor,
                    fit: fixed_fit,
                    offsets: GridOffsets { row0: 0, col0: 12 },
                },
                |size| {
                    calls.set(calls.get() + 1);
                    linear_measure(size)
                },
            );
            assert!(calls.get() <= 2);
            let short = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(body_w, 120.0),
                    base,
                    grid: grid_floor,
                    fit: fixed_fit,
                    offsets: GridOffsets { row0: 0, col0: 12 },
                },
                linear_measure,
            );
            assert_eq!(
                tall.font_size.to_bits(),
                short.font_size.to_bits(),
                "height must never shrink text (panel_cols={panel_cols})"
            );
            assert!(tall.font_size >= 6.5 && tall.font_size < base.font_size);
            assert_eq!((tall.font_size * 4.0).fract(), 0.0, "quantized to 0.25 pt");
            assert!(120.0 * tall.cell.x <= body_w + 1e-3);
            assert_eq!(tall.visible.cols, 120);
            assert_eq!(tall.max_col0, 0);
            assert_eq!(tall.first.col0, 0);
        }
    }

    fn assert_fit_width_then_scroll_floor_cases(base: CellMetrics, fixed_fit: GridFit, grid_floor: TerminalGridSize) {
        let calls = Cell::new(0usize);
        // Exactly s == 0.50 (60 panel columns): font_size == 6.5, no horizontal bar.
        let vp_60 = grid_viewport(
            &GridViewportInput {
                body: Vec2::new(60.0 * base.char_width, 400.0),
                base,
                grid: grid_floor,
                fit: fixed_fit,
                offsets: GridOffsets::default(),
            },
            linear_measure,
        );
        assert_eq!(vp_60.font_size, 6.5);
        assert_eq!(vp_60.visible.cols, 120);
        assert_eq!(vp_60.max_col0, 0);

        // Case C wider-than-linear measure forces one 0.25 pt step down (2 measure calls).
        let vp_wide_c = grid_viewport(
            &GridViewportInput {
                body: Vec2::new(90.0 * base.char_width, 400.0),
                base,
                grid: grid_floor,
                fit: fixed_fit,
                offsets: GridOffsets::default(),
            },
            |size| {
                calls.set(calls.get() + 1);
                Vec2::new(size * 0.615, size * LINE_HEIGHT_FACTOR)
            },
        );
        assert_eq!(calls.get(), 2, "wider cell in Case C steps down by 0.25 pt");
        assert_eq!(vp_wide_c.font_size, 9.5);
        assert_eq!(vp_wide_c.max_col0, 0);

        // Case D: 59 and 40 panel columns (s < 0.50): pinned at 6.5 pt, whole-cell scroll, clamped col0.
        for (panel_cols, expected_vis, expected_max) in [(59_u16, 118_u16, 2_u16), (40, 80, 40)] {
            calls.set(0);
            let vp = grid_viewport(
                &GridViewportInput {
                    body: Vec2::new(f32::from(panel_cols) * base.char_width, 400.0),
                    base,
                    grid: grid_floor,
                    fit: fixed_fit,
                    offsets: GridOffsets { row0: 0, col0: 99 },
                },
                |size| {
                    calls.set(calls.get() + 1);
                    linear_measure(size)
                },
            );
            assert_eq!(calls.get(), 1);
            assert_eq!(vp.font_size, 6.5);
            assert_eq!(vp.visible.cols, expected_vis);
            assert_eq!(vp.max_col0, expected_max);
            assert_eq!(vp.first.col0, expected_max, "col0 clamps to max_col0");
            assert_eq!(vp.with_col0(1).first.col0, 1);
            assert_eq!(vp.overshoot_cols(0.1), 1);
            assert_eq!(vp.overshoot_cols(vp.cell.x * 2.5), 3);
            assert_eq!(vp.overshoot_cols(vp.cell.x * 20.0), 5);
        }

        // Case C/D combined with short height: font size stays width-driven while visible.rows shrinks.
        let vp_narrow_short = grid_viewport(
            &GridViewportInput {
                body: Vec2::new(40.0 * base.char_width, 12.0 * (6.5 * LINE_HEIGHT_FACTOR)),
                base,
                grid: grid_floor,
                fit: fixed_fit,
                offsets: GridOffsets { row0: 15, col0: 30 },
            },
            linear_measure,
        );
        assert_eq!(vp_narrow_short.font_size, 6.5);
        assert_eq!(vp_narrow_short.visible, TerminalGridSize::new(12, 80));
        assert_eq!(vp_narrow_short.max_col0, 40);
        assert_eq!(vp_narrow_short.max_row0, 18);
        assert_eq!(vp_narrow_short.first, GridCell { row0: 15, col0: 30 });

        // Case F: tiny body width/height < one scaled cell keeps visible == 1x1 and full ranges.
        let vp_tiny = grid_viewport(
            &GridViewportInput {
                body: Vec2::new(2.0, 2.0),
                base,
                grid: grid_floor,
                fit: fixed_fit,
                offsets: GridOffsets::default(),
            },
            linear_measure,
        );
        assert_eq!(vp_tiny.font_size, 6.5);
        assert_eq!(vp_tiny.visible, TerminalGridSize::new(1, 1));
        assert_eq!(vp_tiny.max_col0, 119);
        assert_eq!(vp_tiny.max_row0, 29);
    }

    fn assert_viewport_matches_oracle_cells_and_pointers(
        rng: &mut SplitMix64,
        case: usize,
        fit: GridFit,
        vp: &GridViewport,
        oracle_metrics: &OracleGridMetrics,
        body_rect: Rect,
    ) {
        let (rows, cols) = (vp.visible.rows, vp.visible.cols);
        let sample_cells = [
            (0usize, 0usize),
            (usize::from(rows - 1), usize::from(cols - 1)),
            (usize::from(rows / 2), usize::from(cols / 2)),
            (
                usize::from(rng.range_u16(0, rows - 1)),
                usize::from(rng.range_u16(0, cols - 1)),
            ),
        ];
        for (r, c) in sample_cells {
            let actual_rect = vp.cell_rect(body_rect, r, c).expect("visible cell");
            let expected_rect = oracle_cell_rect(body_rect, oracle_metrics, r, c, false);
            assert_eq!(actual_rect.min.x.to_bits(), expected_rect.min.x.to_bits());
            assert_eq!(actual_rect.min.y.to_bits(), expected_rect.min.y.to_bits());
            assert_eq!(actual_rect.max.x.to_bits(), expected_rect.max.x.to_bits());
            assert_eq!(actual_rect.max.y.to_bits(), expected_rect.max.y.to_bits());

            let actual_wide = vp.cell_span_rect(body_rect, r, c, 2).expect("visible wide cell");
            let expected_wide = oracle_cell_rect(body_rect, oracle_metrics, r, c, true);
            assert_eq!(actual_wide.min.x.to_bits(), expected_wide.min.x.to_bits());
            assert_eq!(actual_wide.max.x.to_bits(), expected_wide.max.x.to_bits());
        }

        let pointer_samples = [
            body_rect.min,
            body_rect.max,
            body_rect.center(),
            Pos2::new(
                rng.range_f32(body_rect.min.x - 40.0, body_rect.max.x + 40.0),
                rng.range_f32(body_rect.min.y - 40.0, body_rect.max.y + 40.0),
            ),
            Pos2::new(
                rng.range_f32(body_rect.min.x, body_rect.max.x),
                rng.range_f32(body_rect.min.y, body_rect.max.y),
            ),
        ];
        for pos in pointer_samples {
            let actual_pt = vp.cell_at(body_rect, pos);
            let expected_pt = oracle_grid_point_from_position(body_rect, pos, oracle_metrics, rows, cols);
            assert_eq!(
                actual_pt.map(pt_key),
                expected_pt.map(pt_key),
                "cell_at mismatch case {case} {fit:?}"
            );

            let actual_clamped = vp.cell_at_clamped(body_rect, pos);
            let expected_clamped =
                oracle_grid_point_from_position(body_rect, body_rect.clamp(pos), oracle_metrics, rows, cols)
                    .expect("clamped point inside non-empty body");
            assert_eq!(
                pt_key(actual_clamped),
                pt_key(expected_clamped),
                "cell_at_clamped mismatch case {case}"
            );
            assert_eq!(
                vp.side_at(body_rect, pos, actual_clamped),
                oracle_cell_side(pos, body_rect, oracle_metrics, expected_clamped),
                "side_at mismatch case {case}"
            );
        }
    }

    #[test]
    fn follow_panel_and_mirror_viewports_are_bit_equal_to_main() {
        let mut rng = SplitMix64(0x5074_7977_3341_0001);

        for case in 0..2000 {
            let avail_w = if case % 25 == 0 {
                rng.range_f32(-40.0, 25.0)
            } else {
                rng.range_f32(60.0, 2400.0)
            };
            let avail_h = if case % 29 == 0 {
                rng.range_f32(-20.0, 20.0)
            } else {
                rng.range_f32(40.0, 1400.0)
            };
            let available = Vec2::new(avail_w, avail_h);

            let base_char_w = if case % 4 == 0 { 7.8 } else { rng.range_f32(5.5, 11.5) };
            let base = CellMetrics {
                font_size: FONT_SIZE,
                char_width: base_char_w,
                line_height: FONT_SIZE * LINE_HEIGHT_FACTOR,
            };
            let oracle_base = OracleGridMetrics {
                char_width: base.char_width,
                line_height: base.line_height,
                font_id: FontId::monospace(base.font_size),
            };

            let rows = rng.range_u16(1, 140);
            let cols = rng.range_u16(2, 320);
            let history = usize::from(rng.range_u16(0, 4000));
            let offsets = GridOffsets {
                row0: rng.range_u16(0, 60),
                col0: rng.range_u16(0, 120),
            };
            let width_ratio = if case % 3 == 0 { 0.73 } else { rng.range_f32(0.52, 0.78) };
            let measure_w = |size: f32| size * width_ratio;
            let measure_vec = |size: f32| Vec2::new(measure_w(size), size * LINE_HEIGHT_FACTOR);
            let body_origin = Pos2::new(rng.range_f32(-500.0, 1200.0), rng.range_f32(-300.0, 900.0));

            for fit in [GridFit::Exact, GridFit::FitBoth] {
                let oracle_metrics = match fit {
                    GridFit::Exact => oracle_base.clone(),
                    GridFit::FitBoth => {
                        oracle_mirror_grid_metrics_from_base(&oracle_base, available, rows, cols, measure_w)
                    }
                    GridFit::FitWidthThenScroll { .. } => unreachable!("oracle covers Exact and FitBoth only"),
                };
                let measure_calls = Cell::new(0usize);
                let vp = grid_viewport(
                    &GridViewportInput {
                        body: mirror_body_size(available),
                        base,
                        grid: TerminalGridSize::new(rows, cols),
                        fit,
                        offsets,
                    },
                    |size| {
                        measure_calls.set(measure_calls.get() + 1);
                        measure_vec(size)
                    },
                );

                if fit == GridFit::Exact {
                    assert_eq!(measure_calls.get(), 0);
                } else {
                    assert!(measure_calls.get() <= 2);
                }
                assert_eq!(
                    vp.font_size.to_bits(),
                    oracle_metrics.font_id.size.to_bits(),
                    "case {case} {fit:?}"
                );
                assert_eq!(
                    vp.cell.x.to_bits(),
                    oracle_metrics.char_width.to_bits(),
                    "case {case} {fit:?}"
                );
                assert_eq!(
                    vp.cell.y.to_bits(),
                    oracle_metrics.line_height.to_bits(),
                    "case {case} {fit:?}"
                );
                assert_eq!(vp.visible, TerminalGridSize::new(rows, cols));
                assert_eq!(vp.first, GridCell { row0: 0, col0: 0 });
                assert_eq!((vp.max_row0, vp.max_col0), (0, 0));
                assert_eq!(vp.vertical_scroll_limit(history), history);

                let layout = terminal_layout(available, vp.cell, 0.0);
                let oracle_layout = terminal_layout(
                    available,
                    Vec2::new(oracle_metrics.char_width, oracle_metrics.line_height),
                    0.0,
                );
                assert_eq!(layout.body, oracle_layout.body);
                assert_eq!(layout.scrollbar, oracle_layout.scrollbar);

                let body_rect = layout.body.translate(body_origin.to_vec2());
                assert_viewport_matches_oracle_cells_and_pointers(&mut rng, case, fit, &vp, &oracle_metrics, body_rect);
                let overshoot = rng.range_f32(0.0, 200.0);
                assert_eq!(
                    vp.overshoot_rows(overshoot),
                    oracle_selection_scroll_lines(overshoot, oracle_metrics.line_height)
                );
            }
        }
    }

    #[test]
    fn pixel_cell_round_trip() {
        let base = default_base();
        let origin = Pos2::new(42.5, 19.25);

        // Sweep every 0.25 pt font step from 6.5 to 13.0 (plus FitBoth steps down to 1.0 pt).
        for quarter in 4..=52 {
            let font_size = f32::from(u16::try_from(quarter).expect("quarter")) * 0.25;
            let cell = linear_measure(font_size);
            let grid = TerminalGridSize::new(12, 24);
            let visible = TerminalGridSize::new(8, 16);
            let max_row0 = grid.rows - visible.rows;
            let max_col0 = grid.cols - visible.cols;
            let body = Rect::from_min_size(
                origin,
                Vec2::new(f32::from(visible.cols) * cell.x, f32::from(visible.rows) * cell.y),
            );

            for row0 in [0, max_row0 / 2, max_row0] {
                for col0 in [0, max_col0 / 2, max_col0] {
                    let vp = GridViewport {
                        font_size,
                        cell,
                        scale: font_size / base.font_size,
                        first: GridCell { row0, col0 },
                        visible,
                        max_col0,
                        max_row0,
                    };
                    let inset = (0.01_f32).min(cell.x * 0.2).min(cell.y * 0.2);

                    for r in usize::from(row0)..usize::from(row0 + visible.rows) {
                        for c in usize::from(col0)..usize::from(col0 + visible.cols) {
                            let expected = GridPoint { line: r, column: c };
                            let rect = vp.cell_rect(body, r, c).expect("visible cell");

                            // Center and four inset corners map back to the exact same cell.
                            assert_eq!(vp.cell_at(body, rect.center()).map(pt_key), Some(pt_key(expected)));
                            for corner in [
                                Pos2::new(rect.min.x + inset, rect.min.y + inset),
                                Pos2::new(rect.max.x - inset, rect.min.y + inset),
                                Pos2::new(rect.min.x + inset, rect.max.y - inset),
                                Pos2::new(rect.max.x - inset, rect.max.y - inset),
                            ] {
                                assert_eq!(
                                    vp.cell_at(body, corner).map(pt_key),
                                    Some(pt_key(expected)),
                                    "corner {corner:?} for font={font_size} first=({row0},{col0}) cell=({r},{c})"
                                );
                            }

                            // Side splits cleanly at cell midpoint.
                            assert_eq!(
                                vp.side_at(body, Pos2::new(rect.min.x + cell.x * 0.25, rect.center().y), expected),
                                TerminalSide::Left
                            );
                            assert_eq!(
                                vp.side_at(body, Pos2::new(rect.min.x + cell.x * 0.75, rect.center().y), expected),
                                TerminalSide::Right
                            );

                            // Adjacent cells share an edge.
                            if c + 1 < usize::from(col0 + visible.cols) {
                                let right = vp.cell_rect(body, r, c + 1).expect("right neighbor");
                                assert!((rect.max.x - right.min.x).abs() <= 1e-4);
                            }
                            if r + 1 < usize::from(row0 + visible.rows) {
                                let below = vp.cell_rect(body, r + 1, c).expect("below neighbor");
                                assert!((rect.max.y - below.min.y).abs() <= 1e-4);
                            }
                        }
                    }

                    // Outside cells return None from cell_rect; a wide char at col0 - 1 remains visible and clipped.
                    if col0 > 0 {
                        let left_col = usize::from(col0 - 1);
                        let row = usize::from(row0);
                        assert!(vp.cell_rect(body, row, left_col).is_none());
                        assert!(!vp.is_visible(row, left_col, 1));
                        assert!(vp.is_visible(row, left_col, 2));
                        let span = vp.cell_span_rect(body, row, left_col, 2).expect("straddling wide char");
                        assert!((span.min.x - (body.min.x - cell.x)).abs() <= 1e-4);
                        assert!((span.max.x - (body.min.x + cell.x)).abs() <= 1e-4);
                    }
                    assert!(
                        vp.cell_rect(body, usize::from(row0 + visible.rows), usize::from(col0))
                            .is_none()
                    );
                    assert!(
                        vp.cell_rect(body, usize::from(row0), usize::from(col0 + visible.cols))
                            .is_none()
                    );
                }
            }
        }
    }

    #[test]
    fn pixel_cell_round_trip_fit_width_then_scroll() {
        let base = default_base();
        let origin = Pos2::new(42.5, 19.25);
        let fixed_fit = GridFit::FitWidthThenScroll {
            floor: FIXED_GRID_SCALE_FLOOR,
        };
        let grid = TerminalGridSize::new(6, 120);
        for panel_cols in [120_u16, 100, 80, 61, 60, 59, 40] {
            let body = Rect::from_min_size(origin, Vec2::new(f32::from(panel_cols) * base.char_width, 200.0));
            let base_vp = grid_viewport(
                &GridViewportInput {
                    body: body.size(),
                    base,
                    grid,
                    fit: fixed_fit,
                    offsets: GridOffsets::default(),
                },
                linear_measure,
            );
            for col0 in 0..=base_vp.max_col0 {
                let vp = base_vp.with_col0(col0);
                for c in usize::from(col0)..usize::from(col0 + vp.visible.cols) {
                    let rect = vp.cell_rect(body, 0, c).expect("visible fixed cell");
                    assert_eq!(
                        vp.cell_at(body, rect.center()).map(pt_key),
                        Some((0, c)),
                        "panel_cols={panel_cols} col0={col0} c={c}"
                    );
                }
            }
        }
    }

    pub(crate) fn forbidden_grid_mapping_lines(rel: &str, prod: &str) -> Vec<String> {
        const BANNED: [&str; 5] = [
            "grid_point_from_position",
            "cell_side(",
            "scaled_grid_metrics",
            "mirror_scale_factor",
            "mirror_grid_metrics_from_base",
        ];
        const BANNED_SCROLL_WRITERS: [&str; 2] = [".set_scrollback(", ".scroll_scrollback_by("];
        let in_scope = (rel.starts_with("terminal_widget/") && rel != "terminal_widget/grid_viewport.rs")
            || rel.starts_with("app/");
        if !in_scope {
            return Vec::new();
        }
        let check_scroll_writers = rel != "terminal_widget/scroll_state.rs";
        let mut hits = Vec::new();
        let mut allow_depth = 0usize;
        let mut prev_tail_op = false;
        let mut prev_metric = false;
        for (idx, raw) in prod.lines().enumerate() {
            let code = raw.split("//").next().unwrap_or("");
            let trimmed = code.trim();
            let is_allow_start = (rel == "terminal_widget/layout.rs"
                && trimmed.starts_with("pub(crate) fn terminal_viewport_size("))
                || (rel == "terminal_widget/mod.rs" && trimmed.starts_with("fn grid_metrics("));
            if allow_depth == 0 && is_allow_start {
                allow_depth = code
                    .matches('{')
                    .count()
                    .saturating_sub(code.matches('}').count())
                    .max(1);
                prev_tail_op = false;
                prev_metric = false;
                continue;
            }
            if allow_depth > 0 {
                allow_depth = allow_depth
                    .saturating_add(code.matches('{').count())
                    .saturating_sub(code.matches('}').count());
                continue;
            }
            let has_metric = code.contains("char_width") || code.contains("line_height");
            let has_op = code.contains('*') || code.contains('/');
            let has_banned = BANNED.iter().any(|name| code.contains(name))
                || (check_scroll_writers && BANNED_SCROLL_WRITERS.iter().any(|name| code.contains(name)));
            let wrapped_op =
                (prev_tail_op && has_metric) || (prev_metric && (trimmed.starts_with('*') || trimmed.starts_with('/')));
            if has_banned || (has_metric && has_op) || wrapped_op {
                hits.push(format!("{rel}:{}", idx + 1));
            }
            prev_tail_op = trimmed.ends_with('*') || trimmed.ends_with('/');
            prev_metric = has_metric;
        }
        hits
    }

    #[test]
    fn direct_grid_mapping_without_viewport_is_caught_by_source_guard() {
        for (rel, snippet) in [
            (
                "terminal_widget/render.rs",
                "let x = rect.min.x + col * metrics.char_width;",
            ),
            ("terminal_widget/input.rs", "let row = (dy / line_height).floor();"),
            (
                "terminal_widget/input.rs",
                "let pt = grid_point_from_position(r, p, m, 1, 2);",
            ),
            (
                "terminal_widget/input/viewport_scroll.rs",
                "let s = cell_side(p, r, m, pt);",
            ),
            (
                "terminal_widget/mod.rs",
                "let m = scaled_grid_metrics(&base, b, 10, 40);",
            ),
            (
                "terminal_widget/scroll_state.rs",
                "let px = col0 as f32 * metrics.char_width;",
            ),
            ("terminal_widget/scrollbar.rs", "let cols = track_width / char_width;"),
            ("app/panels/body.rs", "let col = pos.x / char_width;"),
            ("app/actions/search.rs", "panel.set_scrollback(scrollback);"),
            (
                "terminal_widget/input/keyboard.rs",
                "terminal.scroll_scrollback_by(lines);",
            ),
            ("terminal_widget/input.rs", "panel.set_scrollback(target_scrollback);"),
            (
                "terminal_widget/input/viewport_scroll.rs",
                "panel.scroll_scrollback_by(-lines);",
            ),
        ] {
            assert!(
                !forbidden_grid_mapping_lines(rel, snippet).is_empty(),
                "guard must reject planted mapping in {rel}: {snippet}"
            );
        }
        assert_eq!(
            forbidden_grid_mapping_lines("terminal_widget/grid_viewport.rs", "let x = col * char_width;"),
            Vec::<String>::new()
        );
        assert_eq!(
            forbidden_grid_mapping_lines(
                "terminal_widget/scroll_state.rs",
                "terminal.set_scrollback(next_offset);"
            ),
            Vec::<String>::new()
        );
        let sample = "pub(crate) fn terminal_viewport_size(a: Vec2, char_width: f32, line_height: f32) {\n    let _ = a.x / char_width;\n}\nlet bad = a.y / line_height;";
        assert_eq!(
            forbidden_grid_mapping_lines("terminal_widget/layout.rs", sample),
            vec!["terminal_widget/layout.rs:4"]
        );
    }
}
