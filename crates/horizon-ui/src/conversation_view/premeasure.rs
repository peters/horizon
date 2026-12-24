//! Same-frame local pre-measurement before `ScrollArea::show_viewport`.
//!
//! Measuring unmeasured visible blocks and updated embeds inside an invisible
//! sizing child `Ui` before painting the scroll viewport lets the virtual list
//! settle heights and restore the active [`super::virtual_list::ScrollAnchor`]
//! in a single paint pass without one-frame content jumps or extra repaints.

use std::time::Duration;

use egui::{Align, Layout, Pos2, Rect, Sense, Ui, Vec2};
use horizon_conversation::{BlockBody, BlockId, ConversationDocument, Embed, Node};

use super::blocks::{
    BlockRenderCtx, ListMarkerInputs, block_node_root, can_descend_container, can_render_nodes,
    list_item_marker_col_width, list_item_wrap_width, list_ordered_marker_col_width, quote_horizontal_metrics,
    render_block,
};
use super::cache::CachedBlockLayout;
use super::inline::GalleyPool;
use super::style::ConversationMetrics;
use super::unfound_guess::only_unfound_guesses;
use super::viewport::block_layout_cache_key;
use super::virtual_list::{AnchorRestoreMode, ScrollAnchor, SpaceMotion, VirtualListState};
use super::{ConversationAction, ConversationView, ConversationViewOptions, EmbedPainter};

/// Bounded number of local pre-measure iterations per frame.
const MAX_PREMEASURE_PASSES: usize = 4;

/// Minimum offset change (logical points) that requires updating the scroll override.
pub(super) const OFFSET_EPSILON: f32 = 0.01;

struct SizingEmbedPainter<'a> {
    inner: &'a dyn EmbedPainter,
    embed_height_sum: f32,
    any_unmeasurable: bool,
}

impl<'a> SizingEmbedPainter<'a> {
    const fn new(inner: &'a dyn EmbedPainter) -> Self {
        Self {
            inner,
            embed_height_sum: 0.0,
            any_unmeasurable: false,
        }
    }
}

impl EmbedPainter for SizingEmbedPainter<'_> {
    fn paint_embed(
        &mut self,
        ui: &mut Ui,
        _block_id: BlockId,
        embed: &Embed,
        max_width: f32,
        metrics: &ConversationMetrics,
    ) -> Option<ConversationAction> {
        let height = if let Some(row_state) = self.inner.sent_file_row_state(embed) {
            Some(super::embed_download::measure_sent_file_row_height(
                ui, embed, &row_state, max_width, metrics,
            ))
        } else {
            self.inner.measure_embed_height(ui, embed, max_width, metrics)
        };
        if let Some(height) = height {
            self.embed_height_sum += height;
            // An empty allocation would still add the gap between two nodes.
            if height > 0.0 {
                ui.allocate_exact_size(Vec2::new(max_width, height), Sense::hover());
            }
        } else {
            self.any_unmeasurable = true;
        }
        None
    }
}

impl ConversationView {
    /// Free space that the view holds below the last message.
    #[cfg(test)]
    pub(crate) const fn free_space(&self) -> f32 {
        self.virtual_list.tail_slack()
    }

    /// Upper edge of the composer or the card below the view.
    #[cfg(test)]
    pub(crate) const fn composer_top(&self) -> Option<f32> {
        self.virtual_list.list_end()
    }

    /// Whether the view removes the space below the end now.
    #[cfg(test)]
    pub(crate) const fn is_closing_space(&self) -> bool {
        self.virtual_list.is_closing_space()
    }

    /// Whether the text from `first_line` to the end, or all loaded text, is
    /// shorter than the viewport.
    pub(crate) fn has_room_above(&self, first_line: Option<u64>) -> bool {
        self.place_hold
            .metrics()
            .is_some_and(|metrics| self.virtual_list.has_room_above(first_line, &metrics))
    }

