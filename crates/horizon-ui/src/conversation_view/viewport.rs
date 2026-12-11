use egui::scroll_area::ScrollSource;
use egui::{Rect, ScrollArea, Sense, Ui, Vec2};
use horizon_conversation::{BlockId, ConversationDocument};

use crate::theme;

use super::blocks::{BlockRenderCtx, render_block};
use super::cache::{
    CachedBlockLayout, LayoutCacheKey, LayoutInputs, LayoutKeyParams, STYLE_FLAG_EXPANDED, TAG_BLOCK_LAYOUT,
};
use super::inline::GalleyPool;
use super::style::ConversationMetrics;
use super::{ConversationAction, ConversationView, ConversationViewOptions, EmbedPainter};

impl ConversationView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_visible_viewport(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        scroll_rect_min_y: f32,
        full_w: f32,
        column_width: f32,
        frame: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        actions: &mut Vec<ConversationAction>,
    ) -> (usize, bool, Option<Rect>) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let total_height = self.virtual_list.total_height();
        let adj_min_y = (viewport.min.y - metrics.scroll_pad_top).max(0.0);
        let adj_max_y = (viewport.max.y - metrics.scroll_pad_top).max(adj_min_y);
        let visible = self.virtual_list.visible_range(adj_min_y, adj_max_y, metrics.overscan);
        let visible_count = visible.len();

        let top_spacer = self
            .virtual_list
            .slots()
            .get(visible.start)
            .map_or(0.0, |slot| slot.y_start);

        let actual_origin_y = ui.min_rect().min.y;
        let (combined_top, pad_bottom) =
            combined_vertical_padding(ui, scroll_rect_min_y, viewport.min.y, top_spacer, metrics);
        let expected_end_y = f64::from(actual_origin_y)
            + f64::from(combined_top)
            + f64::from(total_height - top_spacer)
            + f64::from(pad_bottom);
        if combined_top > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, combined_top), Sense::hover());
        }

        let side_margin = ((full_w - column_width) * 0.5).max(metrics.scroll_pad_x);
        let mut rendered_any = false;
        let mut any_height_changed = false;
        let mut rendered_height_delta = 0.0_f64;
        let mut first_column_rect: Option<Rect> = None;

        let pixels_per_point = ui.ctx().pixels_per_point();

        for idx in visible {
            let Some(block) = doc.blocks.get(idx) else {
                continue;
            };
            let Some(slot) = self.virtual_list.slots().get(idx).copied() else {
                continue;
            };
            if options.hide_trailing_question
                && idx + 1 == doc.blocks.len()
                && matches!(block.body, horizon_conversation::BlockBody::Question(_))
            {
                continue;
            }
            if rendered_any {
                ui.allocate_exact_size(Vec2::new(full_w, metrics.block_gap), Sense::hover());
            }

            let expanded = self.is_tool_run_expanded(block.id, options.expand_tool_runs_by_default);
            let cache_key = block_layout_cache_key(
                block.id,
                slot.content_hash,
                column_width,
                pixels_per_point,
                expanded,
                metrics,
            );

            let cached_hit = self.cache.get(&cache_key, frame);
            let streaming_prev = if cached_hit.is_none() {
                self.cache.get_for_streaming_reuse(&cache_key)
            } else {
                None
            };
            let mut pool = match (&cached_hit, &streaming_prev) {
                (Some(cached), _) => GalleyPool::hit(&cached.galleys),
                (None, Some(prev)) => GalleyPool::miss_with_reuse(&prev.galleys),
                (None, None) => GalleyPool::miss(),
            };

            let mut block_col_rect = None;
            let block_resp = ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                ui.add_space(side_margin);
                let col_resp = ui.vertical(|ui| {
                    ui.set_width(column_width);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    let mut render_ctx = BlockRenderCtx {
                        block_id: block.id,
                        column_width,
                        metrics,
                        tool_expanded: expanded,
                        pool: &mut pool,
                        embed_painter,
                        actions,
                    };
                    render_block(ui, block, &mut render_ctx);
                });
                block_col_rect = Some(col_resp.response.rect);
            });
            if first_column_rect.is_none() {
                first_column_rect = block_col_rect;
            }

            #[cfg(test)]
            {
                self.last_frame_shaped_galleys = self.last_frame_shaped_galleys.saturating_add(pool.shaped_count());
            }
            if let Some(galleys) = pool.into_galleys() {
                self.cache.insert(cache_key, CachedBlockLayout { galleys }, frame);
            }

            let prev_h = slot.height;
            let measured_h = block_resp.response.rect.height();
            let height_changed = self.virtual_list.record_slot_height(idx, measured_h);
            any_height_changed |= height_changed;
            if height_changed {
                rendered_height_delta += f64::from(measured_h.max(1.0)) - f64::from(prev_h);
            }
            rendered_any = true;
        }

        self.cache.trim_to_budget(frame);
        allocate_bottom_spacer(ui, full_w, expected_end_y + rendered_height_delta);

        (visible_count, any_height_changed, first_column_rect)
    }
}

