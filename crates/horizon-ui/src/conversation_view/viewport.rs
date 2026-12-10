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
        full_w: f32,
        column_width: f32,
        frame: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        actions: &mut Vec<ConversationAction>,
    ) -> (usize, f32, Option<Rect>) {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let total_height = self.virtual_list.total_height();
        ui.allocate_exact_size(Vec2::new(full_w, metrics.scroll_pad_top), Sense::hover());

        let adj_min_y = (viewport.min.y - metrics.scroll_pad_top).max(0.0);
        let adj_max_y = (viewport.max.y - metrics.scroll_pad_top).max(adj_min_y);
        let visible = self.virtual_list.visible_range(adj_min_y, adj_max_y, metrics.overscan);
        let visible_count = visible.len();

        let top_spacer = self
            .virtual_list
            .slots()
            .get(visible.start)
            .map_or(0.0, |slot| slot.y_start);
        if top_spacer > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, top_spacer), Sense::hover());
        }

        let side_margin = ((full_w - column_width) * 0.5).max(metrics.scroll_pad_x);
        let mut rendered_bottom = top_spacer;
        let mut above_height_delta = 0.0_f32;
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
                rendered_bottom = slot.y_start;
                continue;
            }
            if idx > 0 && rendered_bottom > top_spacer {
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

            let measured_h = block_resp.response.rect.height();
            above_height_delta += self.virtual_list.record_measured_height(idx, measured_h, adj_min_y);
            rendered_bottom = slot.y_start + measured_h;
        }

        self.cache.trim_to_budget(frame);

        let remaining = (total_height - rendered_bottom).max(0.0) + metrics.scroll_pad_bottom;
        if remaining > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, remaining), Sense::hover());
        }

        (visible_count, above_height_delta, first_column_rect)
    }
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
