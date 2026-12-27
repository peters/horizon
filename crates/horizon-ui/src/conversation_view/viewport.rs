use std::ops::Range;

use egui::scroll_area::ScrollSource;
use egui::{Align, FontId, Layout, Rect, ScrollArea, Sense, Ui, UiBuilder, Vec2, pos2};
use horizon_conversation::{BlockId, ConversationDocument, Node};
use horizon_core::TextPoint;

use crate::theme;
use crate::typeface::Weight;

use super::blocks::{BlockRenderCtx, render_block};
use super::cache::{
    CachedBlockLayout, LayoutCacheKey, LayoutInputs, LayoutKeyParams, STYLE_FLAG_EXPANDED, STYLE_FLAG_LANE_ROWS,
    STYLE_FLAG_SINGLE_LINE_ELIDE, TAG_BLOCK_LAYOUT, TAG_LOADING_ROW, hash_tagged_str, weight_style_bits,
};
use super::chrome::lookup_or_layout_status_galley;
use super::divider::{dim_shapes_since, next_shape, paint_screen_break};
use super::find::{FindPaint, ScrollbarFindMarks, paint_scrollbar_find_marks};
use super::frame;
use super::inline::GalleyPool;
use super::selection;
use super::style::{ConversationMetrics, cleared_opacity, muted_text};
use super::top_status::{TopStatus, TopStatusInput, top_status};
use super::unfound_guess::only_unfound_guesses;
use super::virtual_list::ScrollAnchor;
use super::{CachedStatusGalley, ConversationAction, ConversationView, ConversationViewOptions, EmbedPainter};

/// Plain static loading indicator painted inside the unloaded top reserve.
#[cfg(test)]
pub(super) const LOADING_EARLIER_LABEL: &str = TopStatus::Loading.label();

pub(super) struct ViewportRenderOutcome {
    pub(super) visible_count: usize,
    pub(super) any_height_changed: bool,
    pub(super) first_column_rect: Option<Rect>,
    #[cfg(test)]
    pub(super) loading_row_rect: Option<Rect>,
}

#[derive(Clone, Copy)]
struct LoadingRowLayout {
    column_min_x: f32,
    column_width: f32,
    content_origin_y: f32,
    subpixel_residual: f64,
    scroll_rect_min_y: f32,
    viewport_height: f32,
    top_reserve: f32,
    atlas_epoch: u64,
}

pub(super) struct ScrollViewportPassOutput {
    pub(super) visible_block_count: usize,
    pub(super) any_height_changed: bool,
    pub(super) first_column_rect: Option<Rect>,
    #[cfg(test)]
    pub(super) loading_row_rect: Option<Rect>,
    pub(super) painted_y: f32,
    pub(super) pre_viewport_anchor: Option<ScrollAnchor>,
    pub(super) actual_scroll_y: f32,
    pub(super) actual_content_height: f32,
    pub(super) scrollbar_interacted: bool,
}

impl ConversationView {
    pub(super) fn prepare_scroll_animation_for_frame(
        &mut self,
        ui: &Ui,
        viewport_height: f32,
        content_pad_y: f32,
        metrics: &ConversationMetrics,
    ) {
        let now_secs = ui.input(|input| input.time);
        let reduced_motion = ui.style().animation_time <= 0.0;
        self.virtual_list
            .sync_viewport_height(viewport_height, metrics.scroll_pad_top);
        self.virtual_list.step_scroll_animation(
            now_secs,
            reduced_motion,
            viewport_height,
            content_pad_y,
            metrics.scroll_pad_top,
        );
        self.scroll_to_dragged_selection(ui, viewport_height, content_pad_y, metrics);
    }

    /// Scroll while a person drags a selection past the upper or lower edge.
    fn scroll_to_dragged_selection(
        &mut self,
        ui: &Ui,
        viewport_height: f32,
        content_pad_y: f32,
        metrics: &ConversationMetrics,
    ) {
        let Some(step) = selection::edge_scroll_step(ui, self.text_view(), metrics.body_line_height) else {
            return;
        };
        let list = &mut self.virtual_list;
        if list.scroll_held_end(step)
            || list.scroll_by_page_anchor(
                step,
                viewport_height,
                viewport_height,
                content_pad_y,
                metrics.scroll_pad_top,
                metrics.tail_threshold,
            )
        {
            ui.ctx().request_repaint();
        }
    }

