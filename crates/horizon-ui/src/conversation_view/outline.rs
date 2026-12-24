//! Wide-mode turn outline rendered at the left of the conversation reading column.
//!
//! Lists each loaded `Person` block in document order, highlights the turn at or
//! above the first visible block, supports pointer click and keyboard activation
//! to scroll smoothly to a turn, and scrolls independently without disturbing
//! the transcript.

use std::sync::Arc;

use egui::{
    Align, CornerRadius, CursorIcon, Layout, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
    pos2,
};
use horizon_conversation::{BlockBody, BlockId, ConversationDocument, sanitize_outline_row_text};

use crate::theme::{self, ResolvedTheme};

use super::style::{ConversationMetrics, muted_text};
use super::virtual_list::BlockSlot;
use super::{exact_clicked, exact_hovered};

mod frame;
mod galley;

use galley::{CachedOutlineGalley, OutlineGalleyKey, RowSpec, layout_header_galley, layout_outline_row_galley};

/// Header label painted at the top of the wide-mode turn outline.
pub(super) const OUTLINE_HEADER_LABEL: &str = "Turns";

/// Header label text size in em of the body size (matches code header labels).
const OUTLINE_HEADER_SIZE_EM: f32 = 0.72;

/// Outline row text size in em of the body size.
const OUTLINE_TEXT_SIZE_EM: f32 = 0.83;

/// Line height factor for outline row text.
const OUTLINE_LINE_HEIGHT_FACTOR: f32 = 1.45;

/// Vertical gap between outline rows (and below the header) in em of the body size.
const OUTLINE_ROW_GAP_EM: f32 = 0.9;

/// Width in logical points of the left accent bar on the current turn row.
const OUTLINE_ACCENT_BAR_WIDTH: f32 = 2.0;

/// Horizontal inset from the outline's left edge to the header and row text,
/// leaving clear space for the 2 px accent bar.
const OUTLINE_TEXT_INSET_EM: f32 = 0.65;

/// Return the outline rect inside `scroll_rect` when the view has room for the outline.
#[must_use]
pub(super) fn outline_rect_for_scroll_rect(scroll_rect: Rect, metrics: &ConversationMetrics) -> Option<Rect> {
    let wide = metrics.wide.filter(|wide| wide.outline_width > 0.0)?;
    Some(Rect::from_min_size(
        pos2(scroll_rect.min.x + wide.outline_left, scroll_rect.min.y),
        Vec2::new(wide.outline_width, scroll_rect.height()),
    ))
}

/// Output of painting the turn outline for one frame.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct TurnOutlineOutput {
    /// Target `Person` block clicked or keyboard-activated this frame.
    pub(super) clicked_block: Option<BlockId>,
    /// `true` when an outline row currently holds keyboard focus.
    pub(super) has_focus: bool,
}

struct OutlineRow {
    block_id: BlockId,
    content_hash: u64,
    text: String,
    cached_galley: Option<CachedOutlineGalley>,
}

/// Inputs of one outline frame from the conversation view.
pub(super) struct OutlineFrame<'a> {
    pub(super) id_salt: u64,
    pub(super) scroll_rect: Rect,
    pub(super) first_visible_block: Option<BlockId>,
    /// The transcript shows its end, so the newest turn is the current one.
    pub(super) at_end: bool,
    pub(super) atlas_epoch: u64,
    pub(super) pointer_interactive: bool,
    pub(super) metrics: &'a ConversationMetrics,
}

/// Stateful wide-mode turn outline cached per conversation view.
#[derive(Default)]
pub(super) struct TurnOutlineState {
    turns: frame::TurnPresence,
    synced_key: Option<(u64, u64)>,
    rows: Vec<OutlineRow>,
    /// Top and bottom of each row in list coordinates, for `row_spans_key`.
    row_spans: Vec<(f32, f32)>,
    row_spans_key: Option<OutlineGalleyKey>,
    cached_header: Option<CachedOutlineGalley>,
    scroll_offset_y: f32,
    last_content_height: f32,
    last_viewport_height: f32,
    last_current_block: Option<BlockId>,
    keep_current_in_view: bool,
    /// Row that held keyboard focus in the last frame, to scroll one time for each focus move.
    last_focused_block: Option<BlockId>,
    /// Bit patterns of the row text width and font size of the last frame. A
    /// change gives each row a new height, so the current row must be found again.
    last_row_geometry: Option<(u32, u32)>,
    #[cfg(test)]
    sync_scans: usize,
    #[cfg(test)]
    row_allocations: usize,
    #[cfg(test)]
    galley_layouts: usize,
    #[cfg(test)]
    row_span_rebuilds: usize,
    #[cfg(test)]
    last_rows_visited: usize,
    #[cfg(test)]
    last_outline_rect: Option<Rect>,
    #[cfg(test)]
    last_header_rect: Option<Rect>,
    #[cfg(test)]
    last_row_rects: Vec<(BlockId, egui::Id, Rect)>,
    #[cfg(test)]
    last_current_row: Option<BlockId>,
    #[cfg(test)]
    last_focused_row: Option<BlockId>,
}

