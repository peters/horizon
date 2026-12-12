//! Wide-mode turn outline rendered at the left of the conversation reading column.
//!
//! Lists each loaded `Person` block in document order, highlights the turn at or
//! above the first visible block, supports pointer click and keyboard activation
//! to scroll smoothly to a turn, and scrolls independently without disturbing
//! the transcript.

use std::sync::Arc;

use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Color32, CornerRadius, CursorIcon, FontId, Layout, Rect, Role, Sense, Stroke, StrokeKind, Ui, UiBuilder,
    Vec2, WidgetInfo, pos2,
};
use horizon_conversation::{BlockBody, BlockId, ConversationDocument, sanitize_outline_row_text};

use crate::theme::{self, ResolvedTheme};
use crate::typeface::{self, Weight};

use super::style::{ConversationMetrics, muted_text};
use super::virtual_list::BlockSlot;
use super::{exact_clicked, exact_hovered};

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

/// Return the outline rect inside `scroll_rect` when wide mode is active.
#[must_use]
pub(super) fn outline_rect_for_scroll_rect(scroll_rect: Rect, metrics: &ConversationMetrics) -> Option<Rect> {
    let wide = metrics.wide?;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutlineGalleyKey {
    width_bits: u32,
    font_size_bits: u32,
    theme: ResolvedTheme,
    pixels_per_point_bits: u32,
    atlas_epoch: u64,
}

impl OutlineGalleyKey {
    fn new(width: f32, font_size: f32, theme: ResolvedTheme, pixels_per_point: f32, atlas_epoch: u64) -> Self {
        Self {
            width_bits: width.to_bits(),
            font_size_bits: font_size.to_bits(),
            theme,
            pixels_per_point_bits: pixels_per_point.to_bits(),
            atlas_epoch,
        }
    }
}

struct CachedOutlineGalley {
    key: OutlineGalleyKey,
    galley: Arc<egui::Galley>,
}

struct OutlineRow {
    block_id: BlockId,
    content_hash: u64,
    text: String,
    cached_galley: Option<CachedOutlineGalley>,
}

/// Stateful wide-mode turn outline cached per conversation view.
#[derive(Default)]
pub(super) struct TurnOutlineState {
    synced_key: Option<(u64, u64)>,
    rows: Vec<OutlineRow>,
    cached_header: Option<CachedOutlineGalley>,
    scroll_offset_y: f32,
    last_content_height: f32,
    last_viewport_height: f32,
    last_current_block: Option<BlockId>,
    keep_current_in_view: bool,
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
    }

    /// Rect in which the outline takes the wheel. `None` below the wide step and
    /// while the outline has no rows, so the transcript keeps the wheel there.
    #[must_use]
    pub(super) fn wheel_rect(&self, scroll_rect: Rect, metrics: &ConversationMetrics) -> Option<Rect> {
        if self.rows.is_empty() {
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
    #[allow(clippy::too_many_arguments)]
    pub(super) fn show(
        &mut self,
        ui: &mut Ui,
        id_salt: u64,
        scroll_rect: Rect,
        first_visible_block: Option<BlockId>,
        atlas_epoch: u64,
        pointer_interactive: bool,
        metrics: &ConversationMetrics,
    ) -> TurnOutlineOutput {
        #[cfg(test)]
        {
            self.last_outline_rect = None;
            self.last_header_rect = None;
            self.last_row_rects.clear();
            self.last_current_row = None;
            self.last_focused_row = None;
        }

        let Some(outline_rect) = outline_rect_for_scroll_rect(scroll_rect, metrics) else {
            return TurnOutlineOutput::default();
        };
        if self.rows.is_empty() || outline_rect.width() <= 8.0 || outline_rect.height() <= 8.0 {
            return TurnOutlineOutput::default();
        }

        #[cfg(test)]
        {
            self.last_outline_rect = Some(outline_rect);
        }

        let current_block = current_row_for_first_visible(&self.rows, first_visible_block);
        let pixels_per_point = ui.ctx().pixels_per_point();
        let text_inset = (OUTLINE_TEXT_INSET_EM * metrics.body_size).round();
        let text_width = (outline_rect.width() - text_inset).max(40.0);
        let header_font_size = OUTLINE_HEADER_SIZE_EM * metrics.body_size;
        let row_font_size = OUTLINE_TEXT_SIZE_EM * metrics.body_size;
        let row_line_height = row_font_size * OUTLINE_LINE_HEIGHT_FACTOR;
        let row_gap = OUTLINE_ROW_GAP_EM * metrics.body_size;

        let header_galley = self.header_galley(ui, header_font_size, pixels_per_point, atlas_epoch, metrics.theme);
        let header_top = outline_rect.min.y + metrics.scroll_pad_top;
        let header_pos = pos2(outline_rect.min.x + text_inset, header_top);
        let header_rect = Rect::from_min_size(header_pos, header_galley.size());

        #[cfg(test)]
        {
            self.last_header_rect = Some(header_rect);
            self.last_current_row = current_block;
        }

        let list_top = header_rect.max.y + row_gap;
        let list_bottom = (outline_rect.max.y - metrics.scroll_pad_bottom).max(list_top);
        let list_rect = Rect::from_min_max(
            pos2(outline_rect.min.x, list_top),
            pos2(outline_rect.max.x, list_bottom),
        );
        let viewport_height = list_rect.height().max(0.0);

        let row_key = OutlineGalleyKey::new(text_width, row_font_size, metrics.theme, pixels_per_point, atlas_epoch);
        let (content_height, current_bounds) = self.measure_rows(
            ui,
            row_key,
            text_width,
            row_font_size,
            row_line_height,
            row_gap,
            current_block,
        );
        self.last_content_height = content_height;
        self.last_viewport_height = viewport_height;

        let row_geometry = Some((text_width.to_bits(), row_font_size.to_bits()));
        if self.last_row_geometry != row_geometry {
            self.last_row_geometry = row_geometry;
            self.keep_current_in_view = true;
        }
        let max_scroll = (content_height - viewport_height).max(0.0);
        self.scroll_offset_y = self.scroll_offset_y.clamp(0.0, max_scroll);
        if current_block != self.last_current_block || self.keep_current_in_view {
            self.last_current_block = current_block;
            self.keep_current_in_view = false;
            if let Some((row_top, row_bottom)) = current_bounds {
                if row_top < self.scroll_offset_y {
                    self.scroll_offset_y = row_top.clamp(0.0, max_scroll);
                } else if row_bottom > self.scroll_offset_y + viewport_height {
                    self.scroll_offset_y = (row_bottom - viewport_height).clamp(0.0, max_scroll);
                }
            }
        }

        let header_painter = ui.painter().with_clip_rect(ui.clip_rect().intersect(outline_rect));
        header_painter.galley(header_pos, header_galley, muted_text(metrics.theme));

        if viewport_height < 1.0 {
            return TurnOutlineOutput::default();
        }

        self.paint_visible_rows(
            ui,
            id_salt,
            list_rect,
            viewport_height,
            text_inset,
            row_line_height,
            row_gap,
            current_block,
            pointer_interactive,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_visible_rows(
        &mut self,
        ui: &mut Ui,
        id_salt: u64,
        list_rect: Rect,
        viewport_height: f32,
        text_inset: f32,
        row_line_height: f32,
        row_gap: f32,
        current_block: Option<BlockId>,
        pointer_interactive: bool,
    ) -> TurnOutlineOutput {
        let mut output = TurnOutlineOutput::default();
        let scroll_y = self.scroll_offset_y;
        let vis_top = scroll_y;
        let vis_bottom = scroll_y + viewport_height;

        ui.scope_builder(
            UiBuilder::new()
                .max_rect(list_rect)
                .layout(Layout::top_down(Align::Min)),
            |list_ui| {
                list_ui.set_clip_rect(list_ui.clip_rect().intersect(list_rect));
                let mut y = 0.0_f32;
                for (idx, row) in self.rows.iter().enumerate() {
                    if idx > 0 {
                        y += row_gap;
                    }
                    let Some(cached) = row.cached_galley.as_ref() else {
                        continue;
                    };
                    let row_h = cached.galley.size().y.max(row_line_height);
                    let row_bottom = y + row_h;
                    if row_bottom > vis_top && y < vis_bottom {
                        let row_rect = Rect::from_min_size(
                            pos2(list_rect.min.x, list_rect.min.y + y - scroll_y),
                            Vec2::new(list_rect.width(), row_h),
                        );
                        let row_id =
                            list_ui.make_persistent_id(("horizon_conv_outline_row", id_salt, row.block_id.line()));
                        #[cfg(test)]
                        self.last_row_rects.push((row.block_id, row_id, row_rect));

                        let sense = if pointer_interactive {
                            Sense::click_and_drag()
                        } else {
                            Sense::focusable_noninteractive()
                        };
                        let row_resp = list_ui.interact(row_rect, row_id, sense);
                        row_resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &row.text));

                        let hovered = pointer_interactive && exact_hovered(&row_resp, row_rect);
                        let is_current = current_block == Some(row.block_id);
                        let focused = row_resp.has_focus();
                        if hovered {
                            list_ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }

                        let painter = list_ui.painter();
                        if is_current {
                            let bar_rect =
                                Rect::from_min_size(row_rect.min, Vec2::new(OUTLINE_ACCENT_BAR_WIDTH, row_h));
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
                            pos2(row_rect.min.x + text_inset, row_rect.min.y),
                            Arc::clone(&cached.galley),
                            text_color,
                        );

                        let pointer_click = pointer_interactive
                            && exact_clicked(&row_resp, row_rect)
                            && row_resp.interact_pointer_pos().is_some();
                        let kbd_click = focused && row_resp.clicked() && row_resp.interact_pointer_pos().is_none();
                        if pointer_click || kbd_click {
                            output.clicked_block = Some(row.block_id);
                        }
                    }
                    y = row_bottom;
                }
            },
        );

        output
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
        let font = FontId::proportional(font_size);
        let job = LayoutJob::single_section(
            OUTLINE_HEADER_LABEL.to_owned(),
            typeface::format(&font, muted_text(resolved_theme), Weight::Medium),
        );
        let galley = ui.painter().layout_job(job);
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

    #[allow(clippy::too_many_arguments)]
    fn measure_rows(
        &mut self,
        ui: &Ui,
        row_key: OutlineGalleyKey,
        text_width: f32,
        font_size: f32,
        line_height: f32,
        row_gap: f32,
        current_block: Option<BlockId>,
    ) -> (f32, Option<(f32, f32)>) {
        let mut y = 0.0_f32;
        let mut current_bounds = None;
        for (idx, row) in self.rows.iter_mut().enumerate() {
            if idx > 0 {
                y += row_gap;
            }
            let needs_layout = row.cached_galley.as_ref().is_none_or(|c| c.key != row_key);
            if needs_layout {
                let galley = layout_outline_row_galley(ui, &row.text, text_width, font_size, line_height);
                #[cfg(test)]
                {
                    self.galley_layouts = self.galley_layouts.saturating_add(1);
                }
                row.cached_galley = Some(CachedOutlineGalley { key: row_key, galley });
            }
            let row_h = row
                .cached_galley
                .as_ref()
                .map_or(line_height, |c| c.galley.size().y.max(line_height));
            if current_block == Some(row.block_id) {
                current_bounds = Some((y, y + row_h));
            }
            y += row_h;
        }
        (y, current_bounds)
    }
}

fn layout_outline_row_galley(
    ui: &Ui,
    text: &str,
    text_width: f32,
    font_size: f32,
    line_height: f32,
) -> Arc<egui::Galley> {
    let font = FontId::proportional(font_size);
    let mut format = TextFormat::simple(font, Color32::PLACEHOLDER);
    format.line_height = Some(line_height);
    let mut job = LayoutJob::single_section(text.to_owned(), format);
    job.wrap = TextWrapping {
        max_width: text_width,
        max_rows: 2,
        break_anywhere: false,
        overflow_character: Some('…'),
    };
    ui.painter().layout_job(job)
}

#[must_use]
fn current_row_for_first_visible(rows: &[OutlineRow], first_visible: Option<BlockId>) -> Option<BlockId> {
    let fv = first_visible?;
    let idx = rows.partition_point(|row| row.block_id <= fv);
    if idx > 0 { Some(rows[idx - 1].block_id) } else { None }
}

impl super::ConversationView {
    pub(super) fn prepare_outline_for_frame(
        &mut self,
        ui: &Ui,
        doc: &ConversationDocument,
        scroll_rect: Rect,
        options: super::ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) {
        if metrics.wide.is_some() {
            self.outline
                .sync(doc, options.history.history_generation, self.virtual_list.slots());
            self.outline
                .consume_wheel_if_hovered(ui, scroll_rect, metrics, options.pointer_interactive);
        }
    }

    pub(super) fn show_outline_for_frame(
        &mut self,
        ui: &mut Ui,
        scroll_rect: Rect,
        atlas_epoch: u64,
        options: super::ConversationViewOptions,
        metrics: &ConversationMetrics,
    ) -> bool {
        let outline_out = self.outline.show(
            ui,
            self.id_salt,
            scroll_rect,
            self.virtual_list.first_visible_block(metrics.scroll_pad_top),
            atlas_epoch,
            options.pointer_interactive,
            metrics,
        );
        if let Some(target_block) = outline_out.clicked_block
            && self.animate_scroll_to_block(target_block, super::BlockAlign::Top) == super::ScrollToBlock::Scheduled
        {
            ui.ctx().request_repaint();
        }
        outline_out.has_focus
    }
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

    pub(super) fn reset_test_counters(&mut self) {
        self.sync_scans = 0;
        self.row_allocations = 0;
        self.galley_layouts = 0;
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