    /// The transcript that owns a selection.
    fn text_view(&self) -> egui::Id {
        egui::Id::unique(("horizon_conv_text", self.id_salt))
    }

    fn paint_find_marks(
        &self,
        ui: &Ui,
        scroll_rect: Rect,
        find_marks: Option<ScrollbarFindMarks<'_>>,
        scroll_pad_top: f32,
        content_height: f32,
    ) {
        let Some(marks) = find_marks else {
            return;
        };
        let loaded_origin_y = self.virtual_list.loaded_origin_y(scroll_pad_top);
        paint_scrollbar_find_marks(ui, scroll_rect, marks, loaded_origin_y, content_height, |block_id| {
            self.virtual_list.slot_y_start(block_id)
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn run_scroll_viewport_pass(
        &mut self,
        ui: &mut Ui,
        rects: &frame::FrameRects,
        viewport_height: f32,
        column_width: f32,
        frame: u64,
        atlas_epoch: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        content_pad_y: f32,
        actions: &mut Vec<ConversationAction>,
        mut find_paint: Option<&mut FindPaint<'_>>,
        find_marks: Option<ScrollbarFindMarks<'_>>,
    ) -> ScrollViewportPassOutput {
        let scroll_rect = rects.scroll_rect;
        let full_w = scroll_rect.width().max(column_width);
        let mut visible_block_count = 0usize;
        let mut any_height_changed = false;
        let mut first_column_rect: Option<Rect> = None;
        #[cfg(test)]
        let mut loading_row_rect: Option<Rect> = None;
        let mut painted_y = 0.0_f32;
        let mut pre_viewport_anchor: Option<ScrollAnchor> = None;

        let scroll_out = ui.scope_builder(
            UiBuilder::new()
                .max_rect(scroll_rect)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(scroll_rect));
                let converged_y = self.converge_visible_heights_before_paint(
                    ui,
                    viewport_height,
                    full_w,
                    column_width,
                    frame,
                    doc,
                    options,
                    metrics,
                    embed_painter,
                    content_pad_y,
                );
                let scroll_override =
                    self.virtual_list
                        .take_scroll_override(viewport_height, content_pad_y, metrics.scroll_pad_top);
                painted_y = scroll_override.unwrap_or(converged_y);
                if !self.virtual_list.is_following_tail() && !self.virtual_list.has_active_pin() {
                    pre_viewport_anchor = self.virtual_list.capture_anchor_at_viewport(
                        painted_y,
                        viewport_height,
                        metrics.scroll_pad_top,
                    );
                }
                let scroll = build_vertical_scroll_area(
                    ui,
                    self.id_salt,
                    viewport_height,
                    options.pointer_interactive,
                    scroll_override,
                );
                prime_find_paint(find_paint.as_deref_mut(), scroll_rect, metrics.body_size);
                let scroll_out = scroll.show_viewport(ui, |ui, viewport| {
                    let vp = self.render_visible_viewport(
                        ui,
                        viewport,
                        scroll_rect.min.y,
                        full_w,
                        column_width,
                        frame,
                        atlas_epoch,
                        doc,
                        options,
                        metrics,
                        embed_painter,
                        actions,
                        find_paint,
                    );
                    visible_block_count = vp.visible_count;
                    any_height_changed = vp.any_height_changed;
                    first_column_rect = vp.first_column_rect;
                    #[cfg(test)]
                    {
                        loading_row_rect = vp.loading_row_rect;
                    }
                    self.reconcile_post_viewport_scroll_intent(ui, rects);
                });
                self.finish_selection(ui, doc, options, scroll_out.id);
                scroll_out
            },
        );

        self.last_scroll_area_id = Some(scroll_out.inner.id);
        let painted_height = scroll_out.inner.content_size.y;
        let actual_content_height = self.virtual_list.height_to_end(painted_height, content_pad_y);
        self.paint_find_marks(
            ui,
            scroll_rect,
            find_marks,
            metrics.scroll_pad_top,
            actual_content_height,
        );
        let scrollbar_interacted = self.record_scroll_bar_use(ui, options, scroll_out.inner.id);

        ScrollViewportPassOutput {
            visible_block_count,
            any_height_changed,
            first_column_rect,
            #[cfg(test)]
            loading_row_rect,
            painted_y,
            pre_viewport_anchor,
            actual_scroll_y: scroll_out.inner.state.clamped_offset().y,
            actual_content_height,
            scrollbar_interacted,
        }
    }

    /// Record whether the person uses the scroll bar in this pass. Return whether that use must
    /// stop an animation or a jump to the live end.
    fn record_scroll_bar_use(&mut self, ui: &Ui, options: ConversationViewOptions, scroll_area_id: egui::Id) -> bool {
        let used = options.pointer_interactive && vertical_scrollbar_interacted(ui, scroll_area_id);
        self.virtual_list.set_scroll_bar_used(used);
        used && (self.virtual_list.is_animating() || self.virtual_list.applied_scroll_to_bottom_this_frame())
    }

    fn finish_selection(
        &self,
        ui: &Ui,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        scroll_area: egui::Id,
    ) {
        selection::finish_view(ui, |range| self.text_in(range, doc, options));
        if vertical_scrollbar_interacted(ui, scroll_area) {
            selection::keep_for_this_press(ui);
        }
    }

    /// The selection follows its messages into the next document, and ends when they are gone.
    pub(super) fn keep_selection(&self, ui: &Ui, doc: &ConversationDocument, options: ConversationViewOptions) {
        if !self.virtual_list.is_document_new(doc) {
            return;
        }
        selection::change_document(ui, self.text_view(), |range, selected| {
            let ends = [range.start.block, range.end.block];
            self.virtual_list.selection_successors(ends, doc, || {
                let text = self.text_in(range, doc, options);
                // The document can hold only a part of the range.
                selected
                    .is_none_or(|selected| text.contains(selected) || (!text.is_empty() && selected.contains(&text)))
            })
        });
    }

    fn text_in(&self, range: Range<TextPoint>, doc: &ConversationDocument, options: ConversationViewOptions) -> String {
        horizon_core::copied_text(doc, range, options.lane_rows, |block| {
            self.is_tool_run_drawn_expanded(block, options.expand_tool_runs_by_default)
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn render_visible_viewport(
        &mut self,
        ui: &mut Ui,
        viewport: Rect,
        scroll_rect_min_y: f32,
        full_w: f32,
        column_width: f32,
        frame: u64,
        atlas_epoch: u64,
        doc: &ConversationDocument,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        actions: &mut Vec<ConversationAction>,
        mut find_paint: Option<&mut FindPaint<'_>>,
    ) -> ViewportRenderOutcome {
        selection::begin_view(ui, self.text_view());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        let top_reserve = self.virtual_list.top_reserve_height();
        let loaded_height = self.virtual_list.loaded_height();
        let content_height = loaded_height + self.virtual_list.tail_slack();
        let loaded_origin = self.virtual_list.loaded_origin_y(metrics.scroll_pad_top);
        #[allow(clippy::cast_possible_truncation)]
        let adj_min_y = (f64::from(viewport.min.y) - loaded_origin) as f32;
        #[allow(clippy::cast_possible_truncation)]
        let adj_max_y = (f64::from(viewport.max.y) - loaded_origin) as f32;
        let visible = self.virtual_list.visible_range(adj_min_y, adj_max_y, metrics.overscan);
        let visible_count = visible.len();

        let origin_pos = ui.min_rect().min;
        let side_margin = metrics.column_margin(origin_pos.x);
        let subpixel_residual = viewport_subpixel_residual(ui, scroll_rect_min_y, viewport.min.y, metrics);
        let loading_layout = LoadingRowLayout {
            column_min_x: origin_pos.x + side_margin,
            column_width,
            content_origin_y: origin_pos.y,
            subpixel_residual,
            scroll_rect_min_y,
            viewport_height: viewport.height(),
            top_reserve,
            atlas_epoch,
        };

        let loading_row_rect =
            self.paint_top_indicator_row(ui, loading_layout, metrics, options, doc.blocks.is_empty());
        if visible.is_empty() {
            self.cache.trim_to_budget(frame);
            return Self::render_empty_viewport(ui, full_w, content_height, top_reserve, metrics, loading_row_rect);
        }

        let slot_top_spacer = self
            .virtual_list
            .slots()
            .get(visible.start)
            .map_or(0.0, |slot| slot.y_start);
        let top_spacer_f64 = f64::from(top_reserve) + f64::from(slot_top_spacer);

        let (combined_top, pad_bottom) = combined_vertical_padding(subpixel_residual, top_spacer_f64, metrics);
        let expected_end_y = f64::from(origin_pos.y)
            + f64::from(combined_top)
            + (f64::from(content_height) - f64::from(slot_top_spacer))
            + f64::from(pad_bottom);
        if combined_top > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, combined_top), Sense::hover());
        }

        let mut rendered_any = false;
        let mut any_height_changed = false;
        let mut rendered_height_delta = 0.0_f64;
        let mut first_column_rect: Option<Rect> = None;
        let pixels_per_point = ui.ctx().pixels_per_point();
        let loaded_origin_screen_y =
            f64::from(origin_pos.y) + f64::from(metrics.scroll_pad_top) + subpixel_residual + f64::from(top_reserve);

        for idx in visible {
            let (Some(block), Some(slot)) = (doc.blocks.get(idx), self.virtual_list.slots().get(idx).copied()) else {
                continue;
            };
            if options.hide_trailing_question && is_trailing_question(doc, idx) {
                continue;
            }
            if rendered_any {
                let target_slot_y = loaded_origin_screen_y + f64::from(slot.y_start) + rendered_height_delta;
                let mark =
                    options.history_paging_supported && options.history_start.screen_break_before(&doc.blocks, idx);
                allocate_block_gap(ui, full_w, target_slot_y, loading_layout, metrics, mark);
            }
            let dim_from = self.virtual_list.is_above_clear(idx).then(|| next_shape(ui));
            let (col_rect, measured_h) = self.render_visible_block_slot(
                ui,
                block,
                slot.content_hash,
                side_margin,
                column_width,
                pixels_per_point,
                frame,
                options,
                metrics,
                embed_painter,
                actions,
                find_paint.as_deref_mut(),
            );
            if let Some(first) = dim_from {
                dim_shapes_since(ui, first, cleared_opacity(theme::current_theme()));
            }
            first_column_rect = first_column_rect.or(col_rect);
            let height_changed = self.virtual_list.record_slot_height(idx, measured_h);
            any_height_changed |= height_changed;
            if height_changed {
                rendered_height_delta += f64::from(self.virtual_list.slots()[idx].height) - f64::from(slot.height);
            }
            rendered_any = true;
        }

        self.cache.trim_to_budget(frame);
        allocate_bottom_spacer(ui, full_w, expected_end_y + rendered_height_delta);

        ViewportRenderOutcome {
            visible_count,
            any_height_changed,
            first_column_rect,
            #[cfg(test)]
            loading_row_rect,
        }
    }

    fn render_empty_viewport(
        ui: &mut Ui,
        full_w: f32,
        loaded_height: f32,
        top_reserve: f32,
        metrics: &ConversationMetrics,
        loading_row_rect: Option<Rect>,
    ) -> ViewportRenderOutcome {
        #[allow(clippy::cast_possible_truncation)]
        let full_content_h = (f64::from(metrics.scroll_pad_top)
            + f64::from(top_reserve)
            + f64::from(loaded_height)
            + f64::from(metrics.scroll_pad_bottom))
        .max(0.0) as f32;
        if full_content_h > 0.0 {
            ui.allocate_exact_size(Vec2::new(full_w, full_content_h), Sense::hover());
        }
        #[cfg(not(test))]
        let _ = loading_row_rect;
        ViewportRenderOutcome {
            visible_count: 0,
            any_height_changed: false,
            first_column_rect: None,
            #[cfg(test)]
            loading_row_rect,
        }
    }

    fn paint_top_indicator_row(
        &mut self,
        ui: &mut Ui,
        loading_layout: LoadingRowLayout,
        metrics: &ConversationMetrics,
        options: ConversationViewOptions,
        is_empty: bool,
    ) -> Option<Rect> {
        paint_static_top_row_if_visible(
            ui,
            loading_layout,
            metrics,
            top_status(TopStatusInput {
                paging_supported: options.history_paging_supported,
                is_empty,
                has_more_above: options.history.has_more_above,
                loading_older: !options.history_stalled
                    && (options.history.loading_older || self.virtual_list.is_waiting_for_history()),
                start: options.history_start,
            }),
            &mut self.cached_loading_row,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn render_visible_block_slot(
        &mut self,
        ui: &mut Ui,
        block: &horizon_conversation::Block,
        content_hash: u64,
        side_margin: f32,
        column_width: f32,
        pixels_per_point: f32,
        frame: u64,
        options: ConversationViewOptions,
        metrics: &ConversationMetrics,
        embed_painter: &mut dyn EmbedPainter,
        actions: &mut Vec<ConversationAction>,
        mut find_paint: Option<&mut FindPaint<'_>>,
    ) -> (Option<Rect>, f32) {
        if let Some(guesses) = only_unfound_guesses(&block.body, &|asset| embed_painter.known_image_size(asset)) {
            for node in guesses {
                if let Node::Embed(embed) = node {
                    embed_painter.paint_embed(ui, block.id, embed, column_width, metrics);
                }
            }
            return (None, 0.0);
        }
        let expanded = self.is_tool_run_drawn_expanded(block.id, options.expand_tool_runs_by_default);
        let cache_key = block_layout_cache_key(
            block.id,
            content_hash,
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
        let mut pool = match (&cached_hit, &streaming_prev) {
            (Some(cached), _) => GalleyPool::hit(&cached.galleys),
            (None, Some(prev)) => GalleyPool::miss_with_reuse(&prev.galleys),
            (None, None) => GalleyPool::miss(),
        };

        let mut block_col_rect = None;
        let block_resp = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(side_margin);
            // A selection and a drag belong to widget ids. The ids of a block thus
            // stay the same when another block comes into view above it.
            let column = UiBuilder::new()
                .scope_id(ui.make_persistent_id(("horizon_conv_block", block.id)))
                .layout(Layout::top_down(Align::Min));
            let col_resp = ui.scope_builder(column, |ui| {
                ui.set_width(column_width);
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let block_top_y = ui.cursor().top();
                if let Some(fp) = find_paint.as_deref_mut() {
                    fp.begin_block(block.id, block_top_y);
                }
                let mut render_ctx = BlockRenderCtx {
                    block_id: block.id,
                    column_width,
                    metrics,
                    tool_expanded: expanded,
                    lane_rows: options.lane_rows,
                    pool: &mut pool,
                    embed_painter,
                    actions,
                    find: find_paint.as_deref_mut(),
                };
                selection::begin_block(ui, block.id);
                render_block(ui, block, &mut render_ctx);
                selection::finish_block(ui);
                if let Some(fp) = find_paint {
                    fp.finish_block();
                }
            });
            block_col_rect = Some(col_resp.response.rect);
        });
        #[cfg(test)]
        {
            self.last_frame_shaped_galleys = self.last_frame_shaped_galleys.saturating_add(pool.shaped_count());
        }
        if let Some(galleys) = pool.into_galleys() {
            self.cache.insert(cache_key, CachedBlockLayout { galleys }, frame);
        }
        (block_col_rect, block_resp.response.rect.height())
    }
}

/// Keep the status in the visible reserve or the top padding. It has no
/// layout height of its own and requests no repaint.
fn paint_static_top_row_if_visible(
    ui: &Ui,
    layout: LoadingRowLayout,
    metrics: &ConversationMetrics,
    status: Option<TopStatus>,
    cached_loading_row: &mut Option<CachedStatusGalley>,
) -> Option<Rect> {
    if layout.column_width <= 8.0 {
        return None;
    }
    let status = status?;
    let (font_size, band_min_y, band_max_y) = if matches!(status, TopStatus::EarlierAvailable | TopStatus::Loading) {
        let reserve_min_y =
            f64::from(layout.content_origin_y) + f64::from(metrics.scroll_pad_top) + layout.subpixel_residual;
        // Leave six em for the short label even in a narrow, highly zoomed panel.
        (
            (12.5 * metrics.zoom).min(layout.column_width / 6.0),
            reserve_min_y,
            reserve_min_y + f64::from(layout.top_reserve),
        )
    } else if metrics.scroll_pad_top >= 8.0 {
        let label_min_y =
            f64::from(layout.content_origin_y) + f64::from(metrics.top_label_above) + layout.subpixel_residual;
        (
            11.5 * metrics.zoom,
            label_min_y,
            label_min_y + f64::from(metrics.top_label_band()),
        )
    } else {
        return None;
    };
    let vis_min_y = band_min_y.max(f64::from(layout.scroll_rect_min_y));
    let vis_max_y = band_max_y.min(f64::from(layout.scroll_rect_min_y) + f64::from(layout.viewport_height));
    if vis_max_y - vis_min_y < 1.0 {
        return None;
    }

    #[allow(clippy::cast_possible_truncation)]
    let vis_reserve_rect = Rect::from_min_max(
        pos2(layout.column_min_x, vis_min_y as f32),
        pos2(layout.column_min_x + layout.column_width, vis_max_y as f32),
    );
    let galley = top_row_galley(ui, layout, metrics, status, font_size, cached_loading_row);
    let text_size = galley.size();
    if layout.top_reserve > 0.0 && (galley.elided || text_size.y > vis_reserve_rect.height()) {
        return None;
    }
    let text_x = layout.column_min_x + ((layout.column_width - text_size.x) * 0.5).max(0.0);
    let text_y = vis_reserve_rect.center().y - text_size.y * 0.5;
    let text_pos = pos2(text_x, text_y);
    let text_rect = Rect::from_min_size(text_pos, text_size).intersect(vis_reserve_rect);
    ui.painter()
        .with_clip_rect(ui.clip_rect().intersect(vis_reserve_rect))
        .galley(text_pos - galley.rect.min.to_vec2(), galley, muted_text(metrics.theme));
    (layout.top_reserve > 0.0).then_some(text_rect)
}

fn top_row_galley(
    ui: &Ui,
    layout: LoadingRowLayout,
    metrics: &ConversationMetrics,
    status: TopStatus,
    font_size: f32,
    cached_loading_row: &mut Option<CachedStatusGalley>,
) -> std::sync::Arc<egui::Galley> {
    let label = status.label();
    let color = muted_text(metrics.theme);
    let font = FontId::proportional(font_size);
    let context = LayoutInputs::from_params(LayoutKeyParams {
        tag: TAG_LOADING_ROW,
        content_hash: 0,
        wrap_width: layout.column_width,
        font: &font,
        line_height: 0.0,
        text_color: color,
        bg_color: egui::Color32::TRANSPARENT,
        theme: metrics.theme,
        zoom: metrics.zoom,
        pixels_per_point: ui.ctx().pixels_per_point(),
        indent: 0.0,
        marker_width: 0.0,
        style_flags: weight_style_bits(Weight::Regular)
            | if status.compact_label().is_some() {
                STYLE_FLAG_SINGLE_LINE_ELIDE
            } else {
                0
            },
    });
    if let Some(cached) = cached_loading_row.as_ref()
        && cached.inputs.same_layout_context(&context)
        && cached.atlas_epoch == layout.atlas_epoch
        && (cached.text == label || Some(cached.text.as_str()) == status.compact_label())
    {
        std::sync::Arc::clone(&cached.galley)
    } else if let Some(short) = status.compact_label() {
        let mut shape = |text: &str| {
            let mut inputs = context;
            inputs.content_hash = hash_tagged_str(TAG_LOADING_ROW, text);
            lookup_or_layout_status_galley(
                ui,
                text,
                layout.column_width,
                &font,
                color,
                inputs,
                layout.atlas_epoch,
                cached_loading_row,
            )
            .0
        };
        let full = shape(label);
        if full.elided { shape(short) } else { full }
    } else {
        let bounds = Vec2::new(layout.column_width, metrics.top_label_band());
        let galley = fit_history_label(ui, label, font_size, color, bounds);
        *cached_loading_row = Some(CachedStatusGalley {
            text: label.to_owned(),
            inputs: context,
            atlas_epoch: layout.atlas_epoch,
            galley: std::sync::Arc::clone(&galley),
        });
        galley
    }
}

fn fit_history_label(
    ui: &Ui,
    label: &str,
    font_size: f32,
    color: egui::Color32,
    bounds: Vec2,
) -> std::sync::Arc<egui::Galley> {
    let layout = |size| {
        let mut job = egui::text::LayoutJob::simple(label.to_owned(), FontId::proportional(size), color, bounds.x);
        job.halign = Align::Center;
        ui.painter().layout_job(job)
    };
    let fits = |galley: &egui::Galley| galley.size().x <= bounds.x && galley.size().y <= bounds.y;
    let mut best = layout(font_size);
    if fits(&best) {
        return best;
    }

    // Only on a cache miss. Fit the complete label to its fixed band, independent of how far
    // the reader has scrolled into it. Five steps bound the cost and narrow the size interval to 1/32.
    let (mut low, mut high) = (0.0, font_size);
    for _ in 0..5 {
        let size = f32::midpoint(low, high);
        let trial = layout(size);
        if fits(&trial) {
            low = size;
            best = trial;
        } else {
            high = size;
        }
    }
    best
}

fn is_trailing_question(doc: &ConversationDocument, idx: usize) -> bool {
    idx + 1 == doc.blocks.len() && matches!(doc.blocks[idx].body, horizon_conversation::BlockBody::Question(_))
}

fn allocate_block_gap(
    ui: &mut Ui,
    full_width: f32,
    target_y: f64,
    layout: LoadingRowLayout,
    metrics: &ConversationMetrics,
    screen_break: bool,
) {
    #[allow(clippy::cast_possible_truncation)]
    let gap = (target_y - f64::from(ui.cursor().top())).max(0.0) as f32;
    if gap > 0.0 {
        let (space, _) = ui.allocate_exact_size(Vec2::new(full_width, gap), Sense::hover());
        if screen_break {
            let corner = pos2(layout.column_min_x, space.top());
            paint_screen_break(
                ui,
                Rect::from_min_size(corner, Vec2::new(layout.column_width, gap)),
                metrics,
            );
        }
    }
}

fn viewport_subpixel_residual(
    ui: &Ui,
    scroll_rect_min_y: f32,
    viewport_min_y: f32,
    metrics: &ConversationMetrics,
) -> f64 {
    let actual_origin_y = ui.min_rect().min.y;
    let max_residual = f64::from((1.0 / ui.ctx().pixels_per_point().max(1.0)).min(metrics.scroll_pad_top * 0.5));
    (f64::from(scroll_rect_min_y) - f64::from(viewport_min_y) - f64::from(actual_origin_y))
        .clamp(-max_residual, max_residual)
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
/// (1/32 pt). Combine top padding, the sub-pixel residual, top reserve, and
/// `slot_top_spacer` in `f64` into one allocation so fractional height changes
/// above the viewport cancel out before rounding and total content height stays exact.
fn combined_vertical_padding(subpixel_residual: f64, top_spacer_f64: f64, metrics: &ConversationMetrics) -> (f32, f32) {
    #[allow(clippy::cast_possible_truncation)]
    let combined_top = (f64::from(metrics.scroll_pad_top) + subpixel_residual + top_spacer_f64).max(0.0) as f32;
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
    lane_rows: bool,
    metrics: &ConversationMetrics,
) -> LayoutCacheKey {
    let body_font = metrics.body_font();
    let mut style_flags = 0u32;
    if expanded {
        style_flags |= STYLE_FLAG_EXPANDED;
    }
    if lane_rows {
        style_flags |= STYLE_FLAG_LANE_ROWS;
    }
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
            style_flags,
        }),
    }
}