impl TurnOutlineState {
    /// Drop cached text galleys while preserving sanitized row text and scroll position.
    pub(super) fn release_layout_cache(&mut self) {
        self.cached_header = None;
        for row in &mut self.rows {
            row.cached_galley = None;
        }
        self.row_spans_key = None;
    }

    /// Synchronize loaded `Person` rows with `doc` when `(doc.revision, history_generation)`
    /// changed. Reuses existing row text and galleys when `(block_id, content_hash)` match.
    pub(super) fn sync(&mut self, doc: &ConversationDocument, history_generation: u64, slots: &[BlockSlot]) {
        let key = (doc.revision, history_generation);
        if self.synced_key == Some(key) {
            return;
        }
        self.synced_key = Some(key);
        #[cfg(test)]
        {
            self.sync_scans = self.sync_scans.saturating_add(1);
        }

        let prev_first_id = self.rows.first().map(|r| r.block_id);
        let mut old_iter = std::mem::take(&mut self.rows).into_iter().peekable();
        let mut new_rows = Vec::new();

        for (idx, block) in doc.blocks.iter().enumerate() {
            let BlockBody::Person(nodes) = &block.body else {
                continue;
            };
            let content_hash = slots.get(idx).map_or(0, |s| s.content_hash);
            while old_iter.peek().is_some_and(|old| old.block_id < block.id) {
                let _ = old_iter.next();
            }
            if let Some(existing) = old_iter.next_if(|old| old.block_id == block.id && old.content_hash == content_hash)
            {
                new_rows.push(existing);
            } else {
                let text = sanitize_outline_row_text(nodes);
                #[cfg(test)]
                {
                    self.row_allocations = self.row_allocations.saturating_add(1);
                }
                new_rows.push(OutlineRow {
                    block_id: block.id,
                    content_hash,
                    text,
                    cached_galley: None,
                });
            }
        }

        let prepended_older = match (prev_first_id, new_rows.first().map(|r| r.block_id)) {
            (Some(prev), Some(now)) => now < prev,
            _ => false,
        };
        if prepended_older {
            self.keep_current_in_view = true;
        }
        self.rows = new_rows;
        self.row_spans_key = None;
    }

    /// Rect in which the outline takes the wheel. `None` below the wide step and
    /// while the outline has nothing to scroll, so the transcript keeps the wheel there.
    #[must_use]
    pub(super) fn wheel_rect(&self, scroll_rect: Rect, metrics: &ConversationMetrics) -> Option<Rect> {
        if self.rows.is_empty() || self.last_content_height <= self.last_viewport_height {
            return None;
        }
        outline_rect_for_scroll_rect(scroll_rect, metrics)
    }

    /// Consume vertical wheel scroll when the pointer is over the wide-mode outline,
    /// scrolling the outline independently so the transcript does not move.
    pub(super) fn consume_wheel_if_hovered(
        &mut self,
        ui: &Ui,
        scroll_rect: Rect,
        metrics: &ConversationMetrics,
        pointer_interactive: bool,
    ) -> bool {
        if !pointer_interactive {
            return false;
        }
        let Some(outline_rect) = self.wheel_rect(scroll_rect, metrics) else {
            return false;
        };
        if !ui.rect_contains_pointer(outline_rect) {
            return false;
        }
        let delta_y = ui.input(egui::InputState::smooth_scroll_delta).y;
        if delta_y != 0.0 {
            let max_scroll = (self.last_content_height - self.last_viewport_height).max(0.0);
            self.scroll_offset_y = (self.scroll_offset_y - delta_y).clamp(0.0, max_scroll);
            ui.input_mut(|input| {
                input.smooth_scroll_delta.y = 0.0;
            });
        }
        true
    }