    /// Measure any unmeasured blocks or changed embeds intersecting the viewport
    /// (plus overscan) before `ScrollArea::show_viewport`, keeping the active
    /// anchor or tail-follow position exact in the same frame.
    ///
    /// Returns the vertical scroll offset at which `ScrollArea::begin` will paint.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn converge_visible_heights_before_paint(
        &mut self,
        ui: &mut Ui,
        viewport_height: f32,
        full_w: f32,
        column_width: f32,
        frame: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
        content_pad_y: f32,
    ) -> f32 {
        let scroll_pad_top = metrics.scroll_pad_top;
        let motion = SpaceMotion::read(ui);
        let change_in = self
            .virtual_list
            .update_tail_slack(viewport_height, content_pad_y, scroll_pad_top, motion);
        if let Some(seconds) = change_in {
            ui.ctx().request_repaint_after(Duration::from_secs_f64(seconds));
        }
        let scroll_area_y = VirtualListState::scroll_area_offset_y(ui, self.id_salt);
        let mut paint_y =
            self.virtual_list
                .peek_paint_offset_y(ui, self.id_salt, viewport_height, content_pad_y, scroll_pad_top);

        if self.virtual_list.slots().is_empty() {
            return paint_y;
        }

        // Fast path for steady idle frames: zero allocations and zero cache touches.
        let initial_visible = visible_range_at(
            &self.virtual_list,
            paint_y,
            viewport_height,
            scroll_pad_top,
            metrics.overscan,
        );
        let pin_idx = self.virtual_list.active_pin_target_index();
        let pin_needs_work = pin_idx.is_some_and(|idx| {
            let slot = self.virtual_list.slots()[idx];
            !slot.measured || slot.has_embed
        });
        let visible_needs_work = self.virtual_list.slots()[initial_visible]
            .iter()
            .any(|slot| !slot.measured || slot.has_embed);

        if !pin_needs_work && !visible_needs_work {
            if let Some(target) = self
                .virtual_list
                .resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top)
            {
                if scroll_area_y.is_none_or(|y| (target - y).abs() > OFFSET_EPSILON) {
                    self.virtual_list.set_pending_scroll_offset(target);
                } else {
                    self.virtual_list.clear_pending_scroll_offset(target);
                }
                self.virtual_list.clear_active_pin();
                return target;
            }
            return paint_y;
        }

        let local_anchor = (!self.virtual_list.is_following_tail() && !self.virtual_list.has_active_pin())
            .then(|| {
                self.virtual_list
                    .premeasure_anchor(paint_y, viewport_height, scroll_pad_top)
            })
            .flatten();

        let mut any_unmeasurable_embed = false;
        for _ in 0..MAX_PREMEASURE_PASSES {
            let (any_changed, unmeasurable) = self.premeasure_visible_pass(
                ui,
                paint_y,
                viewport_height,
                full_w,
                column_width,
                frame,
                doc,
                options,
                metrics,
                embed_painter,
            );
            any_unmeasurable_embed |= unmeasurable;

            self.virtual_list.flush_offsets(metrics.block_gap);
            let _ = self
                .virtual_list
                .update_tail_slack(viewport_height, content_pad_y, scroll_pad_top, motion);

            let next_paint_y = self.resolve_premeasure_target_y(
                paint_y,
                scroll_area_y,
                local_anchor,
                any_changed,
                viewport_height,
                content_pad_y,
                scroll_pad_top,
            );

            let moved = (next_paint_y - paint_y).abs() > OFFSET_EPSILON;
            paint_y = next_paint_y;
            if !any_changed && !moved {
                break;
            }
        }

        if self.virtual_list.has_active_pin()
            && !any_unmeasurable_embed
            && self
                .virtual_list
                .is_active_pin_settled(paint_y, viewport_height, scroll_pad_top, metrics.overscan)
        {
            self.virtual_list.clear_active_pin();
        }

        paint_y
    }

    #[allow(clippy::too_many_arguments)]
    fn premeasure_visible_pass(
        &mut self,
        ui: &mut Ui,
        paint_y: f32,
        viewport_height: f32,
        full_w: f32,
        column_width: f32,
        frame: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
    ) -> (bool, bool) {
        let visible = visible_range_at(
            &self.virtual_list,
            paint_y,
            viewport_height,
            metrics.scroll_pad_top,
            metrics.overscan,
        );
        let target_pin_idx = self.virtual_list.active_pin_target_index();
        let mut any_changed = false;
        let mut any_unmeasurable = false;

        if let Some(idx) = target_pin_idx
            && !visible.contains(&idx)
        {
            let (changed, unmeasurable) = self.maybe_premeasure_slot(
                ui,
                full_w,
                column_width,
                frame,
                idx,
                doc,
                options,
                metrics,
                embed_painter,
            );
            any_changed |= changed;
            any_unmeasurable |= unmeasurable;
        }

        for idx in visible {
            let (changed, unmeasurable) = self.maybe_premeasure_slot(
                ui,
                full_w,
                column_width,
                frame,
                idx,
                doc,
                options,
                metrics,
                embed_painter,
            );
            any_changed |= changed;
            any_unmeasurable |= unmeasurable;
        }

        (any_changed, any_unmeasurable)
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_premeasure_target_y(
        &mut self,
        paint_y: f32,
        scroll_area_y: Option<f32>,
        local_anchor: Option<ScrollAnchor>,
        any_changed: bool,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) -> f32 {
        if self.virtual_list.is_following_tail() {
            let max_scroll = (self.virtual_list.total_height() + content_pad_y - viewport_height).max(0.0);
            if any_changed
                || (max_scroll - paint_y).abs() > OFFSET_EPSILON
                || scroll_area_y.is_none_or(|y| (max_scroll - y).abs() > OFFSET_EPSILON)
            {
                self.virtual_list.set_pending_scroll_to_bottom();
            }
            return max_scroll;
        }
        if let Some(target) = self
            .virtual_list
            .resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top)
        {
            if scroll_area_y.is_none_or(|y| (target - y).abs() > OFFSET_EPSILON) {
                self.virtual_list.set_pending_scroll_offset(target);
            } else {
                self.virtual_list.clear_pending_scroll_offset(target);
            }
            return target;
        }
        if let Some(anchor) = local_anchor {
            let target = self.virtual_list.restore_anchor_clamped(
                anchor,
                scroll_pad_top,
                AnchorRestoreMode::ExactPx,
                viewport_height,
                content_pad_y,
            );
            if (target - paint_y).abs() > OFFSET_EPSILON {
                self.virtual_list.set_pending_scroll_offset(target);
            }
            return target;
        }
        paint_y
    }

    /// Same-frame safety net when any block height still changed during
    /// `ScrollArea::show_viewport` (for example a custom `EmbedPainter` without
    /// `measure_embed_height` or a nested horizontal scrollbar appearing).
    pub(super) fn reconcile_post_viewport_anchor(
        &mut self,
        painted_y: f32,
        user_scroll_delta: f32,
        pre_viewport_anchor: Option<ScrollAnchor>,
        viewport_height: f32,
        content_pad_y: f32,
        scroll_pad_top: f32,
    ) -> bool {
        let new_max_scroll = (self.virtual_list.total_height() + content_pad_y - viewport_height).max(0.0);
        if self.virtual_list.is_following_tail() {
            if (new_max_scroll - painted_y).abs() > OFFSET_EPSILON {
                self.virtual_list.set_pending_scroll_to_bottom();
                return true;
            }
            return false;
        }
        let target_y = self
            .virtual_list
            .resolve_active_pin(viewport_height, content_pad_y, scroll_pad_top)
            .or_else(|| {
                pre_viewport_anchor.map(|anchor| {
                    self.virtual_list.restore_anchor_clamped(
                        anchor,
                        scroll_pad_top,
                        AnchorRestoreMode::ExactPx,
                        viewport_height,
                        content_pad_y,
                    )
                })
            });
        let Some(target_y) = target_y else {
            return false;
        };
        if (target_y - painted_y).abs() > OFFSET_EPSILON {
            let corrected = (target_y + user_scroll_delta).clamp(0.0, new_max_scroll);
            self.virtual_list.set_pending_scroll_offset(corrected);
            return true;
        }
        false
    }

    #[allow(clippy::too_many_arguments)]
    fn maybe_premeasure_slot(
        &mut self,
        ui: &mut Ui,
        full_w: f32,
        column_width: f32,
        frame: u64,
        idx: usize,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
    ) -> (bool, bool) {
        let Some(slot) = self.virtual_list.slots().get(idx).copied() else {
            return (false, false);
        };
        let Some(block) = doc.blocks.get(idx) else {
            return (false, false);
        };
        if slot.measured && slot.height <= 0.0 && !slot.has_embed {
            return (false, false);
        }
        if slot.measured {
            if !slot.has_embed {
                return (false, false);
            }
            let Some(embed_sum) = measure_block_embed_heights(ui, &block.body, column_width, metrics, embed_painter)
            else {
                return (false, true);
            };
            if (embed_sum - slot.embed_height_sum).abs() <= OFFSET_EPSILON {
                return (false, false);
            }
        }

        match self.measure_block_offscreen(
            ui,
            full_w,
            column_width,
            frame,
            idx,
            doc,
            options,
            metrics,
            embed_painter,
            None,
        ) {
            Some((measured_h, embed_h_sum)) => (
                self.virtual_list
                    .record_premeasured_height(idx, measured_h, embed_h_sum),
                false,
            ),
            None => (false, true),
        }
    }

    pub(super) fn measure_opening_group(
        &mut self,
        ui: &Ui,
        width: f32,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
    ) -> Option<f32> {
        let idx = self.virtual_list.opening_group_index()?;
        let mut bottom = 0.0;
        let (height, embeds) = self.measure_block_offscreen(
            ui,
            width.max(metrics.column_width),
            metrics.column_width,
            self.frame_counter,
            idx,
            doc,
            options,
            metrics,
            embed_painter,
            Some(&mut bottom),
        )?;
        self.virtual_list.record_premeasured_height(idx, height, embeds);
        self.virtual_list.flush_offsets(metrics.block_gap);
        Some(bottom)
    }

    #[allow(clippy::too_many_arguments)]
    fn measure_block_offscreen(
        &mut self,
        ui: &Ui,
        full_w: f32,
        column_width: f32,
        frame: u64,
        idx: usize,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &dyn EmbedPainter,
        opening: Option<&mut f32>,
    ) -> Option<(f32, f32)> {
        let block = doc.blocks.get(idx)?;
        let slot = self.virtual_list.slots().get(idx).copied()?;
        #[cfg(test)]
        {
            self.last_frame_offscreen_premeasures = self.last_frame_offscreen_premeasures.saturating_add(1);
        }

        if only_unfound_guesses(&block.body, &|asset| embed_painter.known_image_size(asset)).is_some() {
            return Some((0.0, 0.0));
        }
        let pixels_per_point = ui.ctx().pixels_per_point();
        let expanded = self.is_tool_run_drawn_expanded(block.id, options.expand_tool_runs_by_default);
        let cache_key = block_layout_cache_key(
            block.id,
            slot.content_hash,
            column_width,
            pixels_per_point,
            expanded,
            options.lane_rows,
            metrics,
        );

        let cached_hit = self.cache.get(&cache_key, frame);
        let streaming_prev = if cached_hit.is_none() {
            self.cache.get_for_streaming_reuse(&cache_key)
        } else {
            None
        };
        let redrawn_prev = if idx + 1 == doc.blocks.len() && matches!(block.body, BlockBody::Agent(_)) {
            self.cache.note_reply_tail(&cache_key)
        } else {
            None
        };
        let mut pool = match (&cached_hit, &streaming_prev, &redrawn_prev) {
            (Some(cached), _, _) => GalleyPool::hit(&cached.galleys),
            (None, Some(prev), _) => GalleyPool::miss_with_reuse(&prev.galleys),
            (None, None, Some(prev)) => GalleyPool::miss_with_redraw(&prev.galleys),
            (None, None, None) => GalleyPool::miss(),
        };

        let mut sizing_embed = SizingEmbedPainter::new(embed_painter);
        let mut dummy_actions = Vec::new();
        let side_margin = metrics.column_left;
        let measure_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(full_w, 100_000.0));

        // Build an independent top-level sizing `Ui` instead of `ui.new_child`
        // so pre-measuring a variable number of blocks never shifts the parent
        // `Ui`'s `next_auto_id_salt` between frames (which would break widget
        // identity and hover/click/selection hit-testing inside `ScrollArea`).
        let builder = egui::UiBuilder::new()
            .layer_id(ui.layer_id())
            .style(std::sync::Arc::clone(ui.style()))
            .max_rect(measure_rect)
            .layout(Layout::top_down(Align::Min))
            .invisible();
        // Sizing mode removes vertical centering from horizontal rows. Keep
        // their real baselines when the expanded list sets a reading position.
        let mut child_ui = Ui::new(
            ui.ctx().clone(),
            egui::Id::unique(("horizon_conv_premeasure", self.id_salt, block.id)),
            if opening.is_some() {
                builder
            } else {
                builder.sizing_pass()
            },
        );
        // Empty clip rect ensures sizing widgets have `interact_rect = Rect::NOTHING`
        // and can never shadow real pointer hits, hover, or text selection.
        child_ui.set_clip_rect(Rect::NOTHING);
        child_ui.spacing_mut().item_spacing = Vec2::ZERO;
        let block_resp = child_ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(side_margin);
            ui.vertical(|ui| {
                ui.set_width(column_width);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let mut render_ctx = BlockRenderCtx {
                    block_id: block.id,
                    column_width,
                    metrics,
                    tool_expanded: expanded,
                    lane_rows: options.lane_rows,
                    pool: &mut pool,
                    embed_painter: &mut sizing_embed,
                    actions: &mut dummy_actions,
                    find: None,
                };
                if let Some(bottom) = opening
                    && let BlockBody::ToolRun(calls) = &block.body
                {
                    let top = ui.cursor().top();
                    super::tool_run::render_tool_run(ui, calls, &mut render_ctx, Some(bottom));
                    *bottom -= top;
                } else {
                    render_block(ui, block, &mut render_ctx);
                }
            });
        });

        #[cfg(test)]
        {
            self.last_frame_shaped_galleys = self.last_frame_shaped_galleys.saturating_add(pool.shaped_count());
        }
        if let Some(galleys) = pool.into_galleys() {
            self.cache.insert(cache_key, CachedBlockLayout { galleys }, frame);
        }

        if sizing_embed.any_unmeasurable {
            return None;
        }
        Some((block_resp.response.rect.height(), sizing_embed.embed_height_sum))
    }
}