/// Single source of truth for the vertical scroll viewport height shared by
/// `ScrollArea` and `VirtualListState` at every height (including below egui's
/// 64 pt default `min_scrolled_height` and at zero).
#[must_use]
pub(super) fn scroll_viewport_height(scroll_rect: Rect) -> f32 {
    if scroll_rect.height().is_finite() {
        scroll_rect.height().max(0.0)
    } else {
        0.0
    }
}

pub(super) fn build_vertical_scroll_area(
    ui: &mut Ui,
    id_salt: u64,
    viewport_height: f32,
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
        .min_scrolled_height(viewport_height)
        .max_height(viewport_height)
        .scroll_source(scroll_source);
    if let Some(offset) = scroll_override {
        scroll = scroll.vertical_scroll_offset(offset);
    }
    scroll
}

/// Return `true` when the person pressed, clicked, or dragged the vertical
/// scrollbar (`d == 1`) of `scroll_area_id` during the current pass.
fn vertical_scrollbar_interacted(ui: &Ui, scroll_area_id: egui::Id) -> bool {
    let v_bar_id = scroll_area_id.with(1usize);
    ui.ctx().is_being_dragged(v_bar_id)
        || ui.ctx().read_response(v_bar_id).is_some_and(|resp| {
            resp.is_pointer_button_down_on() || resp.dragged() || resp.drag_stopped() || resp.clicked()
        })
}

fn prime_find_paint(find_paint: Option<&mut FindPaint<'_>>, list_viewport_rect: Rect, em_px: f32) {
    if let Some(fp) = find_paint {
        fp.list_viewport_rect = list_viewport_rect;
        fp.em_px = em_px;
    }
}