    /// Paint the wide-mode turn outline and return any clicked turn or focus state.
    pub(super) fn show(&mut self, ui: &mut Ui, frame: &OutlineFrame<'_>) -> TurnOutlineOutput {
        #[cfg(test)]
        {
            self.last_outline_rect = None;
            self.last_header_rect = None;
            self.last_row_rects.clear();
            self.last_current_row = None;
            self.last_focused_row = None;
            self.last_rows_visited = 0;
        }

        let metrics = frame.metrics;
        let Some(outline_rect) = outline_rect_for_scroll_rect(frame.scroll_rect, metrics) else {
            return TurnOutlineOutput::default();
        };
        if self.rows.is_empty() || outline_rect.width() <= 8.0 || outline_rect.height() <= 8.0 {
            return TurnOutlineOutput::default();
        }

        #[cfg(test)]
        {
            self.last_outline_rect = Some(outline_rect);
        }

        let current_index = if frame.at_end {
            self.rows.len().checked_sub(1)
        } else {
            current_row_index(&self.rows, frame.first_visible_block)
        };
        let current_block = current_index.map(|idx| self.rows[idx].block_id);
        let pixels_per_point = ui.ctx().pixels_per_point();
        let text_inset = (OUTLINE_TEXT_INSET_EM * metrics.body_size).round();
        let text_width = (outline_rect.width() - text_inset).max(40.0);
        let header_font_size = OUTLINE_HEADER_SIZE_EM * metrics.body_size;
        let font_size = OUTLINE_TEXT_SIZE_EM * metrics.body_size;
        let spec = RowSpec {
            key: OutlineGalleyKey::new(
                text_width,
                font_size,
                metrics.theme,
                pixels_per_point,
                frame.atlas_epoch,
            ),
            text_width,
            font_size,
            line_height: font_size * OUTLINE_LINE_HEIGHT_FACTOR,
            gap: OUTLINE_ROW_GAP_EM * metrics.body_size,
            text_inset,
        };

        let header_galley =
            self.header_galley(ui, header_font_size, pixels_per_point, frame.atlas_epoch, metrics.theme);
        let header_top = outline_rect.min.y + metrics.scroll_pad_top;
        let header_pos = pos2(outline_rect.min.x + text_inset, header_top);
        let header_rect = Rect::from_min_size(header_pos, header_galley.size());

        #[cfg(test)]
        {
            self.last_header_rect = Some(header_rect);
            self.last_current_row = current_block;
        }

        let list_top = header_rect.max.y + spec.gap;
        let list_bottom = (outline_rect.max.y - metrics.scroll_pad_bottom).max(list_top);
        let list_rect = Rect::from_min_max(
            pos2(outline_rect.min.x, list_top),
            pos2(outline_rect.max.x, list_bottom),
        );
        let viewport_height = list_rect.height().max(0.0);

        if self.row_spans_key != Some(spec.key) || self.row_spans.len() != self.rows.len() {
            self.rebuild_row_spans(ui, &spec);
        }
        let content_height = self.row_spans.last().map_or(0.0, |span| span.1);
        // A lower list hides its last row, for example when the composer grows.
        // Show the current row again if it was in view.
        if viewport_height < self.last_viewport_height
            && let Some(&(top, bottom)) = current_index.and_then(|idx| self.row_spans.get(idx))
        {
            self.keep_current_in_view |=
                top >= self.scroll_offset_y && bottom <= self.scroll_offset_y + self.last_viewport_height;
        }
        self.last_content_height = content_height;
        self.last_viewport_height = viewport_height;

        let row_geometry = Some((text_width.to_bits(), font_size.to_bits()));
        if self.last_row_geometry != row_geometry {
            self.last_row_geometry = row_geometry;
            self.keep_current_in_view = true;
        }
        let max_scroll = (content_height - viewport_height).max(0.0);
        self.scroll_offset_y = self.scroll_offset_y.clamp(0.0, max_scroll);
        if current_block != self.last_current_block || self.keep_current_in_view {
            self.last_current_block = current_block;
            self.keep_current_in_view = false;
            if let Some(span) = current_index.and_then(|idx| self.row_spans.get(idx).copied()) {
                self.scroll_span_into_view(span);
            }
        }

        let header_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(outline_rect));
        header_painter.galley(header_pos, header_galley, muted_text(metrics.theme));

        if viewport_height < 1.0 {
            return TurnOutlineOutput::default();
        }

