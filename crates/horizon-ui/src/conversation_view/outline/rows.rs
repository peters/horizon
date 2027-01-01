//! Heights for the turn outline. An unseen row takes at least one line.
//! Measure the rows that can reach the viewport, including the keyboard neighbours.

use std::ops::Range;

use egui::Ui;

use super::TurnOutlineState;
use super::galley::{CachedOutlineGalley, RowSpec, layout_outline_row_galley};

impl TurnOutlineState {
    pub(super) fn prepare_rows(
        &mut self,
        ui: &Ui,
        spec: &RowSpec,
        viewport_height: f32,
        current_index: Option<usize>,
    ) -> Range<usize> {
        if self.row_spans_key != Some(spec.key) || self.row_spans.len() != self.rows.len() {
            #[cfg(test)]
            {
                self.row_span_rebuilds = self.row_span_rebuilds.saturating_add(1);
            }
            self.measured_rows = 0..0;
            self.reflow_from(0, spec);
            self.row_spans_key = Some(spec.key);
        }
        // A shorter list can hide the current row when the composer grows.
        if viewport_height < self.last_viewport_height
            && let Some(&(top, bottom)) = current_index.and_then(|idx| self.row_spans.get(idx))
        {
            self.keep_current_in_view |=
                top >= self.scroll_offset_y && bottom <= self.scroll_offset_y + self.last_viewport_height;
        }
        self.last_viewport_height = viewport_height;

        let row_geometry = Some((spec.text_width.to_bits(), spec.font_size.to_bits()));
        let current_block = current_index.map(|idx| self.rows[idx].block_id);
        let follow = current_block != self.last_current_block
            || self.keep_current_in_view
            || self.last_row_geometry != row_geometry;
        self.last_current_block = current_block;
        self.last_row_geometry = row_geometry;
        self.keep_current_in_view = false;

        let max_scroll = (self.last_content_height - viewport_height).max(0.0);
        self.scroll_offset_y = self.scroll_offset_y.clamp(0.0, max_scroll);
        let target = current_index.filter(|_| follow);
        if let Some(idx) = target {
            self.scroll_span_into_view(self.row_spans[idx]);
        }
        if viewport_height < 1.0 {
            return 0..0;
        }

        let rows = self.visible_rows();
        if self.measured_rows.start <= rows.start && self.measured_rows.end >= rows.end {
            return rows;
        }
        let previous = std::mem::replace(&mut self.measured_rows, rows.clone());
        let Some(changed) = self.measure_rows(ui, spec, rows.clone()) else {
            return rows;
        };
        // New rows can only grow. Keep a row from the old viewport in place
        // when a fast wheel step exposes several two-line rows above it.
        let top = self.row_spans.partition_point(|span| span.1 <= self.scroll_offset_y);
        let anchor = if self.scroll_offset_y > 0.0 && rows.contains(&previous.start) {
            top.max(previous.start)
        } else {
            top
        };
        let old_y = self.row_spans[anchor].0;
        self.reflow_from(changed, spec);
        if self.scroll_offset_y >= max_scroll && max_scroll > 0.0 {
            self.scroll_offset_y = self.last_content_height - viewport_height;
        } else {
            self.scroll_offset_y += self.row_spans[anchor].0 - old_y;
        }
        if let Some(idx) = target {
            self.scroll_span_into_view(self.row_spans[idx]);
        }
        self.visible_rows()
    }

    fn visible_rows(&self) -> Range<usize> {
        let bottom = self.scroll_offset_y + self.last_viewport_height;
        let first = self.row_spans.partition_point(|span| span.1 <= self.scroll_offset_y);
        let end = self.row_spans.partition_point(|span| span.0 < bottom);
        first.saturating_sub(1)..(end + 1).min(self.rows.len())
    }

    /// Return the first row that grew past its estimate.
    fn measure_rows(&mut self, ui: &Ui, spec: &RowSpec, rows: Range<usize>) -> Option<usize> {
        let mut changed = None;
        for idx in rows {
            let row = &mut self.rows[idx];
            if row.cached_galley.as_ref().is_some_and(|cached| cached.key == spec.key) {
                continue;
            }
            #[cfg(test)]
            {
                self.galley_layouts = self.galley_layouts.saturating_add(1);
            }
            let galley = layout_outline_row_galley(ui, &row.text, spec);
            if galley.size().y > row.measured_height.max(spec.line_height) {
                row.measured_height = galley.size().y;
                changed.get_or_insert(idx);
            }
            row.cached_galley = Some(CachedOutlineGalley { key: spec.key, galley });
        }
        changed
    }

    fn reflow_from(&mut self, first: usize, spec: &RowSpec) {
        self.row_spans.truncate(first);
        let mut y = self.row_spans.last().map_or(0.0, |span| span.1 + spec.gap);
        let new_key = self.row_spans_key != Some(spec.key);
        self.row_spans.extend(self.rows[first..].iter_mut().map(|row| {
            if new_key {
                row.measured_height = row
                    .cached_galley
                    .as_ref()
                    .filter(|cached| cached.key == spec.key)
                    .map_or(0.0, |cached| cached.galley.size().y);
            }
            let span = (y, y + row.measured_height.max(spec.line_height));
            y = span.1 + spec.gap;
            span
        }));
        self.last_content_height = self.row_spans.last().map_or(0.0, |span| span.1);
    }
}