fn visible_range_at(
    list: &VirtualListState,
    paint_y: f32,
    viewport_height: f32,
    scroll_pad_top: f32,
    overscan: f32,
) -> std::ops::Range<usize> {
    let loaded_origin = list.loaded_origin_y(scroll_pad_top);
    #[allow(clippy::cast_possible_truncation)]
    let adj_min = (f64::from(paint_y) - loaded_origin) as f32;
    #[allow(clippy::cast_possible_truncation)]
    let adj_max = (f64::from(paint_y) + f64::from(viewport_height) - loaded_origin) as f32;
    list.visible_range(adj_min, adj_max, overscan)
}

pub(super) fn measure_block_embed_heights(
    ui: &mut Ui,
    body: &BlockBody,
    column_width: f32,
    metrics: &ConversationMetrics,
    embed_painter: &dyn EmbedPainter,
) -> Option<f32> {
    let Some((nodes, root_width)) = block_node_root(body, column_width, metrics) else {
        return Some(0.0);
    };
    measure_nodes_embed_heights(ui, nodes, root_width, 0, metrics, embed_painter)
}

fn measure_nodes_embed_heights(
    ui: &mut Ui,
    nodes: &[Node],
    wrap_width: f32,
    depth: usize,
    metrics: &ConversationMetrics,
    embed_painter: &dyn EmbedPainter,
) -> Option<f32> {
    if !can_render_nodes(depth) {
        return Some(0.0);
    }
    let mut total = 0.0_f32;
    for node in nodes {
        match node {
            Node::Embed(embed) => {
                let height = if let Some(row_state) = embed_painter.sent_file_row_state(embed) {
                    super::embed_download::measure_sent_file_row_height(ui, embed, &row_state, wrap_width, metrics)
                } else {
                    embed_painter.measure_embed_height(ui, embed, wrap_width, metrics)?
                };
                total += height;
            }
            Node::Quote(children) => {
                if !can_descend_container(depth) {
                    continue;
                }
                let (_, inner_w) = quote_horizontal_metrics(wrap_width, metrics);
                total += measure_nodes_embed_heights(ui, children, inner_w, depth + 1, metrics, embed_painter)?;
            }
            Node::List { ordered, start, items } => {
                if !can_descend_container(depth) {
                    continue;
                }
                let ordered_marker_col = list_ordered_marker_col_width(
                    ui,
                    ListMarkerInputs {
                        ordered: *ordered,
                        start: *start,
                        item_count: items.len(),
                        wrap_width,
                        indent: 0.0,
                    },
                    metrics,
                    None,
                );
                for item in items {
                    let marker_col = list_item_marker_col_width(item, *ordered, ordered_marker_col, metrics);
                    let item_w = list_item_wrap_width(wrap_width, marker_col);
                    total += measure_nodes_embed_heights(ui, &item.nodes, item_w, depth + 1, metrics, embed_painter)?;
                }
            }
            Node::Paragraph(_) | Node::Heading { .. } | Node::Code { .. } | Node::Table { .. } => {}
        }
    }
    Some(total)
}