        self.paint_visible_rows(ui, frame, &spec, list_rect, current_block)
    }

    /// Scroll the list by the least distance that shows the row `span` in full.
    /// The current row and a row that takes keyboard focus both use this.
    /// Returns `true` when the offset changed.
    fn scroll_span_into_view(&mut self, (row_top, row_bottom): (f32, f32)) -> bool {
        let max_scroll = (self.last_content_height - self.last_viewport_height).max(0.0);
        let before = self.scroll_offset_y;
        if row_top < before {
            self.scroll_offset_y = row_top.clamp(0.0, max_scroll);
        } else if row_bottom > before + self.last_viewport_height {
            self.scroll_offset_y = (row_bottom - self.last_viewport_height).clamp(0.0, max_scroll);
        }
        self.scroll_offset_y.to_bits() != before.to_bits()
    }

    /// Paint the rows that cross the visible part of the list. The first one is
    /// found by a binary search in `row_spans`, so the cost follows the rows on
    /// screen and not the rows of the conversation. One row above and one row
    /// below the visible part are also registered (the clip hides them), so
    /// keyboard focus can move to them; the list then scrolls that row into view.
    fn paint_visible_rows(
        &mut self,
        ui: &mut Ui,
        frame: &OutlineFrame<'_>,
        spec: &RowSpec,
        list_rect: Rect,
        current_block: Option<BlockId>,
    ) -> TurnOutlineOutput {
        let mut output = TurnOutlineOutput::default();
        let scroll_y = self.scroll_offset_y;
        let vis_top = scroll_y;
        let vis_bottom = scroll_y + list_rect.height();
        let pointer_interactive = frame.pointer_interactive;
        let first = self
            .row_spans
            .partition_point(|span| span.1 <= vis_top)
            .saturating_sub(1);
        let half_gap = spec.gap * 0.5;
        let pixels_per_point = ui.ctx().pixels_per_point();
        let bar_width = (OUTLINE_ACCENT_BAR_WIDTH * pixels_per_point).round().max(1.0) / pixels_per_point;
        let mut focused_span = None;

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(list_rect)
                .layout(Layout::top_down(Align::Min)),
            |list_ui| {
                list_ui.set_clip_rect(list_ui.clip_rect().intersect(list_rect));
                let rows = self.rows.get(first..).unwrap_or_default();
                let spans = self.row_spans.get(first..).unwrap_or_default();
                for (row, &(y, row_bottom)) in rows.iter().zip(spans) {
                    let below_view = y >= vis_bottom;
                    #[cfg(test)]
                    {
                        self.last_rows_visited = self.last_rows_visited.saturating_add(1);
                    }
                    let Some(cached) = row.cached_galley.as_ref() else {
                        continue;
                    };
                    let row_h = row_bottom - y;
                    let row_rect = Rect::from_min_size(
                        pos2(list_rect.min.x, list_rect.min.y + y - scroll_y),
                        Vec2::new(list_rect.width(), row_h),
                    );
                    let row_id =
                        list_ui.make_persistent_id(("horizon_conv_outline_row", frame.id_salt, row.block_id.line()));
                    #[cfg(test)]
                    self.last_row_rects.push((row.block_id, row_id, row_rect));

                    let sense = if pointer_interactive {
                        Sense::click_and_drag()
                    } else {
                        Sense::focusable_noninteractive()
                    };
                    // The hit rect takes half of the gap above and below the row,
                    // so no place between two rows is without a target.
                    let hit_rect = row_rect.expand2(Vec2::new(0.0, half_gap));
                    let row_resp = list_ui.interact(hit_rect, row_id, sense);
                    row_resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &row.text));

                    let hovered = pointer_interactive && exact_hovered(&row_resp, hit_rect);
                    let is_current = current_block == Some(row.block_id);
                    let focused = row_resp.has_focus();
                    if hovered {
                        list_ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }

                    let painter = list_ui.painter();
                    if is_current {
                        let bar_rect = Rect::from_min_size(row_rect.min, Vec2::new(bar_width, row_h));
                        painter.rect_filled(bar_rect, 0.0, theme::ACCENT());
                    }
                    if focused {
                        painter.rect_stroke(
                            row_rect,
                            CornerRadius::same(4),
                            Stroke::new(1.5, theme::FG()),
                            StrokeKind::Inside,
                        );
                        output.has_focus = true;
                        focused_span = Some((row.block_id, (y, row_bottom)));
                        #[cfg(test)]
                        {
                            self.last_focused_row = Some(row.block_id);
                        }
                    }

                    let text_color = if is_current || hovered {
                        theme::FG()
                    } else {
                        theme::FG_SOFT()
                    };
                    painter.galley(
                        pos2(row_rect.min.x + spec.text_inset, row_rect.min.y),
                        Arc::clone(&cached.galley),
                        text_color,
                    );

                    let pointer_click = pointer_interactive
                        && exact_clicked(&row_resp, hit_rect)
                        && row_resp.interact_pointer_pos().is_some();
                    let kbd_click = focused && row_resp.clicked() && row_resp.interact_pointer_pos().is_none();
                    if pointer_click || kbd_click {
                        output.clicked_block = Some(row.block_id);
                    }
                    if below_view {
                        break;
                    }
                }
            },
        );

        self.follow_focus(ui.ctx(), focused_span);
        output
    }

    /// Scroll the list to the row that took keyboard focus, one time for each focus move.
    fn follow_focus(&mut self, ctx: &egui::Context, focused_span: Option<(BlockId, (f32, f32))>) {
        let focused_block = focused_span.map(|(block_id, _)| block_id);
        if focused_block == self.last_focused_block {
            return;
        }
        self.last_focused_block = focused_block;
        if let Some((_, span)) = focused_span
            && self.scroll_span_into_view(span)
        {
            ctx.request_repaint();
        }
    }

    fn header_galley(
        &mut self,
        ui: &Ui,
        font_size: f32,
        pixels_per_point: f32,
        atlas_epoch: u64,
        resolved_theme: ResolvedTheme,
    ) -> Arc<egui::Galley> {
        let key = OutlineGalleyKey::new(f32::INFINITY, font_size, resolved_theme, pixels_per_point, atlas_epoch);
        if let Some(cached) = self.cached_header.as_ref()
            && cached.key == key
        {
            return Arc::clone(&cached.galley);
        }
        let galley = layout_header_galley(ui, font_size, resolved_theme);
        #[cfg(test)]
        {
            self.galley_layouts = self.galley_layouts.saturating_add(1);
        }
        self.cached_header = Some(CachedOutlineGalley {
            key,
            galley: Arc::clone(&galley),
        });
        galley
    }

    /// Lay out each row that has no galley for `spec.key` and record the top and
    /// bottom of every row. This is the only walk over all rows; `show` calls it
    /// when the rows or the row geometry changed, not on a steady frame.
    fn rebuild_row_spans(&mut self, ui: &Ui, spec: &RowSpec) {
        #[cfg(test)]
        {
            self.row_span_rebuilds = self.row_span_rebuilds.saturating_add(1);
        }
        self.row_spans.clear();
        self.row_spans.reserve(self.rows.len());
        let mut y = 0.0_f32;
        for (idx, row) in self.rows.iter_mut().enumerate() {
            if idx > 0 {
                y += spec.gap;
            }
            if row.cached_galley.as_ref().is_none_or(|cached| cached.key != spec.key) {
                #[cfg(test)]
                {
                    self.galley_layouts = self.galley_layouts.saturating_add(1);
                }
                let galley = layout_outline_row_galley(ui, &row.text, spec);
                row.cached_galley = Some(CachedOutlineGalley { key: spec.key, galley });
            }
            let row_h = row
                .cached_galley
                .as_ref()
                .map_or(spec.line_height, |cached| cached.galley.size().y.max(spec.line_height));
            self.row_spans.push((y, y + row_h));
            y += row_h;
        }
        self.row_spans_key = Some(spec.key);
    }
}