/// Allocate the trailing viewport spacer so `ScrollArea`'s content height matches
/// `scroll_pad_top + total_height + scroll_pad_bottom` without 1/32 pt `block_gap`
/// quantization drift clamping tail-follow offsets on the next frame.
fn allocate_bottom_spacer(ui: &mut Ui, full_w: f32, expected_content_end_y: f64) {
    #[allow(clippy::cast_possible_truncation)]
    let remaining = (((expected_content_end_y - f64::from(ui.cursor().top())).max(0.0) * 32.0).ceil() / 32.0) as f32;
    if remaining > 0.0 {
        ui.allocate_exact_size(Vec2::new(full_w, remaining), Sense::hover());
    }
}

/// `ScrollArea::begin` rounds `scroll_rect.min.y - state.offset.y` to physical
/// pixels, and `allocate_exact_size` quantizes each call to `GUI_ROUNDING`
/// (1/32 pt). Combine top padding, the sub-pixel residual, and `top_spacer`
/// in `f64` into one allocation so fractional height changes above the
/// viewport cancel out before rounding and total content height stays exact.
fn combined_vertical_padding(
    ui: &Ui,
    scroll_rect_min_y: f32,
    viewport_min_y: f32,
    top_spacer: f32,
    metrics: &ConversationMetrics,
) -> (f32, f32) {
    let actual_origin_y = ui.min_rect().min.y;
    let max_residual = f64::from((1.0 / ui.ctx().pixels_per_point().max(1.0)).min(metrics.scroll_pad_top * 0.5));
    let subpixel_residual = (f64::from(scroll_rect_min_y) - f64::from(viewport_min_y) - f64::from(actual_origin_y))
        .clamp(-max_residual, max_residual);
    #[allow(clippy::cast_possible_truncation)]
    let combined_top = (f64::from(metrics.scroll_pad_top) + subpixel_residual + f64::from(top_spacer)).max(0.0) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let pad_bottom = (f64::from(metrics.scroll_pad_bottom) - subpixel_residual).max(0.0) as f32;
    (combined_top, pad_bottom)
}

pub(super) fn block_layout_cache_key(
    block_id: BlockId,
    content_hash: u64,
    column_width: f32,
    pixels_per_point: f32,
    expanded: bool,
    metrics: &ConversationMetrics,
) -> LayoutCacheKey {
    let body_font = metrics.body_font();
    LayoutCacheKey {
        block_id,
        inputs: LayoutInputs::from_params(LayoutKeyParams {
            tag: TAG_BLOCK_LAYOUT,
            content_hash,
            wrap_width: column_width,
            font: &body_font,
            line_height: metrics.body_line_height,
            text_color: theme::FG(),
            bg_color: theme::BG(),
            theme: metrics.theme,
            zoom: metrics.zoom,
            pixels_per_point,
            indent: 0.0,
            marker_width: 0.0,
            style_flags: if expanded { STYLE_FLAG_EXPANDED } else { 0 },
        }),
    }
}

pub(super) fn build_vertical_scroll_area(
    ui: &mut Ui,
    id_salt: u64,
    pointer_interactive: bool,
    scroll_override: Option<f32>,
) -> ScrollArea {
    ui.spacing_mut().scroll.kinetic.rubber_band = false;
    let scroll_source = if pointer_interactive {
        ScrollSource::SCROLL_BAR | ScrollSource::MOUSE_WHEEL
    } else {
        ScrollSource::NONE
    };
    let mut scroll = ScrollArea::vertical()
        .id_salt(("horizon_conversation_scroll", id_salt))
        .auto_shrink([false, false])
        .animated(false)
        .scroll_source(scroll_source);
    if let Some(offset) = scroll_override {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    scroll
}