/// Index of the last row at or above `first_visible`, by binary search.
#[must_use]
fn current_row_index(rows: &[OutlineRow], first_visible: Option<BlockId>) -> Option<usize> {
    let fv = first_visible?;
    rows.partition_point(|row| row.block_id <= fv).checked_sub(1)
}

#[cfg(test)]
impl TurnOutlineState {
    pub(super) const fn sync_scans(&self) -> usize {
        self.sync_scans
    }

    pub(super) const fn row_allocations(&self) -> usize {
        self.row_allocations
    }

    pub(super) const fn galley_layouts(&self) -> usize {
        self.galley_layouts
    }

    /// Walks over all rows to lay them out and record their positions.
    pub(super) const fn row_span_rebuilds(&self) -> usize {
        self.row_span_rebuilds
    }

    /// Rows that the last frame looked at when it painted.
    pub(super) const fn last_rows_visited(&self) -> usize {
        self.last_rows_visited
    }

    pub(super) fn reset_test_counters(&mut self) {
        self.sync_scans = 0;
        self.row_allocations = 0;
        self.galley_layouts = 0;
        self.row_span_rebuilds = 0;
    }

    pub(super) const fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub(super) const fn last_outline_rect(&self) -> Option<Rect> {
        self.last_outline_rect
    }

    pub(super) const fn last_header_rect(&self) -> Option<Rect> {
        self.last_header_rect
    }

    pub(super) fn last_row_rects(&self) -> &[(BlockId, egui::Id, Rect)] {
        &self.last_row_rects
    }

    pub(super) const fn last_current_row(&self) -> Option<BlockId> {
        self.last_current_row
    }

    pub(super) const fn last_focused_row(&self) -> Option<BlockId> {
        self.last_focused_row
    }

    pub(super) const fn scroll_offset_y(&self) -> f32 {
        self.scroll_offset_y
    }
}
